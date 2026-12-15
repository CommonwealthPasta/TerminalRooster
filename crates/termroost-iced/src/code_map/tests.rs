use std::path::Path;
use std::time::{Duration, Instant};

use iced::{Point, Size};
use termroost_core::code_map::commits;
use termroost_core::git::Rev;
use termroost_core::lsp::client::Hub;

use super::*;
use crate::editor::EditorMsg;
use crate::editor::tests::app_with_a_project;

const WINDOW: Size = Size::new(1500.0, 900.0);

fn write(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A program of two parts: `app`, whose `main` calls `draw` and `load`, and
/// `core`, whose `load` calls `read`.
fn shop(root: &Path) {
    write(root, "app/src/main.rs", "fn main() {\n    draw();\n    core::load();\n}\n");
    write(root, "app/src/view.rs", "pub fn draw() {}\n");
    write(root, "core/src/lib.rs", "pub fn load() -> Cart {\n    read()\n}\n\npub struct Cart;\n");
    write(root, "core/src/disk.rs", "pub fn read() -> Cart {\n    Cart\n}\n");
    write(root, "core/tests/all.rs", "#[test]\nfn works() {\n    load();\n}\n");
}

fn send(app: &mut App, msg: MapMsg) {
    let _ = app.update(Message::Map(msg));
}

fn shown(app: &App) -> (DocId, &MapDoc) {
    app.shown_map().expect("a map on screen")
}

/// The app's map, on screen or not.
fn the_map(app: &App) -> (DocId, &MapDoc) {
    let mut maps = app.editors.values().flat_map(|f| &f.open).filter_map(|d| match &d.kind {
        DocKind::Map(map) => Some((d.id, &**map)),
        _ => None,
    });
    maps.next().expect("a map")
}

/// Does what the app's tasks and subscriptions would do for a map next.
/// (Tests run no tasks.)
fn step(app: &mut App) {
    let servers = app.lsp.hub.incoming();
    let (id, map) = the_map(app);
    if let Ok(batch) = map.batches.try_recv() {
        send(app, MapMsg::Read(id, batch));
    }
    let (_, map) = the_map(app);
    if map.drawing {
        let graph = Graph::of(map.links.files(), &map.said, &map.now);
        send(app, MapMsg::Drawn(id, Arc::new(graph)));
    }
    let (_, map) = the_map(app);
    if let Some(compared) = map.compared.as_ref().filter(|c| c.reading && !c.is_done()) {
        let of = |rev: Rev| Arc::new(commits::graph(map.repo.as_ref().unwrap(), &rev, map.links.files()).unwrap());
        let graphs = match &compared.against {
            Against::Since(c) => (of(Rev::Commit(c.id.clone())), None),
            Against::Only(c) => (of(Rev::Before(c.id.clone())), Some(of(Rev::Commit(c.id.clone())))),
        };
        let against = compared.against.clone();
        send(app, MapMsg::Compared(id, against, Ok(graphs)));
    }
    let (_, map) = the_map(app);
    if map.reading {
        let texts = map.links.unread().into_iter().map(|(file, path)| {
            let text = std::fs::read_to_string(path).unwrap();
            (file, Arc::from(text))
        });
        let texts = texts.collect();
        send(app, MapMsg::Texts(id, texts));
    }
    let mut said = Vec::new();
    while let Ok(message) = servers.try_recv() {
        said.push(message);
    }
    if !said.is_empty() {
        let _ = app.update(Message::Editor(EditorMsg::Server(said)));
    }
    if app.map_waits() {
        send(app, MapMsg::Tick);
    }
}

/// Goes on until the map is complete.
fn settle(app: &mut App, limit: Duration) {
    let until = Instant::now() + limit;
    loop {
        step(app);
        if the_map(app).1.is_done() {
            return;
        }
        assert!(Instant::now() < until, "the map took too long: {:?}", the_map(app).1);
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Settles once the project's scanner has heard of a change.
fn settle_after_a_change(app: &mut App) {
    let (id, map) = shown(app);
    let batch = map.batches.recv_blocking().unwrap();
    send(app, MapMsg::Read(id, batch));
    settle(app, Duration::from_secs(10));
}

fn open(root: &Path) -> App {
    let mut app = app_with_a_project(root, root);
    send(&mut app, MapMsg::Open);
    settle(&mut app, Duration::from_secs(10));
    app
}

/// The parts shown, those outside in brackets, and the arrows.
fn seen(app: &App) -> (Vec<String>, Vec<String>) {
    let (_, map) = shown(app);
    let name = |i: usize| {
        let block = &map.scene.blocks[i];
        if block.outside { format!("({})", block.label) } else { block.label.clone() }
    };
    let blocks = (0..map.scene.blocks.len()).map(name).collect();
    (blocks, map.scene.arrows.iter().map(|a| format!("{} > {}", name(a.from), name(a.to))).collect())
}

#[test]
fn the_map_goes_from_the_whole_project_down_to_a_function() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let mut app = open(dir.path());
    assert_eq!(seen(&app), (vec!["app".into(), "core".into()], vec!["app > core".into()]));
    assert!(shown(&app).1.scene.arrows[0].uses.is_guess(), "no language server said so");

    let (id, map) = shown(&app);
    let core = map.scene.blocks[1].part.clone();
    send(&mut app, MapMsg::Did(id, Did::Entered(core)));
    let (blocks, arrows) = seen(&app);
    assert_eq!(blocks, ["disk.rs", "lib.rs", "(app)"]);
    assert_eq!(arrows, ["lib.rs > disk.rs", "(app) > lib.rs"]);

    let load = Place { file: "core/src/lib.rs".into(), name: "load".into(), nth: 0 };
    send(&mut app, MapMsg::Go(id, Scope::Item(load)));
    let facts = &shown(&app).1.facts;
    let names = |ties: &[Tie]| ties.iter().map(|t| t.place.name.to_string()).collect::<Vec<_>>();
    assert_eq!((names(&facts.used_by), names(&facts.uses)), (vec!["main".into()], vec!["read".into()]));

    // With the mouse's back button, one step at a time.
    let _ = app.update(Message::BackButton { forward: false });
    assert_eq!(seen(&app).0, blocks);
    let _ = app.update(Message::BackButton { forward: false });
    assert_eq!(seen(&app).0, ["app", "core"]);
}

#[test]
fn tests_are_shown_when_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let mut app = open(dir.path());
    let (id, _) = shown(&app);
    send(&mut app, MapMsg::Go(id, Scope::Folder("core".into())));
    assert!(!seen(&app).0.contains(&"tests".to_owned()), "{:?}", seen(&app));
    send(&mut app, MapMsg::Tests(id, true));
    assert!(seen(&app).0.contains(&"tests".to_owned()), "{:?}", seen(&app));
}

#[test]
fn what_an_agent_changes_is_marked_until_it_is_cleared() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let mut app = open(dir.path());
    let (id, map) = shown(&app);
    assert!(!map.has_changes());
    let places: HashMap<Part, Rectangle> =
        map.scene.blocks.iter().map(|b| b.part.clone()).zip(map.plan.places.iter().copied()).collect();

    write(dir.path(), "app/src/view.rs", "pub fn draw() {\n    read();\n}\n");
    write(dir.path(), "net/src/lib.rs", "pub fn fetch() {\n    load();\n}\n");
    settle_after_a_change(&mut app);
    let (_, map) = shown(&app);
    assert!(map.has_changes());
    let change = |label: &str| map.scene.blocks.iter().find(|b| b.label == label).unwrap().change;
    assert_eq!(change("app"), Some(Change::Changed));
    assert_eq!(change("core"), None);
    assert_eq!(change("net"), Some(Change::Added));
    for (block, place) in map.scene.blocks.iter().zip(&map.plan.places) {
        if let Some(before) = places.get(&block.part) {
            assert_eq!(place.size(), before.size(), "{} stays as it is", block.label);
        }
    }

    send(&mut app, MapMsg::ClearChanges(id));
    let (_, map) = shown(&app);
    assert!(!map.has_changes() && map.scene.blocks.iter().all(|b| b.change.is_none()));
}

