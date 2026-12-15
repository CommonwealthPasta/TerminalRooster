//! The map of a project's code: its parts, and what uses what. It opens
//! from the Files tab among a session's open files, starts at the project's
//! largest parts, and goes down to single functions.
//!
//! The project's files are read on a thread, again each time they change
//! (`termroost_core::code_map::scan`). What their names refer to is asked of
//! the language servers the editor uses, while the map is on screen. Each
//! time more is known, a thread makes a new [`Graph`] of it. What changed
//! since the map was first complete is marked until that is cleared.

mod canvas;
mod compare;
mod layout;
mod view;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::{Rectangle, Task};
use serde_json::{Value, json};
use termroost_core::code_map::graph::{Graph, Note, Place};
use termroost_core::code_map::links::{Links, Progress};
use termroost_core::code_map::said::{self, Said};
use termroost_core::code_map::scan::{Batch, Scanner};
use termroost_core::code_map::scene::{Change, Detail, Options, Part, Scene, Scope, Sight};
use termroost_core::git::{Commit, Repo, is_within, same_path};
use termroost_core::lsp::client::{Answer, RequestId, Status};
use termroost_core::mcp::{Call, ToolResult};

use crate::app::{App, Message};
use crate::editor::{DocId, DocKind, OpenFile};
use canvas::{Camera, Did};
use compare::{Against, Commits, Compared};
use layout::Plan;

/// How often a map that isn't complete asks on, and shows what is new.
pub const TICK: Duration = Duration::from_millis(400);
/// How long after an agent asks what the map says it is told: what it wrote
/// just before has to be read first.
const READ_AFTER: Duration = Duration::from_millis(700);
/// The longest an agent waits for a map that is still being made.
const READ_WITHIN: Duration = Duration::from_secs(40);
/// How long a map that isn't on screen is kept up to date after an agent
/// asked what it says.
const KEPT_UP: Duration = Duration::from_secs(120);
/// The most places an agent is told of at once.
const MAX_LISTED: usize = 150;
/// How often, at most, the map is drawn anew while it is first asked about.
const REDRAW: Duration = Duration::from_millis(1200);

#[derive(Clone, Debug)]
pub enum MapMsg {
    /// Show the map of the project on screen.
    Open,
    /// Files were read, the first time or because they changed.
    Read(DocId, Batch),
    /// The text of files that have to be asked about again.
    Texts(DocId, Vec<(Arc<str>, Arc<str>)>),
    /// The map as it was known when it was asked for.
    Drawn(DocId, Arc<Graph>),
    /// Time to ask on.
    Tick,
    /// Something done on the map.
    Did(DocId, Did),
    /// Stand somewhere else.
    Go(DocId, Scope),
    /// Show what is there for tests, or don't.
    Tests(DocId, bool),
    /// Show where types are only named, or don't.
    Types(DocId, bool),
    /// Show a place's code, in the editor.
    OpenCode(DocId, Place),
    /// Take back something said of a place, or of what it has to do with
    /// another.
    Unsay(DocId, Place, Option<Place>, String),
    /// Open the menu of commits to compare with, or close it.
    Commits(DocId, bool),
    /// The commits for it were read.
    CommitsRead(DocId, Result<Vec<Commit>, String>),
    /// Compare with a commit; `None`: with how things were when the map
    /// opened.
    Compare(DocId, Option<Against>),
    /// The maps of a commit: before it, and with it where that is what is
    /// shown.
    Compared(DocId, Against, Result<(Arc<Graph>, Option<Arc<Graph>>), String>),
    /// Show what a commit of the project on screen changed.
    OpenCommit(Commit),
    /// What changed until now is known: mark what does from here on.
    ClearChanges(DocId),
}

impl MapMsg {
    /// Whether the message may be logged: not what is in people's files,
    /// nor each move of the pointer.
    pub fn loggable(&self) -> bool {
        matches!(self, MapMsg::Open | MapMsg::Tests(..) | MapMsg::Types(..) | MapMsg::ClearChanges(_))
    }
}

/// One line of the list beside the map: something the picked part uses, or
/// that uses it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Tie {
    place: Place,
    /// How often.
    times: u32,
    change: Option<Change>,
    guess: bool,
    /// What was said of it: from where to where, and what.
    said: Vec<(Place, Place, Note)>,
}

