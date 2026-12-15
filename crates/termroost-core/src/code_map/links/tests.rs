use std::time::{Duration, Instant};

use super::*;
use crate::code_map::graph::Graph;
use crate::code_map::scan::read_file;
use crate::code_map::scene::{Options, Scope, Sight};
use crate::lsp::client::Event;

/// The outline of Rust code.
fn outline(source: &str) -> Outline {
    crate::code_map::outline::read(Language::Rust, source)
}

#[test]
fn an_item_is_the_same_one_wherever_in_its_file_it_moves() {
    let old = outline("fn a() {}\nfn b() {}\nstruct S;\nimpl S { fn new() {} }\nimpl T for S { fn new() {} }\n");
    let new = outline("fn c() {}\nfn b() { c() }\nstruct S;\nimpl S { fn new() {} }\nimpl T for S { fn new() {} }\n");
    let moved = moved(&old, &new);
    assert_eq!(moved.to, [None, Some(1), Some(2), Some(3), Some(4)], "`a` is gone");
    let mut names = moved.names;
    names.sort();
    assert_eq!(names, ["a", "c"], "only what refers to these is asked again");
}

/// A file was written to after the project was read, and the server knows
/// of that before the map does.
#[test]
fn an_answer_about_a_file_that_just_changed_is_asked_for_again() {
    use crate::lsp::client::{Pos, Range};
    let read = |path: &str, text: &str| Read {
        path: Path::new("/work").join(path),
        language: Language::Rust,
        outline: Arc::new(outline(text)),
        text: text.into(),
    };
    let mut hub = Hub::idle();
    let mut links = Links::new(Path::new("/work"));
    links.update(vec![read("a.rs", "fn a() { b() }\n"), read("b.rs", "fn b() {}\n")], &[], &mut hub);
    let id = RequestId::of(1);
    let version = links.files["a.rs"].version;
    links.asked.insert(id, ("a.rs".into(), version, 0));
    let at = |line: u32| {
        let pos = |character| Pos { line, character };
        let range = Range { start: pos(3), end: pos(4) };
        Ok(Answer::Definition(vec![Location { path: "/work/b.rs".into(), range, encoding: Encoding::Utf8 }]))
    };
    // `b` is ten lines further down than the map has it.
    links.answered(id, &at(10));
    assert_eq!(links.files["a.rs"].links[0].refers, Refers::Elsewhere);
    links.queue.clear();
    links.update(vec![read("b.rs", &format!("{}fn b() {{}}\n", "\n".repeat(10)))], &[], &mut hub);
    assert_eq!(links.files["a.rs"].links[0].refers, Refers::Unasked);
    assert!(links.queue.contains(&"a.rs".into()));
    links.asked.insert(id, ("a.rs".into(), version, 0));
    links.answered(id, &at(10));
    assert_eq!(links.files["a.rs"].links[0].refers, Refers::To(ItemId { file: "b.rs".into(), index: 0 }));
}

/// A project of files that are not on disk.
fn project(files: &[(&str, &str)]) -> (Links, Hub, Vec<Read>) {
    let read = |(path, text): &(&str, &str)| Read {
        path: Path::new("/work").join(path),
        language: Language::of(Path::new(path)).unwrap(),
        outline: Arc::new(crate::code_map::outline::read(Language::of(Path::new(path)).unwrap(), text)),
        text: (*text).into(),
    };
    (Links::new(Path::new("/work")), Hub::idle(), files.iter().map(read).collect())
}

