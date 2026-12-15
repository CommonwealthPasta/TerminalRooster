//! Which item each name in a project refers to, as the language servers say.
//!
//! [`Links`] holds every file's outline and asks the server of a file about
//! each name in it that some item of the project bears: a name nothing here
//! is called by can't refer to anything here. It asks a file at a time, a
//! limited number of questions at once, so the editor's own questions don't
//! wait behind thousands of these.
//!
//! Like the [`Hub`] it asks through, it lives on the thread of whoever uses
//! it and never waits.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Language;
use super::outline::{Item, ItemKind, Outline};
use crate::lsp::Package;
use crate::lsp::client::{Answer, Encoding, Hub, Location, Request, RequestId, Status, path_key};

/// How many questions are out at once: enough to keep a server busy while
/// the window draws, few enough that one of the editor's is soon answered.
const AT_ONCE: usize = 400;
/// How many files of a language are open for questions at once. One whose
/// server is slow to start doesn't keep the others from theirs.
const FILES_AT_ONCE: usize = 8;
/// How long asking may take at once: the window waits.
const BUDGET: Duration = Duration::from_millis(12);

/// An item of the project: its file, and its place in that file's outline.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId {
    /// From the project's folder, with `/` between its parts.
    pub file: Arc<str>,
    pub index: usize,
}

/// What is known of what a name refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refers {
    /// Not asked yet.
    Unasked,
    /// This item.
    To(ItemId),
    /// This item, going by what a later version of the file says.
    Likely(ItemId),
    /// Something no item stands for: a variable, a field, or what another
    /// project or the language itself defines.
    Elsewhere,
    /// Its server doesn't know.
    Unknown,
    /// There is no server for its file.
    Unserved,
}

/// A name in a file that an item of the project bears.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Its place in [`Outline::mentions`].
    pub mention: usize,
    pub refers: Refers,
}

/// A file of the project.
#[derive(Clone, Debug)]
pub struct File {
    pub path: PathBuf,
    pub language: Language,
    pub outline: Arc<Outline>,
    pub links: Vec<Link>,
    /// Its text, until its names have been asked about.
    text: Option<Arc<str>>,
    /// Names its server didn't know were asked about once more.
    again: bool,
    /// Counts its outlines: an answer about an earlier one is dropped.
    version: u64,
}

/// The files of a project, by what the map calls them.
pub type Files = BTreeMap<Arc<str>, File>;

impl File {
    /// A file of which all is known that will be.
    pub(super) fn known(read: &Read, links: Vec<Link>) -> File {
        File {
            path: read.path.clone(),
            language: read.language,
            outline: read.outline.clone(),
            links,
            text: None,
            again: true,
            version: 0,
        }
    }
}

/// A file as it was read.
#[derive(Clone, Debug)]
pub struct Read {
    pub path: PathBuf,
    pub language: Language,
    pub text: Arc<str>,
    pub outline: Arc<Outline>,
}

/// A file whose names are being asked about.
struct Asking {
    file: Arc<str>,
    version: u64,
    /// The next of its links to ask about.
    next: usize,
    /// How many answers are still to come.
    waiting: usize,
}

/// An answer that is asked for again if the file it is about turns out to
/// have changed.
struct Puzzling {
    when: Instant,
    file: Arc<str>,
    version: u64,
    mention: usize,
    about: Arc<str>,
}

/// How long after an answer a file may be found to have changed before it.
const LATE: Duration = Duration::from_secs(15);

/// How far along the asking is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    /// Names asked about and answered.
    pub known: usize,
    /// Names the servers could not say anything of.
    pub unknown: usize,
    /// All that there are to ask about.
    pub total: usize,
}