/// What is said of the picked part.
#[derive(Debug, Default)]
struct Facts {
    /// What was said of it, or of what is in it.
    notes: Vec<(Place, Note)>,
    used_by: Vec<Tie>,
    uses: Vec<Tie>,
    /// With nothing picked: what changed in what is shown.
    changed: Vec<(Place, Change)>,
    changed_uses: Vec<Detail>,
}

/// An agent that waits to hear what the map says of a place.
struct Reader {
    call: Call,
    /// `absolute path#name`.
    place: String,
    since: Instant,
}

/// A project's map, open in place of the terminals.
pub struct MapDoc {
    root: PathBuf,
    /// The repository it is of, if it is one.
    repo: Option<Repo>,
    links: Links,
    /// What agents and people say of the code.
    said: Vec<Said>,
    /// Reads the project as long as the map is open.
    _scanner: Scanner,
    batches: async_channel::Receiver<Batch>,
    /// The project was read once.
    read: bool,
    /// Where asking stood when it was last looked at.
    progress: Progress,
    /// A thread makes the next map.
    drawing: bool,
    /// More is known than what is drawn.
    stale: bool,
    drawn_at: Option<Instant>,
    /// Texts are being read again.
    reading: bool,
    /// How many languages it was said are missing.
    missing: usize,
    readers: Vec<Reader>,
    /// Until when it is kept up to date though it isn't on screen.
    kept_up: Option<Instant>,
    now: Arc<Graph>,
    /// The map what changed is told by; `None` until there is a whole one.
    since: Option<Arc<Graph>>,
    /// What it is compared with instead, if the user chose to.
    compared: Option<Compared>,
    /// The commits to choose from, while their menu is open.
    commits: Option<Commits>,

    /// Where one stands; `None` until there is something to stand on.
    scope: Option<Scope>,
    back: Vec<Scope>,
    options: Options,
    way: Vec<(String, Scope)>,
    scene: Scene,
    plan: Plan,
    /// Counts the scenes and plans.
    version: u64,
    camera: Camera,
    picked: Option<Part>,
    facts: Facts,
}

impl std::fmt::Debug for MapDoc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Not what is in the project: logs must not show people's code.
        f.debug_struct("MapDoc").field("files", &self.links.files().len()).field("progress", &self.progress).finish()
    }
}

impl MapDoc {
    fn new(root: PathBuf) -> MapDoc {
        let (tx, batches) = async_channel::unbounded();
        MapDoc {
            links: Links::new(&root),
            said: Vec::new(),
            _scanner: Scanner::start(&root, tx),
            repo: compare::repo_in(&root),
            root,
            batches,
            read: false,
            progress: Progress::default(),
            drawing: false,
            stale: false,
            drawn_at: None,
            reading: false,
            missing: 0,
            readers: Vec::new(),
            kept_up: None,
            now: Arc::default(),
            since: None,
            compared: None,
            commits: None,
            scope: None,
            back: Vec::new(),
            options: Options::default(),
            way: Vec::new(),
            scene: Scene::default(),
            plan: Plan::default(),
            version: 0,
            camera: Camera::default(),
            picked: None,
            facts: Facts::default(),
        }
    }