#[test]
fn an_answer_goes_to_its_name_though_others_came_meanwhile() {
    use crate::lsp::client::{Pos, Range};
    let (mut links, mut hub, files) =
        project(&[("a.rs", "fn a() { foo(); bar(); baz() }\n"), ("b.rs", "fn bar() {}\nfn baz() {}\n")]);
    links.update(files, &[], &mut hub);
    // `baz` is being asked about, the third thing named.
    let version = links.files["a.rs"].version;
    links.queue.clear();
    links.asking.push(Asking { file: "a.rs".into(), version, next: 2, waiting: 1 });
    links.asked.insert(RequestId::of(1), ("a.rs".into(), version, 2));
    // Something comes to be called `foo`, which `a.rs` names before it.
    let (_, _, more) = project(&[("c.rs", "fn foo() {}\n")]);
    links.update(more, &[], &mut hub);
    assert!(!links.queue.contains(&"a.rs".into()), "it is being asked about, once");
    assert_eq!(links.asking[0].next, 0, "`foo` is asked about too");
    let pos = |character| Pos { line: 1, character };
    let range = Range { start: pos(3), end: pos(6) };
    let place = Location { path: "/work/b.rs".into(), range, encoding: Encoding::Utf8 };
    links.answered(RequestId::of(1), &Ok(Answer::Definition(vec![place])));
    let refers: Vec<_> = links.files["a.rs"].links.iter().map(|l| l.refers.clone()).collect();
    let baz = ItemId { file: "b.rs".into(), index: 1 };
    assert_eq!(refers, [Refers::Unasked, Refers::Unasked, Refers::To(baz)]);
}

#[test]
fn a_missing_server_is_looked_for_once() {
    // Two thousand files: looking for the server each time took seconds.
    let texts: Vec<(String, String)> =
        (0..2000).map(|n| (format!("p/m{n}.py"), format!("def f{n}(): f{}()\n", (n + 1) % 2000))).collect();
    let files: Vec<(&str, &str)> = texts.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let (mut links, mut hub, files) = project(&files);
    links.update(files, &[], &mut hub);
    let mut times = 0;
    while links.ask(&mut hub) {
        times += 1;
        assert!(times < 200, "it gets on");
    }
    assert!(links.is_done() && links.take_news() && !links.take_news());
    assert_eq!(links.without.len(), 1, "found missing once, for all");
    assert_eq!(links.missing().collect::<Vec<_>>(), [Package::Python]);
    assert_eq!(links.progress().unknown, 2000);
    assert!(links.installed_changed() && !links.is_done(), "asked again once it is there");
}

#[test]
fn a_file_that_goes_while_it_is_asked_about_is_left() {
    let (mut links, mut hub, files) = project(&[("a.rs", "fn a() { b() }\n"), ("b.rs", "fn b() {}\n")]);
    links.update(files, &[], &mut hub);
    let path = Path::new("/work/a.rs");
    assert!(hub.look_into(path, "fn a() { b() }\n"));
    let version = links.files["a.rs"].version;
    links.asking.push(Asking { file: "a.rs".into(), version, next: 0, waiting: 0 });
    links.update(Vec::new(), &[path.to_path_buf()], &mut hub);
    assert!(links.asking.is_empty());
    assert!(!hub.still_as_looked_into(path), "its server was told");
}

#[test]
fn a_file_with_changes_not_saved_waits_for_the_editor() {
    let (mut links, mut hub, files) = project(&[("a.rs", "fn a() { b() }\n"), ("b.rs", "fn b() {}\n")]);
    links.update(files, &[], &mut hub);
    let path = Path::new("/work/a.rs");
    hub.open(path, "// Typed just now\nfn a() { b() }\n".into());
    while links.ask(&mut hub) {}
    assert!(links.is_done() && !links.can_ask_again(&hub));
    assert_eq!(links.files["a.rs"].links[0].refers, Refers::Unserved);
    hub.close(path);
    assert!(links.can_ask_again(&hub));
    links.without.clear();
    links.ask(&mut hub);
    assert!(links.unsaved.is_empty() && links.unread().len() == 1, "read again, to be asked about");
}