/// Every file of a project, and which of their names refer to what.
#[derive(Default)]
pub struct Links {
    root: PathBuf,
    files: Files,
    /// The files by the path a server may give for one.
    by_key: HashMap<String, Arc<str>>,
    /// How many items bear each name.
    names: HashMap<String, usize>,
    queue: VecDeque<Arc<str>>,
    asking: Vec<Asking>,
    /// By file, its version, and the place of the mention in its outline:
    /// that of a link changes as names come and go elsewhere.
    asked: HashMap<RequestId, (Arc<str>, u64, usize)>,
    versions: u64,
    /// Answers that named a place in another file where nothing is that the
    /// map knows of. Mostly that is a field or the like, but the file may
    /// have been written to just then, and not been read again yet.
    puzzling: VecDeque<Puzzling>,
    /// What would have to be installed to know more.
    missing: BTreeSet<Package>,
    /// Where no server was found, so that it isn't looked for again for
    /// each file. OCaml's depends on the folder.
    without: HashSet<(Package, Option<PathBuf>)>,
    /// Files an editor has open with changes not saved, which can't be asked
    /// about.
    unsaved: HashSet<Arc<str>>,
    /// More is known than when that was last looked at.
    news: bool,
}

impl Links {
    /// Of the project in folder `root`, with nothing in it yet.
    pub fn new(root: &Path) -> Links {
        Links { root: root.to_path_buf(), ..Links::default() }
    }

    pub fn files(&self) -> &Files {
        &self.files
    }

    pub fn file(&self, file: &str) -> Option<&File> {
        self.files.get(file)
    }

    pub fn item(&self, id: &ItemId) -> Option<&Item> {
        self.files.get(&id.file)?.outline.items.get(id.index)
    }

    /// What the map calls the file at `path`, if it is in the project.
    pub fn name_of(&self, path: &Path) -> Option<Arc<str>> {
        let inside = path.strip_prefix(&self.root).ok()?;
        let parts: Vec<_> = inside.components().map(|c| c.as_os_str().to_string_lossy()).collect();
        Some(parts.join("/").into())
    }

    /// What would have to be installed to know what its names refer to.
    pub fn missing(&self) -> impl Iterator<Item = Package> {
        self.missing.iter().copied()
    }

    /// Language servers were installed: what was unknown for want of one is
    /// asked about. Returns whether there is any.
    pub fn installed_changed(&mut self) -> bool {
        if self.missing.is_empty() {
            return false;
        }
        self.missing.clear();
        self.without.clear();
        for (name, file) in &mut self.files {
            let mut unserved = file.links.iter_mut().filter(|l| l.refers == Refers::Unserved).peekable();
            if unserved.peek().is_some() {
                unserved.for_each(|link| link.refers = Refers::Unasked);
                file.again = false;
                if !self.queue.contains(name) {
                    self.queue.push_back(name.clone());
                }
            }
        }
        true
    }

    pub fn progress(&self) -> Progress {
        let mut progress = Progress::default();
        for link in self.files.values().flat_map(|f| &f.links) {
            progress.total += 1;
            match link.refers {
                Refers::Unasked => {}
                Refers::Unknown | Refers::Unserved => progress.unknown += 1,
                Refers::To(_) | Refers::Likely(_) | Refers::Elsewhere => progress.known += 1,
            }
        }
        progress
    }

