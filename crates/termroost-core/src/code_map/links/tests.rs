use super::*;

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