/// Runs git in `dir`; `false` when there is none.
fn git(dir: &Path, args: &[&str]) -> bool {
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
    let out = std::process::Command::new("git").args(who).args(args).current_dir(dir).output();
    out.is_ok_and(|out| out.status.success())
}

#[test]
fn the_map_is_compared_with_commits() {
    let dir = tempfile::tempdir().unwrap();
    if !git(dir.path(), &["init", "-q"]) {
        return eprintln!("git not available; skipping");
    }
    let commit = |subject: &str| {
        assert!(git(dir.path(), &["add", "-A"]) && git(dir.path(), &["commit", "-q", "-m", subject]));
    };
    shop(dir.path());
    // Code the map passes over, though git has it.
    write(dir.path(), ".storybook/main.ts", "export function story() {}\n");
    write(dir.path(), "gen/made.ts", "export function made() {}\n");
    assert!(git(dir.path(), &["add", "-f", "gen/made.ts"]));
    write(dir.path(), ".gitignore", "gen/\n");
    commit("First");
    write(dir.path(), "app/src/view.rs", "pub fn draw() {\n    frame();\n}\n\nfn frame() {}\n");
    commit("Frame the view");
    write(dir.path(), "net/src/lib.rs", "pub fn fetch() {\n    load();\n}\n");
    std::fs::remove_file(dir.path().join("core/src/disk.rs")).unwrap();
    commit("Load over the network");
    let mut app = open(dir.path());
    let (id, map) = shown(&app);
    assert!(map.facts.changed.is_empty(), "nothing since it opened");
    let log = map.repo.as_ref().unwrap().log(false, 10).unwrap();
    let changed = |app: &App| -> Vec<String> {
        let (_, map) = shown(app);
        map.facts.changed.iter().map(|(place, change)| format!("{} {change:?}", place.name)).collect()
    };

    // What one changed, as it was then.
    send(&mut app, MapMsg::Compare(id, Some(Against::Only(log[1].clone()))));
    settle(&mut app, Duration::from_secs(10));
    assert_eq!(changed(&app), ["draw Changed", "frame Added"]);
    assert_eq!(seen(&app).0, ["app", "core"], "there was no `net` yet");
    // What changed since the first: that, and what came later.
    send(&mut app, MapMsg::Compare(id, Some(Against::Since(log[2].clone()))));
    settle(&mut app, Duration::from_secs(10));
    assert_eq!(changed(&app), ["draw Changed", "frame Added", "read Removed", "fetch Added"]);
    assert_eq!(seen(&app).0, ["app", "core", "net"]);
    let arrow = |app: &App, name: &str| {
        let (_, map) = shown(app);
        let at = seen(app).1.iter().position(|a| a == name).unwrap_or_else(|| panic!("{:?}", seen(app).1));
        map.scene.arrows[at].change
    };
    assert_eq!(arrow(&app, "net > core"), Some(Change::Added));
    // The first commit of all is all new.
    send(&mut app, MapMsg::Compare(id, Some(Against::Only(log[2].clone()))));
    settle(&mut app, Duration::from_secs(10));
    assert!(shown(&app).1.scene.blocks.iter().all(|b| b.change == Some(Change::Added)));

    send(&mut app, MapMsg::Compare(id, None));
    assert!(changed(&app).is_empty() && seen(&app).0.contains(&"net".to_owned()), "back to what is there");

    // From the Git tab, with the map of another folder on screen: that of
    // the commit's own repository shows.
    let place = dir.path().to_path_buf();
    let statuses = vec![((None, place.clone()), termroost_core::git::Status::of(&place))];
    let _ = app.update(Message::GitStatus { statuses, gone: vec![] });
    let elsewhere = tempfile::tempdir().unwrap();
    write(elsewhere.path(), "a.py", "def a(): pass\n");
    let _ = app.show_map_of(elsewhere.path().to_path_buf());
    settle(&mut app, Duration::from_secs(10));
    let (id, _) = shown(&app);
    send(&mut app, MapMsg::Compare(id, Some(Against::Only(log[1].clone()))));
    assert!(app.error.take().is_some() && shown(&app).1.compared.is_none(), "it has no commits");
    send(&mut app, MapMsg::OpenCommit(log[1].clone()));
    settle(&mut app, Duration::from_secs(10));
    assert_eq!(changed(&app), ["draw Changed", "frame Added"]);
}