    /// Files were read, for the first time or again because they changed,
    /// and `gone` are there no more. What their names refer to is asked
    /// about anew; so is, in the other files, each name that an item which
    /// came, went or moved bears.
    pub fn update(&mut self, read: Vec<Read>, gone: &[PathBuf], hub: &mut Hub) {
        let mut changed_names: HashSet<String> = HashSet::new();
        // Where the items of the files read again are now.
        let mut now_at: HashMap<Arc<str>, Vec<Option<usize>>> = HashMap::new();
        let mut fresh: HashSet<Arc<str>> = HashSet::new();
        for path in gone {
            let Some(name) = self.name_of(path) else { continue };
            // While its path is known: its server has to hear.
            self.drop_asking(&name, hub);
            let Some(old) = self.files.remove(&name) else { continue };
            self.by_key.remove(&path_key(path));
            self.unsaved.remove(&name);
            changed_names.extend(old.outline.items.iter().map(|i| i.name.clone()));
        }
        for file in read {
            let Some(name) = self.name_of(&file.path) else { continue };
            let old = self.files.get(&name).map(|f| f.outline.clone());
            if let Some(old) = &old {
                let moved = moved(old, &file.outline);
                changed_names.extend(moved.names);
                now_at.insert(name.clone(), moved.to);
            } else {
                changed_names.extend(file.outline.items.iter().map(|i| i.name.clone()));
            }
            self.drop_asking(&name, hub);
            self.versions += 1;
            self.by_key.insert(path_key(&file.path), name.clone());
            self.unsaved.remove(&name);
            fresh.insert(name.clone());
            self.files.insert(
                name,
                File {
                    path: file.path,
                    language: file.language,
                    outline: file.outline,
                    links: Vec::new(),
                    text: Some(file.text),
                    again: false,
                    version: self.versions,
                },
            );
        }
        self.names.clear();
        for item in self.files.values().flat_map(|f| &f.outline.items) {
            *self.names.entry(item.name.clone()).or_default() += 1;
        }
        self.puzzling.retain(|p| p.when.elapsed() < LATE);
        for p in self.puzzling.iter().filter(|p| fresh.contains(&p.about)) {
            let file = self.files.get_mut(&p.file).filter(|f| f.version == p.version);
            if let Some(link) = file.and_then(|f| link_of(f, p.mention)) {
                link.refers = Refers::Unasked;
            }
        }
        self.puzzling.retain(|p| !fresh.contains(&p.about));
        let mut ask: Vec<Arc<str>> = Vec::new();
        for (name, file) in &mut self.files {
            let mut links = Vec::new();
            let mut stale = false;
            let mut old = std::mem::take(&mut file.links).into_iter().peekable();
            for (index, mention) in file.outline.mentions.iter().enumerate() {
                let kept = old.next_if(|l| l.mention == index);
                if !self.names.contains_key(&mention.name) && !file.outline.aliases.contains(&mention.name) {
                    continue;
                }
                let refers = match kept {
                    Some(link) if !changed_names.contains(&mention.name) => still(link.refers, &now_at),
                    _ => Refers::Unasked,
                };
                stale |= refers == Refers::Unasked;
                links.push(Link { mention: index, refers });
            }
            file.links = links;
            // One being asked about already goes over its names again.
            let asking = self.asking.iter_mut().find(|a| a.file == *name);
            match asking {
                Some(asking) => asking.next = 0,
                None if stale && !self.queue.contains(name) => ask.push(name.clone()),
                None => {}
            }
        }
        // What was just changed first: it is what is being looked at.
        ask.sort_by_key(|name| !fresh.contains(name));
        self.queue.extend(ask);
    }

    /// The files whose names wait to be asked about but whose text is gone:
    /// to read again and hand to [`Links::text`].
    pub fn unread(&self) -> Vec<(Arc<str>, PathBuf)> {
        let of =
            |name: &Arc<str>| self.files.get(name).filter(|f| f.text.is_none()).map(|f| (name.clone(), f.path.clone()));
        self.queue.iter().filter_map(of).collect()
    }

    /// The text of a file of [`Links::unread`].
    pub fn text(&mut self, name: &str, text: Arc<str>) {
        if let Some(file) = self.files.get_mut(name) {
            file.text = Some(text);
        }
    }