/// Asks until all is answered.
fn settle(links: &mut Links, hub: &mut Hub) {
    let incoming = hub.incoming();
    let start = Instant::now();
    while !links.is_done() {
        assert!(start.elapsed() < Duration::from_secs(180), "the servers took too long: {:?}", links.progress());
        for (name, path) in links.unread() {
            links.text(&name, read_file(&path).unwrap().text);
        }
        links.ask(hub);
        while let Ok(message) = incoming.try_recv() {
            for event in hub.handle(message) {
                if let Event::Answered { id, answer } = event {
                    links.answered(id, &answer);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The files of a real project with what its real servers say of them.
pub(in crate::code_map) fn ask_all(root: &Path) -> Files {
    let (tx, batches) = async_channel::unbounded();
    let _scanner = crate::code_map::scan::Scanner::start(root, tx);
    let (mut hub, mut links) = (Hub::new(), Links::new(root));
    links.update(batches.recv_blocking().unwrap().read, &[], &mut hub);
    let (incoming, start) = (hub.incoming(), Instant::now());
    while !links.is_done() && start.elapsed() < Duration::from_secs(1500) {
        links.ask(&mut hub);
        while let Ok(message) = incoming.try_recv() {
            for event in hub.handle(message) {
                if let Event::Answered { id, answer } = event {
                    links.answered(id, &answer);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    println!("{}: {:?} in {:?}", root.display(), links.progress(), start.elapsed());
    hub.shutdown();
    links.files().clone()
}

/// What uses what, as `from > to`.
fn uses(links: &Links) -> Vec<String> {
    let graph = Graph::of(links.files(), &[], &Graph::default());
    let name = |p: &crate::code_map::graph::Place| if p.is_top() { p.file.to_string() } else { p.name.to_string() };
    let confirmed = graph.uses.iter().filter(|(_, uses)| uses.guessed == 0);
    let mut all: Vec<String> = confirmed.map(|((from, to), _)| format!("{} > {}", name(from), name(to))).collect();
    all.sort();
    all
}

/// With the rust-analyzer this computer has, if it has one: a project is
/// read, and then changed as an agent would, with no editor open.
#[test]
fn the_links_follow_what_is_written() {
    if !crate::lsp::servers().contains_key("rust-analyzer") {
        return eprintln!("rust-analyzer not installed; skipping");
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |file: &str, text: &str| {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    };
    write("Cargo.toml", "[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n");
    let main = write("src/main.rs", "mod store;\n\nfn main() {\n    store::Disk.load();\n}\n");
    let store = write(
        "src/store.rs",
        "pub struct Disk;\npub struct Net;\n\nimpl Disk {\n    pub fn load(&self) {}\n}\n\nimpl Net {\n    pub fn load(&self) {}\n}\n",
    );
    let mut hub = Hub::new();
    let mut links = Links::new(root);
    let read = |paths: &[&PathBuf]| paths.iter().map(|p| read_file(p).unwrap()).collect::<Vec<_>>();
    links.update(read(&[&main, &store]), &[], &mut hub);
    settle(&mut links, &mut hub);
    assert_eq!(uses(&links), ["main > Disk", "main > Disk::load"], "not the other `load`");

    // Another file gets a function that a third, new one calls; lines move;
    // and `main` now loads from the other.
    write(
        "src/store.rs",
        "//! Where things are kept.\n\npub struct Disk;\npub struct Net;\n\nimpl Disk {\n    pub fn load(&self) {}\n}\n\nimpl Net {\n    pub fn load(&self) {\n        fetch()\n    }\n}\n\npub fn fetch() {}\n",
    );
    write("src/main.rs", "mod store;\nmod tool;\n\nfn main() {\n    store::Net.load();\n    tool::run();\n}\n");
    let tool = write("src/tool.rs", "pub fn run() {\n    crate::store::fetch();\n}\n");
    use crate::lsp::client::FileChange::{Created, Deleted, Written};
    hub.changed_on_disk(&[(store.clone(), Written), (main.clone(), Written), (tool.clone(), Created)]);
    links.update(read(&[&main, &store, &tool]), &[], &mut hub);
    settle(&mut links, &mut hub);
    assert_eq!(uses(&links), ["Net::load > fetch", "main > Net", "main > Net::load", "main > run", "run > fetch"]);

    // What is gone is used by nothing, also in files that didn't change.
    std::fs::remove_file(&tool).unwrap();
    hub.changed_on_disk(&[(tool.clone(), Deleted)]);
    links.update(Vec::new(), &[tool], &mut hub);
    settle(&mut links, &mut hub);
    assert_eq!(uses(&links), ["Net::load > fetch", "main > Net", "main > Net::load"]);
    hub.shutdown();
}

/// Reads a real project and asks its real servers: run by hand, with
/// `TR_MAP_ROOT` naming the folder.
#[test]
fn a_real_project() {
    let Ok(root) = std::env::var("TR_MAP_ROOT") else { return };
    let limit = Duration::from_secs(std::env::var("TR_MAP_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(600));
    let root = PathBuf::from(root);
    let start = Instant::now();
    let files: Vec<Read> = ignore::WalkBuilder::new(&root)
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| read_file(e.path()))
        .collect();
    println!("read {} files in {:?}", files.len(), start.elapsed());
    let mut hub = Hub::new();
    let mut links = Links::new(&root);
    let start = Instant::now();
    links.update(files, &[], &mut hub);
    let items: usize = links.files().values().map(|f| f.outline.items.len()).sum();
    let mentions: usize = links.files().values().map(|f| f.outline.mentions.len()).sum();
    println!("{items} items, {mentions} names, {:?} in {:?}", links.progress(), start.elapsed());
    let incoming = hub.incoming();
    let start = Instant::now();
    let (mut first, mut said) = (None, Instant::now());
    while !links.is_done() && start.elapsed() < limit {
        links.ask(&mut hub);
        while let Ok(message) = incoming.try_recv() {
            for event in hub.handle(message) {
                match event {
                    Event::Answered { id, answer } => {
                        first.get_or_insert_with(Instant::now);
                        links.answered(id, &answer);
                    }
                    Event::Said { server, message, .. } => println!("{server}: {message}"),
                    Event::Stopped { server, .. } => println!("{server} stopped"),
                    _ => {}
                }
            }
            links.ask(&mut hub);
        }
        if said.elapsed() > Duration::from_secs(10) {
            println!("{:?} {:?}", start.elapsed(), links.progress());
            said = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    println!("first answer after {:?}", first.map(|f| f - start));
    println!("done: {} after {:?}; {:?}", links.is_done(), start.elapsed(), links.progress());
    let mut kinds = [0; 4];
    let mut unknown: HashMap<(&str, String), usize> = HashMap::new();
    for (name, file) in links.files() {
        for link in &file.links {
            let mention = &file.outline.mentions[link.mention];
            match &link.refers {
                Refers::Unasked => kinds[0] += 1,
                Refers::To(_) | Refers::Likely(_) => kinds[1] += 1,
                Refers::Elsewhere => kinds[2] += 1,
                Refers::Unknown | Refers::Unserved => {
                    kinds[3] += 1;
                    *unknown.entry((name, mention.name.clone())).or_default() += 1;
                }
            }
        }
    }
    println!("unasked, to an item, elsewhere, unknown: {kinds:?}");
    let start = Instant::now();
    let files = links.files().clone();
    println!("copied in {:?}", start.elapsed());
    let start = Instant::now();
    let graph = Graph::of(&files, &[], &Graph::default());
    println!("{} places, {} uses in {:?}", graph.places.len(), graph.uses.len(), start.elapsed());
    let sight = Sight { now: &graph, before: Some(&graph), options: Options::default() };
    for scope in [sight.start(), Scope::Folder("crates/termroost-core/src".into())] {
        let start = Instant::now();
        let scene = sight.scene(&scope);
        println!("{scope:?}: {} blocks, {} arrows in {:?}", scene.blocks.len(), scene.arrows.len(), start.elapsed());
    }
    let mut unknown: Vec<_> = unknown.into_iter().collect();
    unknown.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    println!("most unknown: {:?}", &unknown[..unknown.len().min(25)]);
    if let Ok(out) = std::env::var("TR_MAP_OUT") {
        let mut lines = Vec::new();
        for (name, file) in links.files() {
            for link in &file.links {
                let m = &file.outline.mentions[link.mention];
                let within = m.within.map_or(String::new(), |i| file.outline.items[i].full_name(file.language));
                let to = match &link.refers {
                    Refers::To(id) => {
                        let target = &links.files[&id.file];
                        format!("{} {}", id.file, target.outline.items[id.index].full_name(target.language))
                    }
                    other => format!("{other:?}"),
                };
                lines.push(format!("{name}:{}:{}\t{within}\t{}\t{to}", m.at.0 + 1, m.at.1 + 1, m.name));
            }
        }
        std::fs::write(out, lines.join("\n")).unwrap();
    }
    hub.shutdown();
}