/// What an agent is told the map says of `place`, once it is.
fn reads(app: &mut App, place: String) -> termroost_core::mcp::ToolResult {
    let tool = termroost_core::mcp::Tool::ReadCodeMap { place };
    let (call, answered) = termroost_core::mcp::Call::new(tool, Vec::new());
    let _ = app.update(Message::Mcp(crate::mcp::McpMsg::Call(call)));
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(answer) = answered.try_recv() {
            return answer;
        }
        assert!(Instant::now() < until, "the agent never heard");
        step(app);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_agent_reads_the_map_as_it_is_now_though_nobody_looks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    shop(&root);
    let mut app = app_with_a_project(dir.path(), &root);
    send(&mut app, MapMsg::Open);
    settle(&mut app, Duration::from_secs(10));
    // The user goes back to the terminals, and an agent writes.
    send(&mut app, MapMsg::Open);
    assert!(app.shown_map().is_none());
    write(&root, "app/src/view.rs", "pub fn draw() {\n    frame();\n}\n\nfn frame() {}\n");
    let at = |end: &str| root.join(end).to_string_lossy().into_owned();
    let read = reads(&mut app, at("app/src/view.rs#frame"));
    assert!(!read.is_error && !read.text.contains("incomplete"), "{read:?}");
    let read: serde_json::Value = serde_json::from_str(&read.text).unwrap();
    assert_eq!(read["used_by"][0]["place"], "app/src/view.rs#draw");

    // A folder beside it, whose name only starts the same.
    let beside = dir.path().join("app-2/app/src/view.rs#frame");
    let refused = reads(&mut app, beside.to_string_lossy().into_owned());
    assert!(refused.is_error && refused.text.starts_with("No map of that project is open."), "{refused:?}");
}