    fn sight(&self) -> Sight<'_> {
        let (now, before) = match &self.compared {
            None => (&self.now, &self.since),
            Some(compared) => (compared.after.as_ref().unwrap_or(&self.now), &compared.before),
        };
        Sight { now, before: before.as_deref(), options: self.options }
    }

    /// Whether there is nothing to wait for: all was asked, and is drawn.
    pub fn is_done(&self) -> bool {
        self.is_drawn() && self.compared.as_ref().is_none_or(Compared::is_done)
    }

    /// All that is known of what is there now is on the map.
    fn is_drawn(&self) -> bool {
        self.knows_all() && !self.stale && !self.drawing
    }

    /// All that can be known of what is there now is.
    fn knows_all(&self) -> bool {
        self.read && self.links.is_done()
    }

    /// Something differs from when the map was first complete.
    fn has_changes(&self) -> bool {
        self.since.as_ref().is_some_and(|since| !Arc::ptr_eq(since, &self.now) && **since != *self.now)
    }

    /// Works out what is shown. `afresh`: what is shown is another part of
    /// the project, so nothing has a place to keep.
    fn look(&mut self, afresh: bool) {
        let scope = match &self.scope {
            Some(scope) => scope.clone(),
            None => {
                let start = self.sight().start();
                // Nothing read: there is nowhere to start yet.
                if self.now.places.is_empty() {
                    return;
                }
                self.scope = Some(start.clone());
                start
            }
        };
        let scene = self.sight().scene(&scope);
        self.way = self.sight().way(&scope);
        self.plan = if afresh {
            layout::plan(&scene)
        } else {
            let parts = self.scene.blocks.iter().map(|b| b.part.clone());
            let kept: HashMap<Part, Rectangle> = parts.zip(self.plan.places.iter().copied()).collect();
            layout::keep(&scene, &kept)
        };
        self.scene = scene;
        self.version += 1;
        if afresh {
            self.camera = Camera::default();
        }
        self.gather();
    }

    /// Works out what is said of the picked part, or of the function one
    /// stands at.
    fn gather(&mut self) {
        let part = match (&self.picked, &self.scope) {
            (Some(part), _) => part.clone(),
            (None, Some(Scope::Item(place))) => Part::of(place.clone()),
            _ => {
                let (changed, changed_uses) =
                    self.scope.as_ref().map(|scope| self.sight().changes(scope)).unwrap_or_default();
                self.facts = Facts { changed, changed_uses, ..Facts::default() };
                return;
            }
        };
        let sight = self.sight();
        let used_by = tied(sight.details(None, Some(&part)), |d| &d.from);
        let uses = tied(sight.details(Some(&part), None), |d| &d.to);
        let notes = sight.notes(&part).into_iter().map(|(place, note)| (place.clone(), note.clone())).collect();
        self.facts = Facts { notes, used_by, uses, ..Facts::default() };
    }

    fn go(&mut self, scope: Scope) {
        if self.scope.as_ref() == Some(&scope) {
            return;
        }
        self.back.extend(self.scope.replace(scope));
        self.picked = None;
        self.look(true);
    }

    /// Goes back to where one stood before. Returns whether there was such
    /// a place.
    pub fn go_back(&mut self) -> bool {
        let Some(scope) = self.back.pop() else { return false };
        self.scope = Some(scope);
        self.picked = None;
        self.look(true);
        true
    }

    /// Goes into a part; `false` when one is at it already.
    fn enter(&mut self, part: &Part) -> bool {
        let scope = part.scope();
        if self.scope.as_ref() == Some(&scope) {
            return false;
        }
        self.go(scope);
        true
    }

    /// What it says of `place` (`absolute path#name`), for an agent.
    fn says_of(&self, place: &str) -> ToolResult {
        let (path, name) = place.split_once('#').unwrap_or((place, ""));
        let path: PathBuf = Path::new(path).components().collect();
        let below = path.components().skip(self.root.components().count());
        let file = below.map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        let place = Place { file: file.as_str().into(), name: name.trim().into(), nth: 0 };
        let part = match (place.is_top(), self.now.places.contains_key(&place)) {
            (false, true) => Part::Item(place),
            (true, true) => Part::File(place.file),
            (true, false) if path.is_dir() => Part::Folder(place.file),
            _ => return ToolResult::error(format!("{} is not on the map.", place.end())),
        };
        let sight = Sight { before: None, options: Options { tests: true, types: true }, now: &self.now };
        let listed = |ties: Vec<Tie>| -> Vec<Value> {
            let one = |tie: &Tie| {
                let mut one = json!({ "place": tie.place.end(), "times": tie.times });
                if tie.guess {
                    one["unconfirmed"] = json!(true);
                }
                if !tie.said.is_empty() {
                    one["notes"] = tie.said.iter().map(|(_, _, note)| note.label.as_str()).collect();
                }
                one
            };
            ties.iter().take(MAX_LISTED).map(one).collect()
        };
        let mut said = json!({
            "used_by": listed(tied(sight.details(None, Some(&part)), |d| &d.from)),
            "uses": listed(tied(sight.details(Some(&part), None), |d| &d.to)),
            "notes": sight.notes(&part).iter().map(|(_, note)| note.label.as_str()).collect::<Vec<_>>(),
        });
        if !self.is_drawn() {
            said["incomplete"] = json!("The map is still being made: ask again in a minute for all of it.");
        }
        ToolResult::ok(serde_json::to_string_pretty(&said).expect("serializes"))
    }
}