    /// Asks the next questions, if the servers are ready to answer. To call
    /// now and then, and after each answer. Returns whether there is more to
    /// do at once: it stops after a moment.
    pub fn ask(&mut self, hub: &mut Hub) -> bool {
        let start = Instant::now();
        let mut hurried = false;
        self.ask_about_saved(hub);
        while self.asked.len() < AT_ONCE {
            if start.elapsed() >= BUDGET {
                hurried = true;
                break;
            }
            // A server that still loads answers wrong, or not at all: those
            // of other languages needn't wait for it.
            let Some(index) = self.asking.iter().position(|a| self.has_more(a) && self.can_ask(a, hub)) else {
                if self.begin(hub) {
                    continue;
                }
                break;
            };
            let asking = &mut self.asking[index];
            let Some(file) = self.files.get_mut(&asking.file) else { break };
            // Changed in an editor meanwhile: places in it are others now.
            if !hub.still_as_looked_into(&file.path) {
                self.news |= give_up(file);
                self.unsaved.insert(asking.file.clone());
                let name = asking.file.clone();
                self.drop_asking(&name, hub);
                continue;
            }
            let link = asking.next;
            asking.next += 1;
            if file.links[link].refers != Refers::Unasked {
                continue;
            }
            let mention = file.links[link].mention;
            let at = file.outline.mentions[mention].at;
            match hub.request(&file.path, Request::Definition(at)) {
                Ok(id) => {
                    asking.waiting += 1;
                    self.asked.insert(id, (asking.file.clone(), asking.version, mention));
                }
                // Its server ended, or can't say.
                Err(_) => {
                    file.links[link].refers = Refers::Unserved;
                    self.news = true;
                }
            }
        }
        self.finish(hub);
        hurried
    }

    /// Whether a file that couldn't be asked about, for an editor had
    /// changes of it not saved, can be now.
    pub fn can_ask_again(&self, hub: &Hub) -> bool {
        self.unsaved.iter().any(|name| self.files.get(name).is_some_and(|f| !hub.is_edited(&f.path)))
    }

    /// Asks again about files closed in the editor without saving. (A file
    /// that is saved is read again.)
    fn ask_about_saved(&mut self, hub: &Hub) {
        let Links { files, unsaved, queue, .. } = self;
        unsaved.retain(|name| {
            let Some(file) = files.get_mut(name) else { return false };
            if hub.is_edited(&file.path) {
                return true;
            }
            file.links.iter_mut().filter(|l| l.refers == Refers::Unserved).for_each(|l| l.refers = Refers::Unasked);
            if !queue.contains(name) {
                queue.push_back(name.clone());
            }
            false
        });
    }

    /// Whether the server of a file answers now, or never will: it ended,
    /// which asking finds out.
    fn can_ask(&self, asking: &Asking, hub: &Hub) -> bool {
        self.files.get(&asking.file).is_some_and(|f| {
            hub.settled(&f.path)
                || !matches!(hub.status(&f.path), Status::Starting(_) | Status::Ready(_) | Status::Busy(..))
        })
    }

    fn has_more(&self, asking: &Asking) -> bool {
        self.files.get(&asking.file).is_some_and(|f| asking.next < f.links.len())
    }

    /// Opens the next file that waits with its server, of a language that
    /// has not enough open. Returns whether there was one.
    fn begin(&mut self, hub: &mut Hub) -> bool {
        let mut open: HashMap<Package, usize> = HashMap::new();
        for file in self.asking.iter().filter_map(|a| self.files.get(&a.file)) {
            *open.entry(file.language.package()).or_default() += 1;
        }
        let ready = |name: &Arc<str>| {
            self.files
                .get(name)
                .is_none_or(|f| f.text.is_some() && open.get(&f.language.package()).is_none_or(|n| *n < FILES_AT_ONCE))
        };
        let Some(name) = self.queue.iter().position(ready).and_then(|i| self.queue.remove(i)) else { return false };
        let Some(file) = self.files.get_mut(&name) else { return true };
        let package = file.language.package();
        let place = file.path.parent().filter(|_| package == Package::OCaml).map(Path::to_path_buf);
        let Some(text) = file.text.clone().filter(|_| !self.without.contains(&(package, place.clone()))) else {
            self.news |= give_up(file);
            return true;
        };
        if !hub.look_into(&file.path, &text) {
            if hub.is_edited(&file.path) {
                self.unsaved.insert(name);
            }
            self.news |= give_up(file);
            return true;
        }
        match hub.status(&file.path) {
            status @ (Status::NotInstalled(_) | Status::None) => {
                if let Status::NotInstalled(package) = status {
                    self.missing.insert(package);
                    self.without.insert((package, place));
                }
                self.news |= give_up(file);
                hub.leave(&file.path);
            }
            _ => self.asking.push(Asking { file: name, version: file.version, next: 0, waiting: 0 }),
        }
        true
    }