/// With the rust-analyzer this computer has, if it has one.
#[test]
fn installing_a_language_is_no_change_to_the_project() {
    if !termroost_core::lsp::servers().contains_key("rust-analyzer") {
        return eprintln!("rust-analyzer not installed; skipping");
    }
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    write(dir.path(), "src/main.rs", "mod store;\n\nfn main() {\n    store::Disk.load();\n}\n");
    let store =
        "pub struct Disk;\npub struct Net;\nimpl Disk { pub fn load(&self) {} }\nimpl Net { pub fn load(&self) {} }\n";
    write(dir.path(), "src/store.rs", store);
    let mut app = open(dir.path());
    assert!(the_map(&app).1.now.uses.is_empty(), "two are called `load`: nothing is guessed");
    app.lsp.hub = Hub::new();
    app.map_languages_changed();
    settle(&mut app, Duration::from_secs(180));
    let (_, map) = the_map(&app);
    assert!(!map.now.uses.is_empty(), "now it is known which");
    assert!(!map.has_changes() && map.facts.changed_uses.is_empty() && map.facts.changed.is_empty());
    app.lsp.hub.shutdown();
}

#[test]
fn what_is_not_code_has_a_page_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let said = "{ \"links\": [\n{\"from\":\"app/src/view.rs#draw\",\"to\":\"Sentry\",\"outside\":true,\"label\":\"Reports errors\"}\n] }\n";
    write(dir.path(), termroost_core::code_map::said::FILE, said);
    let mut app = open(dir.path());
    let (id, _) = shown(&app);
    send(&mut app, MapMsg::Go(id, Scope::Item(Place::outside("Sentry"))));
    let (id, map) = shown(&app);
    assert_eq!(map.facts.used_by.len(), 1);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), WINDOW, app.view_map(id, map));
    assert!(ui.find("Not code of this project").is_ok());
    assert!(ui.find("Show code").is_err(), "there is none to show");
}