/// What is at the other end of each use, those that matter most first.
fn tied(details: Vec<Detail>, end: impl Fn(&Detail) -> &Place) -> Vec<Tie> {
    let mut ties: HashMap<Place, Tie> = HashMap::new();
    for detail in details {
        let (uses, change) = (detail.uses, detail.change);
        let place = end(&detail).clone();
        let times = uses.calls + uses.types;
        let said = detail.notes.iter().map(|note| (detail.from.clone(), detail.to.clone(), note.clone())).collect();
        let said: Vec<_> = said;
        ties.entry(place.clone())
            .and_modify(|tie| {
                tie.times += times;
                tie.guess &= uses.is_guess();
                tie.said.extend(said.iter().cloned());
                if tie.change != change {
                    tie.change = Some(Change::Changed);
                }
            })
            .or_insert(Tie { place, times, change, guess: uses.is_guess(), said });
    }
    let mut ties: Vec<Tie> = ties.into_values().collect();
    ties.sort_by(|a, b| {
        (a.change.is_none(), std::cmp::Reverse(a.times), &a.place).cmp(&(
            b.change.is_none(),
            std::cmp::Reverse(b.times),
            &b.place,
        ))
    });
    ties
}

/// Whether `root` is too wide to be a project: the user's home folder, or
/// the top of a drive.
fn too_wide(root: &Path) -> bool {
    let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
    root.parent().is_none() || home.is_some_and(|home| home.starts_with(root))
}

impl App {
    fn map_mut(&mut self, id: DocId) -> Option<&mut MapDoc> {
        match &mut self.doc_mut(id)?.kind {
            DocKind::Map(map) => Some(map),
            _ => None,
        }
    }

    /// The map on screen.
    fn shown_map(&self) -> Option<(DocId, &MapDoc)> {
        match self.shown_doc().filter(|_| self.settings.is_none()) {
            Some(OpenFile { id, kind: DocKind::Map(map), .. }) => Some((*id, map)),
            _ => None,
        }
    }

    /// The maps to keep up to date: the one on screen, and those an agent
    /// asked about lately.
    fn live_maps(&self) -> Vec<(DocId, &MapDoc)> {
        let shown = self.shown_map().map(|(id, _)| id);
        let maps = self.editors.values().flat_map(|f| &f.open).filter_map(|d| match &d.kind {
            DocKind::Map(map) => Some((d.id, &**map)),
            _ => None,
        });
        let live = |map: &MapDoc| !map.readers.is_empty() || map.kept_up.is_some_and(|until| until > Instant::now());
        maps.filter(|(id, map)| shown == Some(*id) || live(map)).collect()
    }

    /// Whether a map has more to ask, to show, or to tell an agent.
    pub(crate) fn map_waits(&self) -> bool {
        let waits = |map: &MapDoc| !map.is_done() || !map.readers.is_empty() || map.links.can_ask_again(&self.lsp.hub);
        self.live_maps().iter().any(|(_, map)| waits(map))
    }

    /// Back from where one stands on the map, if it is on screen.
    pub(crate) fn map_back(&mut self) -> bool {
        let Some((id, _)) = self.shown_map() else { return false };
        self.map_mut(id).is_some_and(MapDoc::go_back)
    }