    /// Closes the files all of whose questions are answered. What a server
    /// didn't know it is asked once more, after the rest: it may not have
    /// read a file yet that had just been written.
    fn finish(&mut self, hub: &mut Hub) {
        let Links { files, asking, queue, .. } = self;
        asking.retain(|asking| {
            let Some(file) = files.get_mut(&asking.file) else { return false };
            if asking.next < file.links.len() || asking.waiting > 0 {
                return true;
            }
            hub.leave(&file.path);
            let mut unknown = file.links.iter_mut().filter(|l| l.refers == Refers::Unknown).peekable();
            if !file.again && unknown.peek().is_some() {
                unknown.for_each(|link| link.refers = Refers::Unasked);
                queue.push_back(asking.file.clone());
            } else {
                file.text = None;
            }
            file.again = true;
            false
        });
    }

    fn drop_asking(&mut self, name: &str, hub: &mut Hub) {
        if let Some(index) = self.asking.iter().position(|a| &*a.file == name) {
            self.asking.remove(index);
            if let Some(file) = self.files.get(name) {
                hub.leave(&file.path);
            }
        }
        self.asked.retain(|_, (file, ..)| &**file != name);
    }

    /// Takes a server's answer, if it is to a question asked here. Returns
    /// whether it was.
    pub fn answered(&mut self, id: RequestId, answer: &Result<Answer, String>) -> bool {
        let Some((name, version, at)) = self.asked.remove(&id) else { return false };
        if let Some(asking) = self.asking.iter_mut().find(|a| a.file == name) {
            asking.waiting = asking.waiting.saturating_sub(1);
        }
        let Some(file) = self.files.get(&name).filter(|f| f.version == version) else { return true };
        let Some(mention) = file.outline.mentions.get(at) else { return true };
        let alias = file.outline.aliases.contains(&mention.name);
        let called = (!alias).then_some(mention.name.as_str());
        let refers = match answer {
            Ok(Answer::Definition(places)) if !places.is_empty() => {
                places.iter().find_map(|place| self.item_at(place, called)).map_or(Refers::Elsewhere, Refers::To)
            }
            _ => Refers::Unknown,
        };
        if let (Refers::Elsewhere, Ok(Answer::Definition(places))) = (&refers, answer) {
            let others = places.iter().filter_map(|place| self.by_key.get(&path_key(&place.path)));
            let others = others.filter(|other| **other != name).map(|about| Puzzling {
                when: Instant::now(),
                file: name.clone(),
                version,
                mention: at,
                about: about.clone(),
            });
            self.puzzling.extend(others.collect::<Vec<_>>());
            while self.puzzling.front().is_some_and(|p| p.when.elapsed() >= LATE) {
                self.puzzling.pop_front();
            }
        }
        // Nothing bears that name any more, if it has no link now.
        if let Some(link) = self.files.get_mut(&name).and_then(|file| link_of(file, at)) {
            link.refers = refers;
            self.news = true;
        }
        true
    }

    /// The item whose name a server's place is. `called`: what it must be
    /// called, unless the file that names it has a name of its own for it.
    fn item_at(&self, place: &Location, called: Option<&str>) -> Option<ItemId> {
        let name = self.by_key.get(&path_key(&place.path))?;
        let items = &self.files.get(name)?.outline.items;
        let (line, character) = (place.range.start.line as usize, place.range.start.character as usize);
        let is_called = |item: &Item| called.is_none_or(|called| item.name == called);
        let holds = |item: &Item| {
            let start = if place.encoding == Encoding::Utf8 { item.at.1 } else { item.at_utf16 };
            item.at.0 == line && (start..=start + (item.end - item.at.1)).contains(&character)
        };
        // Some give the start of the definition, not of its name.
        let begins = |item: &Item| item.lines.start == line && is_called(item);
        // Edited since: it moved a little.
        let near = || {
            let close = |item: &Item| called.is_some() && is_called(item) && item.at.0.abs_diff(line) <= NEAR;
            items
                .iter()
                .enumerate()
                .filter(|(_, i)| close(i))
                .min_by_key(|(_, i)| i.at.0.abs_diff(line))
                .map(|(i, _)| i)
        };
        let index = items
            .iter()
            .position(|i| holds(i) && is_called(i))
            .or_else(|| items.iter().position(begins))
            .or_else(near)?;
        Some(ItemId { file: name.clone(), index })
    }