#[test]
fn the_maps_of_a_folder_that_goes_are_closed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    shop(&root);
    let mut app = app_with_a_project(dir.path(), &root);
    send(&mut app, MapMsg::Open);
    let (id, _) = shown(&app);
    app.close_maps_in(&dir.path().join("rep"));
    assert!(app.doc(id).is_some(), "another folder");
    app.close_maps_in(dir.path());
    assert!(app.doc(id).is_none());
}

/// An agent's call, answered by a thread.
fn call(app: &mut App, tool: termroost_core::mcp::Tool) -> termroost_core::mcp::ToolResult {
    let (call, answered) = termroost_core::mcp::Call::new(tool, Vec::new());
    let _ = app.update(Message::Mcp(crate::mcp::McpMsg::Call(call)));
    answered.recv_blocking().expect("an answer")
}

#[test]
fn what_an_agent_says_of_the_code_is_on_the_map() {
    use termroost_core::mcp::Tool;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    shop(dir.path());
    let mut app = open(dir.path());
    let at = |end: &str| dir.path().join(end).to_string_lossy().into_owned();
    let link =
        |to: Option<String>, label: &str| Tool::LinkCode { from: at("app/src/view.rs#draw"), to, label: label.into() };
    let wrong = call(&mut app, link(Some(at("core/src/disk.rs#write")), "x"));
    assert!(wrong.is_error && wrong.text.contains("no function or type write"), "{wrong:?}");

    assert!(!call(&mut app, link(Some(at("core/src/disk.rs#read")), "Over a pipe")).is_error);
    assert!(!call(&mut app, link(Some("Sentry".into()), "Reports errors")).is_error);
    assert!(!call(&mut app, link(None, "Runs each frame")).is_error);
    while shown(&app).1.said.len() < 3 {
        settle_after_a_change(&mut app);
    }
    assert_eq!(seen(&app).0, ["app", "core", "(Sentry)"]);
    let (id, map) = shown(&app);
    let labels: Vec<_> = map.scene.arrows.iter().flat_map(|a| &a.notes).map(|n| n.label.as_str()).collect();
    assert_eq!(labels, ["Over a pipe", "Reports errors"]);

    // What it says of one function, to an agent that asks.
    let draw = Place { file: "app/src/view.rs".into(), name: "draw".into(), nth: 0 };
    send(&mut app, MapMsg::Go(id, Scope::Item(draw.clone())));
    assert_eq!(shown(&app).1.facts.notes.len(), 1);
    let read = reads(&mut app, at("app/src/view.rs#draw"));
    let read: serde_json::Value = serde_json::from_str(&read.text).unwrap();
    assert_eq!(read["used_by"][0]["place"], "app/src/main.rs#main");
    assert_eq!(read["uses"][0]["notes"][0], "Over a pipe");
    assert_eq!(read["notes"][0], "Runs each frame");

    // The user takes one back.
    send(&mut app, MapMsg::Unsay(id, draw, Some(Place::outside("Sentry")), "Reports errors".into()));
    settle_after_a_change(&mut app);
    assert_eq!(shown(&app).1.said.len(), 2);
}

#[test]
fn the_shortcut_shows_the_map_and_hides_it() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let mut app = open(dir.path());
    let (id, _) = shown(&app);
    let _ = app.update(Message::Shortcut(crate::keymap::Action::CodeMap));
    assert!(app.shown_map().is_none(), "the terminals are back");
    let _ = app.update(Message::Shortcut(crate::keymap::Action::CodeMap));
    assert_eq!(shown(&app).0, id, "the same map");
    let _ = app.update(Message::Editor(EditorMsg::Close(id)));
    assert!(app.doc(id).is_none());
}

