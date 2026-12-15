//! The map as of a commit, without checking it out.
//!
//! What the commit's files define is read from them, as it is of files on
//! disk. What their names refer to can't be asked: language servers know
//! the files that are there now. But most of a commit is still as it was,
//! or is there in functions that only changed a little, and what those
//! refer to is known. The rest is guessed where only one thing is called
//! so, and marked as a guess.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::graph::Graph;
use super::links::{File, Files, ItemId, Link, Read, Refers, moved};
use super::outline::{ItemKind, Outline};
use super::said::{self, Said};
use super::{Language, scan};
use crate::git::{Repo, Rev};

/// The map of commit `rev` of `repo`, by what `now`, the files as they are
/// on disk, are known to refer to.
pub fn graph(repo: &Repo, rev: &Rev, now: &Files) -> Result<Graph, String> {
    let (then, said) = read(repo, rev, now)?;
    Ok(Graph::of(&as_of(now, then), &said, &Graph::default()))
}

/// The code of a commit, and what was said of it.
fn read(repo: &Repo, rev: &Rev, now: &Files) -> Result<(Vec<Read>, Vec<Said>), String> {
    // What the map passes over on disk, as hidden or ignored, it passes over
    // here: else it would be there then, and be gone now.
    let passed_over = |path: &str| {
        let hidden = path.split('/').any(|part| part.starts_with('.'));
        hidden
            || (!now.contains_key(path) && path.split('/').fold(repo.worktree.clone(), |p, part| p.join(part)).exists())
    };
    let files: Vec<(String, String)> = repo
        .files_at(rev)?
        .into_iter()
        .filter(|(path, _)| {
            path == said::FILE
                || (Language::of(Path::new(path)).is_some() && !scan::is_skipped(path) && !passed_over(path))
        })
        .collect();
    let ids: Vec<&str> = files.iter().map(|(_, id)| id.as_str()).collect();
    let blobs = repo.blobs(&ids, scan::MAX_FILE)?;
    let mut said = Vec::new();
    let mut texts = Vec::new();
    for (path, id) in &files {
        let Some(text) = blobs.get(id).and_then(|blob| std::str::from_utf8(blob).ok()) else { continue };
        if path == said::FILE {
            said = said::parse(text);
        } else {
            texts.push((PathBuf::from(path), text));
        }
    }
    Ok((scan::read_texts(&texts), said))
}

/// An item by what it is called, and which of those called so it is.
type Key = (Option<String>, String, ItemKind, usize);

/// The items of a file by what they are called.
fn keys(outline: &Outline) -> Vec<Key> {
    let mut seen: HashMap<(Option<&str>, &str, ItemKind), usize> = HashMap::new();
    outline
        .items
        .iter()
        .map(|item| {
            let nth = seen.entry((item.owner.as_deref(), &item.name, item.kind)).or_default();
            let key = (item.owner.clone(), item.name.clone(), item.kind, *nth);
            *nth += 1;
            key
        })
        .collect()
}

/// What the names in each function of a file refer to, in their order.
#[derive(Default)]
struct Known<'a> {
    in_item: HashMap<(Option<Key>, &'a str), Vec<&'a Refers>>,
    in_file: HashMap<&'a str, Vec<&'a Refers>>,
}