    /// The files whose names are being asked about.
    pub fn asking(&self) -> impl Iterator<Item = &Path> {
        self.asking.iter().filter_map(|a| self.files.get(&a.file)).map(|f| f.path.as_path())
    }

    /// Leaves all files, as when the map closes.
    pub fn stop(&mut self, hub: &mut Hub) {
        for asking in self.asking.drain(..) {
            if let Some(file) = self.files.get(&asking.file) {
                hub.leave(&file.path);
            }
        }
        self.asked.clear();
        self.queue.clear();
    }

    /// Whether more is known than when this was last asked.
    pub fn take_news(&mut self) -> bool {
        std::mem::take(&mut self.news)
    }

    /// Whether nothing is left to ask.
    pub fn is_done(&self) -> bool {
        self.queue.is_empty() && self.asking.is_empty()
    }
}

/// The link of the mention at this place in a file's outline.
fn link_of(file: &mut File, mention: usize) -> Option<&mut Link> {
    let at = file.links.binary_search_by_key(&mention, |l| l.mention).ok()?;
    file.links.get_mut(at)
}

/// What is left to ask about a file nobody can answer.
/// Returns whether there was any.
fn give_up(file: &mut File) -> bool {
    file.text = None;
    let mut any = false;
    for link in file.links.iter_mut().filter(|l| l.refers == Refers::Unasked) {
        link.refers = Refers::Unserved;
        any = true;
    }
    any
}

/// How many lines an item may have moved since a server last read its file.
const NEAR: usize = 3;

/// What a name refers to, now that files were read again.
fn still(refers: Refers, now_at: &HashMap<Arc<str>, Vec<Option<usize>>>) -> Refers {
    let Refers::To(id) = &refers else { return refers };
    let Some(moved) = now_at.get(&id.file) else { return refers };
    match moved.get(id.index).copied().flatten() {
        Some(index) => Refers::To(ItemId { file: id.file.clone(), index }),
        None => Refers::Unasked,
    }
}

/// What became of the items of a file that was read again.
#[derive(Default)]
pub(super) struct Moved {
    /// Where each item is now, by where it was; `None` for one that is gone.
    pub to: Vec<Option<usize>>,
    /// The names of those that came or went.
    names: Vec<String>,
}

/// Finds the items of `old` in `new`: an item is the same one while it has
/// the same name and owner, wherever in the file it is. Of several alike,
/// the first stays the first.
pub(super) fn moved(old: &Outline, new: &Outline) -> Moved {
    let mut places: HashMap<_, VecDeque<usize>> = HashMap::new();
    for (index, item) in new.items.iter().enumerate() {
        places.entry(key_of(item)).or_default().push_back(index);
    }
    let mut moved = Moved::default();
    for item in &old.items {
        let now = places.get_mut(&key_of(item)).and_then(VecDeque::pop_front);
        if now.is_none() {
            moved.names.push(item.name.clone());
        }
        moved.to.push(now);
    }
    moved.names.extend(places.iter().filter(|(_, left)| !left.is_empty()).map(|((name, ..), _)| (*name).to_owned()));
    moved
}

fn key_of(item: &Item) -> (&str, Option<&str>, ItemKind) {
    (&item.name, item.owner.as_deref(), item.kind)
}

#[cfg(test)]
pub(super) mod tests;