#[test]
fn a_click_picks_a_part_and_a_double_click_goes_into_it() {
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let mut app = open(dir.path());
    // Clicks in the middle of part `at`, or beside the map without one.
    let click = |app: &mut App, at: Option<usize>, times: usize| {
        let (id, map) = shown(app);
        let space = Size::new(900.0, 600.0);
        let picture = canvas::Map {
            scene: &map.scene,
            plan: &map.plan,
            version: map.version,
            camera: map.camera,
            picked: map.picked.as_ref(),
        };
        let spot = at.map_or(Point::new(3.0, 3.0), |at| picture.spot(at, space));
        let page = iced::widget::canvas(picture).width(iced::Length::Fill).height(iced::Length::Fill);
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), space, page);
        ui.point_at(spot);
        for _ in 0..times {
            let _ = ui.simulate([
                iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
                iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)),
            ]);
        }
        for did in ui.into_messages().collect::<Vec<_>>() {
            send(app, MapMsg::Did(id, did));
        }
    };
    let core = shown(&app).1.scene.blocks[1].part.clone();
    click(&mut app, Some(1), 1);
    assert_eq!(shown(&app).1.picked, Some(core.clone()));
    assert_eq!(shown(&app).1.facts.used_by.len(), 1, "main");
    click(&mut app, None, 1);
    assert_eq!(shown(&app).1.picked, None);
    click(&mut app, Some(1), 2);
    assert_eq!(shown(&app).1.scope, Some(core.scope()));
}

/// Through the whole page, as in the window: what the first click does is
/// drawn before the second.
#[test]
fn a_double_click_goes_into_a_part_whatever_the_first_click_shows() {
    use iced::advanced::renderer::Headless as _;
    use iced::mouse::{Button, Cursor, Event as Mouse, Interaction};
    use iced_test::runtime::user_interface::{Cache, State, UserInterface};
    let dir = tempfile::tempdir().unwrap();
    shop(dir.path());
    let mut app = open(dir.path());
    let size = Size::new(900.0, 600.0);
    let new = iced::Renderer::new(crate::theme::UI, 14.into(), Some("tiny-skia"));
    let mut renderer = iced_test::futures::futures::executor::block_on(new).unwrap();
    let mut cache = Cache::default();
    // Does this at a place of the page, and what comes of it.
    let mut act = |app: &mut App, at: Point, events: &[Mouse]| -> Interaction {
        let mut messages = Vec::new();
        let interaction = {
            let (id, map) = shown(app);
            let mut ui = UserInterface::build(app.view_map(id, map), size, std::mem::take(&mut cache), &mut renderer);
            let events: Vec<_> = events.iter().map(|e| iced::Event::Mouse(*e)).collect();
            let mut clipboard = iced::advanced::clipboard::Null;
            let (state, _) = ui.update(&events, Cursor::Available(at), &mut renderer, &mut clipboard, &mut messages);
            cache = ui.into_cache();
            match state {
                State::Updated { mouse_interaction, .. } => mouse_interaction,
                State::Outdated => Interaction::None,
            }
        };
        for message in messages {
            let _ = app.update(message);
        }
        interaction
    };
    // A part is where the pointer says so, below the head and left of the
    // panel.
    let spots =
        (0..50).flat_map(|row| (0..58).map(move |col| Point::new(20.0 + 10.0 * col as f32, 60.0 + 10.0 * row as f32)));
    let mut spots =
        spots.filter(|at| act(&mut app, *at, &[Mouse::CursorMoved { position: *at }]) == Interaction::Pointer);
    let spot = spots.next().expect("a part on the map");
    drop(spots);
    let press = [Mouse::ButtonPressed(Button::Left), Mouse::ButtonReleased(Button::Left)];
    act(&mut app, spot, &press);
    let picked = shown(&app).1.picked.clone().expect("the first click picks it");
    act(&mut app, spot, &press);
    assert_eq!(shown(&app).1.scope, Some(picked.scope()), "the second goes in");
}