impl<'a> Known<'a> {
    fn of(file: &'a File) -> Known<'a> {
        let keys = keys(&file.outline);
        let mut known = Known::default();
        for link in file.links.iter().filter(|l| l.refers != Refers::Unasked) {
            let mention = &file.outline.mentions[link.mention];
            let within = mention.within.and_then(|i| keys.get(i).cloned());
            known.in_item.entry((within, &mention.name)).or_default().push(&link.refers);
            known.in_file.entry(&mention.name).or_default().push(&link.refers);
        }
        known
    }
}

/// The files `then`, with what their names refer to as far as `now` tells.
fn as_of(now: &Files, then: Vec<Read>) -> Files {
    let named = |read: Read| -> (Arc<str>, Read) {
        let parts = read.path.components().filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        });
        (parts.collect::<Vec<_>>().join("/").into(), read)
    };
    let then: Vec<(Arc<str>, Read)> = then.into_iter().map(named).collect();

    // Where each item of now was then.
    let back: HashMap<&str, Vec<Option<usize>>> = then
        .iter()
        .filter_map(|(name, read)| Some((&**name, moved(&now.get(name)?.outline, &read.outline).to)))
        .collect();
    let was = |id: &ItemId| -> Option<ItemId> {
        let index = back.get(&*id.file)?.get(id.index).copied().flatten()?;
        Some(ItemId { file: id.file.clone(), index })
    };
    // What a name refers to now, as of then; `None` where that wasn't there.
    let as_then = |refers: &Refers, sure: bool| match refers {
        Refers::To(id) if sure => was(id).map(Refers::To),
        Refers::To(id) | Refers::Likely(id) => was(id).map(Refers::Likely),
        other => Some(other.clone()),
    };

    let mut names: HashMap<&str, ()> = HashMap::new();
    names.extend(then.iter().flat_map(|(_, read)| &read.outline.items).map(|item| (item.name.as_str(), ())));
    let files = then.iter().map(|(name, read)| {
        let file = now.get(name);
        let known = file.map(Known::of).unwrap_or_default();
        let same = file.is_some_and(|f| f.outline.text == read.outline.text);
        let keys = keys(&read.outline);
        // How often each function named each thing then, and how often so far.
        let mut times: HashMap<(Option<usize>, &str), usize> = HashMap::new();
        for mention in &read.outline.mentions {
            *times.entry((mention.within, &mention.name)).or_default() += 1;
        }
        let mut so_far: HashMap<(Option<usize>, &str), usize> = HashMap::new();
        let mut links = Vec::new();
        for (index, mention) in read.outline.mentions.iter().enumerate() {
            let called = mention.name.as_str();
            let nth = so_far.entry((mention.within, called)).or_default();
            let at = *nth;
            *nth += 1;
            if !names.contains_key(called) && !read.outline.aliases.contains(&mention.name) {
                continue;
            }
            let within = mention.within.and_then(|i| keys.get(i).cloned());
            // The same function names it now, as often: those are the same.
            // More or less often: likely the same still.
            let here = known.in_item.get(&(within, called)).and_then(|all| {
                let sure = same || all.len() == times[&(mention.within, called)] || all.iter().all(|r| *r == all[0]);
                as_then(all.get(at).or(all.last())?, sure)
            });
            // Elsewhere in the file it is always the same thing.
            let nearby = || {
                let all = known.in_file.get(called)?;
                all.iter().all(|r| *r == all[0]).then(|| as_then(all[0], false)).flatten()
            };
            let refers = here.or_else(nearby).unwrap_or(Refers::Unserved);
            links.push(Link { mention: index, refers });
        }
        (name.clone(), File::known(read, links))
    });
    files.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, text: &str) -> Read {
        scan::read_texts(&[(PathBuf::from(path), text)]).remove(0)
    }

    /// `file:function` and a name in it, or a file and an item of it.
    type Pair = (&'static str, &'static str);

    /// Files whose names refer to what `to` says, the others to nothing here.
    fn known(files: &[(&str, &str)], to: &[(Pair, Pair)]) -> Files {
        let reads: Vec<Read> = files.iter().map(|(path, text)| file(path, text)).collect();
        let find = |(path, item): (&str, &str)| {
            let read = reads.iter().find(|r| r.path == Path::new(path)).unwrap();
            let full = |i: &super::super::outline::Item| i.full_name(read.language) == item;
            ItemId { file: path.into(), index: read.outline.items.iter().position(full).unwrap() }
        };
        reads
            .iter()
            .map(|read| {
                let path = read.path.to_str().unwrap();
                let links = read.outline.mentions.iter().enumerate().map(|(index, mention)| {
                    let within = mention.within.map(|i| read.outline.items[i].full_name(read.language));
                    let place = format!("{path}:{}", within.unwrap_or_default());
                    let target = to.iter().find(|((from, name), _)| *from == place && *name == mention.name);
                    let refers = target.map_or(Refers::Elsewhere, |(_, to)| Refers::To(find(*to)));
                    Link { mention: index, refers }
                });
                (Arc::from(path), File::known(read, links.collect()))
            })
            .collect()
    }

    /// What uses what then, guesses in brackets.
    fn uses(now: &Files, then: &[(&str, &str)]) -> Vec<String> {
        let then = then.iter().map(|(path, text)| file(path, text)).collect();
        let graph = Graph::of(&as_of(now, then), &[], &Graph::default());
        let one = |((from, to), uses): (&(_, _), &super::super::graph::Uses)| {
            let (from, to): (&super::super::graph::Place, &super::super::graph::Place) = (from, to);
            let said = format!("{} > {}", from.end(), to.end());
            if uses.is_guess() { format!("({said})") } else { said }
        };
        graph.uses.iter().map(one).collect()
    }

    const STORE: &str =
        "struct Disk;\nstruct Net;\nimpl Disk { fn load(&self) {} }\nimpl Net { fn load(&self) {} }\nfn open() {}\n";

    #[test]
    fn what_is_as_it_was_refers_to_the_same() {
        let main = "fn main() { disk.load(); open() }\n";
        let now = known(
            &[("main.rs", main), ("store.rs", STORE)],
            &[(("main.rs:main", "load"), ("store.rs", "Disk::load")), (("main.rs:main", "open"), ("store.rs", "open"))],
        );
        let wanted = ["main.rs#main > store.rs#Disk::load", "main.rs#main > store.rs#open"];
        assert_eq!(uses(&now, &[("main.rs", main), ("store.rs", STORE)]), wanted);
        // Also where things stood in another place, or were less.
        let before = format!("fn older() {{}}\n\n{}", STORE.replace("fn open() {}\n", ""));
        assert_eq!(uses(&now, &[("main.rs", main), ("store.rs", &before)]), wanted[..1]);
    }

    #[test]
    fn a_function_that_changed_still_tells_what_it_names() {
        let now = known(
            &[("main.rs", "fn main() { disk.load(); more() }\nfn more() {}\n"), ("store.rs", STORE)],
            &[(("main.rs:main", "load"), ("store.rs", "Disk::load")), (("main.rs:main", "more"), ("main.rs", "more"))],
        );
        let then = "fn main() { open(); disk.load() }\n";
        assert_eq!(
            uses(&now, &[("main.rs", then), ("store.rs", STORE)]),
            ["main.rs#main > store.rs#Disk::load", "(main.rs#main > store.rs#open)"],
            "what it no longer names is a guess, as only one is called so"
        );
    }

    #[test]
    fn what_nothing_tells_is_left_out() {
        let now = known(&[("main.rs", "fn main() {}\n"), ("store.rs", STORE)], &[]);
        // Two are called `load`: either may have been meant.
        assert!(uses(&now, &[("main.rs", "fn main() { x.load() }\n"), ("store.rs", STORE)]).is_empty());
        // A file that is gone now.
        let gone = [("old.rs", "fn old() { open() }\n"), ("store.rs", STORE)];
        assert_eq!(uses(&now, &gone), ["(old.rs#old > store.rs#open)"]);
    }

    /// A commit of a real project as its servers know it when it is checked
    /// out, against what is made of it from another: run by hand, with
    /// `TR_MAP_ROOT` naming the repository, `TR_MAP_THEN` a copy of the
    /// commit's files, and `TR_MAP_REV` its id.
    #[test]
    fn a_real_commit() {
        let var = |name: &str| std::env::var(name).ok();
        let (Some(root), Some(copy), Some(rev)) = (var("TR_MAP_ROOT"), var("TR_MAP_THEN"), var("TR_MAP_REV")) else {
            return;
        };
        let now = super::super::links::tests::ask_all(Path::new(&root));
        let repo = Repo::discover(Path::new(&root)).unwrap();
        let start = std::time::Instant::now();
        let made = graph(&repo, &Rev::Commit(rev), &now).unwrap();
        println!("made in {:?}", start.elapsed());
        let there = Graph::of(&super::super::links::tests::ask_all(Path::new(&copy)), &[], &Graph::default());
        assert_eq!(made.places.keys().collect::<Vec<_>>(), there.places.keys().collect::<Vec<_>>());
        let calls = |g: &Graph, guesses: bool| -> std::collections::BTreeSet<String> {
            let wanted = g.uses.iter().filter(|(_, u)| u.calls > 0 && u.is_guess() == guesses);
            wanted.map(|((from, to), _)| format!("{} > {}", from.end(), to.end())).collect()
        };
        let (right, sure, guessed) = (calls(&there, false), calls(&made, false), calls(&made, true));
        let off: Vec<_> = sure.difference(&right).collect();
        let wrong: Vec<_> = guessed.difference(&right).collect();
        let missing: Vec<_> = right.iter().filter(|r| !sure.contains(*r) && !guessed.contains(*r)).collect();
        println!("{} uses by the server", right.len());
        println!("{} said to be sure, {} of them not there: {:?}", sure.len(), off.len(), &off[..off.len().min(12)]);
        println!("{} guessed, {} not there: {:?}", guessed.len(), wrong.len(), &wrong[..wrong.len().min(12)]);
        println!("{} missing: {:?}", missing.len(), &missing[..missing.len().min(12)]);
    }
}