    pub(crate) fn update_map(&mut self, msg: MapMsg) -> Task<Message> {
        match msg {
            MapMsg::Open => return self.open_map(),
            MapMsg::Read(id, batch) => return self.map_read(id, batch),
            MapMsg::Texts(id, texts) => {
                let Some(map) = self.map_mut(id) else { return Task::none() };
                map.reading = false;
                for (file, text) in texts {
                    map.links.text(&file, text);
                }
                return self.ask_map(id);
            }
            MapMsg::Drawn(id, graph) => {
                let Some(map) = self.map_mut(id) else { return Task::none() };
                map.drawing = false;
                map.drawn_at = Some(Instant::now());
                // The first whole one is arranged afresh, by its arrows; what
                // changes later leaves what is there in its place.
                let whole = map.since.is_none() && map.links.is_done() && !map.stale;
                let first = map.scope.is_none();
                map.now = graph;
                if whole {
                    map.since = Some(map.now.clone());
                }
                map.look(whole || first);
                let next = self.draw_map(id);
                self.answer_readers(id);
                return next;
            }
            MapMsg::Tick => {
                let live: Vec<DocId> = self.live_maps().into_iter().map(|(id, _)| id).collect();
                return Task::batch(live.into_iter().map(|id| self.ask_map(id)).collect::<Vec<_>>());
            }
            MapMsg::Did(id, did) => {
                let Some(map) = self.map_mut(id) else { return Task::none() };
                match did {
                    Did::Looked(camera) => map.camera = camera,
                    Did::Picked(part) => {
                        map.picked = part;
                        map.gather();
                    }
                    Did::Entered(part) => {
                        // Into the function one is at: its code.
                        if !map.enter(&part)
                            && let Part::Item(place) = part
                        {
                            return self.open_place(id, &place);
                        }
                    }
                }
            }
            MapMsg::Go(id, scope) => {
                if let Some(map) = self.map_mut(id) {
                    map.go(scope);
                }
            }
            MapMsg::Tests(id, tests) => {
                if let Some(map) = self.map_mut(id) {
                    map.options.tests = tests;
                    map.look(true);
                }
            }
            MapMsg::Types(id, types) => {
                if let Some(map) = self.map_mut(id) {
                    map.options.types = types;
                    map.look(true);
                }
            }
            MapMsg::OpenCode(id, place) => return self.open_place(id, &place),
            MapMsg::Unsay(id, from, to, label) => {
                let Some(map) = self.map_mut(id) else { return Task::none() };
                let to = to.map(|to| to.end());
                // The map hears of it from the disk, as of what agents say.
                if let Err(why) = said::remove(&map.root, &from.end(), to.as_deref(), Some(&label)) {
                    self.error = Some(why);
                }
            }
            MapMsg::Commits(id, open) => return self.open_commits(id, open),
            MapMsg::CommitsRead(id, commits) => {
                if let Some(Commits { read, .. }) = self.map_mut(id).and_then(|map| map.commits.as_mut()) {
                    *read = Some(commits);
                }
            }
            MapMsg::Compare(id, against) => return self.compare_map(id, against),
            MapMsg::Compared(id, against, graphs) => self.map_compared(id, &against, graphs),
            MapMsg::OpenCommit(commit) => return self.open_commit_map(commit),
            MapMsg::ClearChanges(id) => {
                if let Some(map) = self.map_mut(id) {
                    map.since = Some(map.now.clone());
                    map.look(false);
                }
            }
        }
        Task::none()
    }

    /// Shows the map of the session's project (opened if it isn't), or the
    /// terminals when it is the one on screen.
    fn open_map(&mut self) -> Task<Message> {
        if self.shown_map().is_some() {
            if let Some(files) = self.session_files_mut() {
                files.shown = None;
            }
            return self.focus_active();
        }
        let machine = self.files_machine();
        if let Some(host) = machine.host() {
            self.error = Some(format!("There is no map yet of projects on another computer ({host})."));
            return Task::none();
        }
        let Some(folder) = self.files_root() else { return Task::none() };
        // All of the repository the folder is in.
        let repo = self.active_repo().map(|r| r.worktree.clone());
        let root = repo.filter(|r| is_within(&folder, r)).unwrap_or(folder);
        self.show_map_of(root)
    }

    /// Shows the map of the project in folder `root`, in the session on
    /// screen.
    fn show_map_of(&mut self, root: PathBuf) -> Task<Message> {
        let Some(tab) = self.active_tab_id() else {
            self.error = Some("The map opens in place of a session's terminals: start a session first.".into());
            return Task::none();
        };
        if too_wide(&root) {
            self.error = Some(format!("{} is more than one project: there is no map of it.", root.display()));
            return Task::none();
        }
        let open = self.editors.get(&tab).into_iter().flat_map(|f| &f.open);
        let there =
            open.filter(|d| matches!(d.kind, DocKind::Map(_))).map(|d| (d.id, same_path(&d.path, &root))).next();
        if let Some((id, true)) = there {
            self.editors.entry(tab).or_default().shown = Some(id);
            return self.ask_map(id);
        }
        // The session works in another folder now.
        if let Some((id, false)) = there {
            self.close_doc(id);
        }
        let id = self.new_doc_id();
        let map = MapDoc::new(root.clone());
        let next = next_batch(id, map.batches.clone());
        let files = self.editors.entry(tab).or_default();
        files.open.push(OpenFile { id, path: root, kind: DocKind::Map(Box::new(map)) });
        files.shown = Some(id);
        next
    }

    /// Asks on, for the maps that are kept up to date.
    pub(crate) fn map_goes_on(&mut self) -> Task<Message> {
        let live: Vec<DocId> =
            self.live_maps().into_iter().filter(|(_, map)| !map.is_done()).map(|(id, _)| id).collect();
        Task::batch(live.into_iter().map(|id| self.ask_map(id)).collect::<Vec<_>>())
    }