/// Pictures of a real project's map, with its real servers: run by hand,
/// with `TR_SHOT_DIR` naming where they go and `TR_MAP_ROOT` the project.
#[test]
fn pictures_of_a_real_project() {
    let (Ok(out), Ok(root)) = (std::env::var("TR_SHOT_DIR"), std::env::var("TR_MAP_ROOT")) else { return };
    let (out, root) = (PathBuf::from(out), PathBuf::from(root));
    let data = tempfile::tempdir().unwrap();
    let mut app = app_with_a_project(data.path(), &root);
    app.lsp.hub = Hub::new();
    send(&mut app, MapMsg::Open);
    let start = Instant::now();
    settle(&mut app, Duration::from_secs(600));
    println!("complete after {:?}: {:?}", start.elapsed(), shown(&app).1.progress);
    let (id, _) = shown(&app);
    let shot = |app: &App, name: &str| {
        let fonts = crate::theme::FONTS.iter().map(|f| (*f).into()).collect();
        let settings = iced::Settings { fonts, ..iced::Settings::default() };
        let start = Instant::now();
        let mut ui = iced_test::Simulator::with_size(settings, WINDOW, app.view());
        let picture = ui.snapshot(&app.theme()).unwrap();
        assert!(picture.matches_image(out.join(name)).unwrap());
        println!("{name}: {} parts in {:?}", shown(app).1.scene.blocks.len(), start.elapsed());
    };
    shot(&app, "whole");
    let scopes = std::env::var("TR_MAP_SCOPES").unwrap_or_default();
    for (at, scope) in scopes.split(';').filter(|s| !s.is_empty()).enumerate() {
        let (scope, pick) = scope.split_once('@').map_or((scope, None), |(scope, pick)| (scope, Some(pick)));
        let scope = match scope.split_once('#') {
            Some((file, name)) => Scope::Item(Place { file: file.into(), name: name.into(), nth: 0 }),
            None if scope.rsplit('/').next().is_some_and(|name| name.contains('.')) => Scope::File(scope.into()),
            None => Scope::Folder(scope.into()),
        };
        send(&mut app, MapMsg::Go(id, scope));
        let part = shown(&app).1.scene.blocks.iter().find(|b| Some(b.label.as_str()) == pick).map(|b| b.part.clone());
        send(&mut app, MapMsg::Did(id, Did::Picked(part)));
        shot(&app, &format!("scope{at}"));
    }
    // With `TR_MAP_COMMIT`, what that commit changed.
    if let Ok(commit) = std::env::var("TR_MAP_COMMIT") {
        let log = shown(&app).1.repo.as_ref().unwrap().log(false, 300).unwrap();
        let commit = log.into_iter().find(|c| c.id.starts_with(&commit)).expect("a commit of the log");
        send(&mut app, MapMsg::Go(id, Scope::Folder("".into())));
        let start = Instant::now();
        send(&mut app, MapMsg::Compare(id, Some(Against::Only(commit))));
        settle(&mut app, Duration::from_secs(60));
        println!("commit read in {:?}", start.elapsed());
        shot(&app, "commit");
        for (at, scope) in std::env::var("TR_MAP_IN").unwrap_or_default().split(';').enumerate() {
            send(&mut app, MapMsg::Go(id, Scope::Folder(scope.into())));
            shot(&app, &format!("commit-in{at}"));
        }
        let commits = shown(&app).1.repo.as_ref().unwrap().log(false, 100);
        let _ = app.update(Message::Map(MapMsg::Commits(id, true)));
        send(&mut app, MapMsg::CommitsRead(id, commits));
        shot(&app, "commits");
    }
    app.lsp.hub.shutdown();
}