    fn map_read(&mut self, id: DocId, batch: Batch) -> Task<Message> {
        self.lsp.hub.changed_on_disk(&batch.changes);
        // Both are in the app: the map is taken out for the while.
        let mut links = match self.map_mut(id) {
            Some(map) => std::mem::take(&mut map.links),
            None => return Task::none(),
        };
        links.update(batch.read, &batch.gone, &mut self.lsp.hub);
        let Some(map) = self.map_mut(id) else { return Task::none() };
        map.links = links;
        if let Some(said) = batch.said {
            map.said = said;
        }
        map.read = true;
        map.stale = true;
        let next = next_batch(id, map.batches.clone());
        Task::batch([next, self.ask_map(id)])
    }

    /// Asks the servers on, for the map `id` if it is to be kept up to date,
    /// and draws it if it is time to.
    pub(crate) fn ask_map(&mut self, id: DocId) -> Task<Message> {
        if !self.live_maps().iter().any(|(live, _)| *live == id) {
            return Task::none();
        }
        let Some(map) = self.map_mut(id) else { return Task::none() };
        let mut links = std::mem::take(&mut map.links);
        let more = links.ask(&mut self.lsp.hub);
        let Some(map) = self.map_mut(id) else { return Task::none() };
        map.links = links;
        map.stale |= map.links.take_news();
        let mut tasks = Vec::new();
        if more {
            tasks.push(Task::done(Message::Map(MapMsg::Tick)));
        }
        let unread = map.links.unread();
        if !unread.is_empty() && !map.reading {
            map.reading = true;
            tasks.push(read_texts(id, unread));
        }
        let mut wanted: Vec<_> = map.links.missing().collect();
        if std::mem::replace(&mut map.missing, wanted.len()) == wanted.len() {
            wanted.clear();
        }
        tasks.push(self.draw_map(id));
        tasks.push(self.languages_wanted(&wanted));
        tasks.push(self.read_compared(id));
        self.answer_readers(id);
        Task::batch(tasks)
    }

    /// Makes the next map on a thread, if more is known than is drawn. Not
    /// each time an answer comes, and once there is a whole map, with new
    /// arrows only when all of them are known.
    fn draw_map(&mut self, id: DocId) -> Task<Message> {
        let Some(map) = self.map_mut(id) else { return Task::none() };
        let due = map.links.is_done() || map.since.is_some() || map.drawn_at.is_none_or(|at| at.elapsed() >= REDRAW);
        if !map.stale || map.drawing || !due {
            return Task::none();
        }
        map.drawing = true;
        map.stale = false;
        map.progress = map.links.progress();
        let (files, said, last) = (map.links.files().clone(), map.said.clone(), map.now.clone());
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(Arc::new(Graph::of(&files, &said, &last)));
        });
        Task::perform(async move { rx.recv().await.unwrap_or_default() }, move |g| Message::Map(MapMsg::Drawn(id, g)))
    }

    /// Takes a server's answer to something a map asked. Returns whether
    /// one did.
    pub(crate) fn map_answered(&mut self, id: RequestId, answer: &Result<Answer, String>) -> bool {
        let maps = self.editors.values_mut().flat_map(|f| &mut f.open).filter_map(|d| match &mut d.kind {
            DocKind::Map(map) => Some(map),
            _ => None,
        });
        for map in maps {
            if map.links.answered(id, answer) {
                map.stale |= map.links.take_news();
                return true;
            }
        }
        false
    }

    /// Language servers were installed: what no server could say is asked
    /// again.
    pub(crate) fn map_languages_changed(&mut self) {
        for doc in self.editors.values_mut().flat_map(|f| &mut f.open) {
            if let DocKind::Map(map) = &mut doc.kind
                && map.links.installed_changed()
            {
                // What it showed was guessed: what changes is told by the
                // first map that isn't.
                map.since = None;
                map.stale = true;
            }
        }
    }

    /// Closes the maps of projects in `folder`, which is to be deleted.
    pub(crate) fn close_maps_in(&mut self, folder: &Path) {
        let maps = self.editors.values().flat_map(|f| &f.open).filter(|d| matches!(d.kind, DocKind::Map(_)));
        let inside: Vec<DocId> = maps.filter(|d| is_within(&d.path, folder)).map(|d| d.id).collect();
        for id in inside {
            self.close_doc(id);
        }
    }

    /// A map closes: the files it was asking about are left.
    pub(crate) fn map_closed(&mut self, map: &mut MapDoc) {
        map.links.stop(&mut self.lsp.hub);
    }

    /// Shows the code of a place of the map, in the editor.
    fn open_place(&mut self, id: DocId, place: &Place) -> Task<Message> {
        let Some(map) = self.map_mut(id) else { return Task::none() };
        let path = place.file.split('/').fold(map.root.clone(), |path, part| path.join(part));
        let line = map.now.places.get(place).map(|about| about.line as u32 + 1);
        self.open_file_at(path, line)
    }

    /// An agent asks what the map of a project says of `place` (`absolute
    /// path#name`). It is told once the map has caught up with the files: it
    /// may have written some just now, and the map may not be on screen.
    pub(crate) fn read_code_map(&mut self, call: Call, place: String) -> Task<Message> {
        if call.host.is_some() {
            call.answer(ToolResult::error(crate::mcp::NO_REMOTE_MAP));
            return Task::none();
        }
        let path = PathBuf::from(place.split('#').next().unwrap_or_default());
        let maps = self.editors.values().flat_map(|f| &f.open).filter(|d| matches!(d.kind, DocKind::Map(_)));
        // The innermost: a repository may hold another.
        let of = maps.filter(|d| is_within(&path, &d.path)).max_by_key(|d| d.path.as_os_str().len()).map(|d| d.id);
        let Some((id, map)) = of.and_then(|id| Some((id, self.map_mut(id)?))) else {
            call.answer(ToolResult::error(
                "No map of that project is open. The user opens it with the map button of the Files tab, \
                 or Ctrl+Shift+G.",
            ));
            return Task::none();
        };
        let now = Instant::now();
        map.readers.push(Reader { call, place, since: now });
        map.kept_up = Some(now + KEPT_UP);
        self.ask_map(id)
    }

    /// Tells the agents that wait what map `id` says, once it has caught up
    /// or they waited long enough.
    fn answer_readers(&mut self, id: DocId) {
        let Some(map) = self.map_mut(id) else { return };
        let drawn = map.is_drawn();
        let due = |r: &Reader| {
            let waited = r.since.elapsed();
            (drawn && waited >= READ_AFTER) || waited >= READ_WITHIN
        };
        let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut map.readers).into_iter().partition(due);
        map.readers = waiting;
        for reader in due {
            reader.call.answer(map.says_of(&reader.place));
        }
    }

    /// What the map waits for, if it does: `None` once it is complete.
    fn map_status(&self, map: &MapDoc) -> Option<String> {
        if !map.read {
            return Some("Reading…".into());
        }
        if map.links.is_done() {
            return map.compared.as_ref().filter(|c| !c.is_done()).map(|_| "Reading the commit…".into());
        }
        if map.since.is_some() {
            return Some("Updating…".into());
        }
        let Progress { known, unknown, total } = map.progress;
        let starting = map.links.asking().find_map(|path| match self.lsp.hub.status(path) {
            Status::Starting(name) => Some(format!("Starting {name}…")),
            Status::Busy(name, what) => Some(format!("{name}: {what}…")),
            _ => None,
        });
        if let Some(starting) = starting.filter(|_| known + unknown == 0) {
            return Some(starting);
        }
        Some(format!("Tracing calls… {}%", (known + unknown) * 100 / total.max(1)))
    }
}

/// Waits for the next files a project's scanner reads.
fn next_batch(id: DocId, batches: async_channel::Receiver<Batch>) -> Task<Message> {
    Task::future(async move { batches.recv().await.ok() })
        .and_then(move |batch| Task::done(Message::Map(MapMsg::Read(id, batch))))
}

/// Reads files again on a thread.
fn read_texts(id: DocId, files: Vec<(Arc<str>, PathBuf)>) -> Task<Message> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let read = files.into_iter().map(|(file, path)| {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let text: Arc<str> = text.strip_prefix('\u{feff}').unwrap_or(&text).into();
            (file, text)
        });
        let _ = tx.send_blocking(read.collect::<Vec<_>>());
    });
    Task::perform(async move { rx.recv().await.unwrap_or_default() }, move |t| Message::Map(MapMsg::Texts(id, t)))
}

#[cfg(test)]
mod tests;
