use std::time::{Duration, Instant};

use iced::widget::text_editor::{Action, Edit};
use termroost_core::lsp::client::{Hub, Status};

use super::*;
use crate::editor::tests::{app_with_a_project, open};
use crate::editor::{FILE_EDITOR, language};

fn send(app: &mut App, msg: EditorMsg) {
    let _ = app.update(Message::Editor(msg));
}

fn type_text(app: &mut App, text: &str) {
    // The editor receives real widget keyboard events. Click the blank last
    // line first to give it the keyboard in the headless window.
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1100., 640.), app.view());
    ui.click(iced::widget::Id::new(FILE_EDITOR)).unwrap();
    ui.typewrite(text);
    let messages: Vec<_> = ui.into_messages().collect();
    for message in messages {
        let _ = app.update(message);
    }
}

fn fire_timer(app: &mut App) {
    let (id, version) = app.completion_timer().expect("typing queued suggestions");
    send(app, EditorMsg::CompleteAfterTyping(id, version));
}

fn choices(app: &App, id: DocId) -> &[Completion] {
    match app.completion_for(id).map(|l| &l.state) {
        Some(State::Ready { items, .. }) => items,
        _ => &[],
    }
}

#[test]
fn typing_picking_and_undoing_without_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("colors.vb");
    std::fs::write(&path, "Color.Blue\nColor.Black\n").unwrap();
    let mut app = app_with_a_project(dir.path(), dir.path());
    let id = open(&mut app, &path);
    type_text(&mut app, "Color.");
    fire_timer(&mut app);
    assert_eq!(choices(&app, id).iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["Black", "Blue"]);
    // Click the actual suggestion in the overlay.
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1100., 640.), app.view());
    ui.click("Blue").unwrap();
    let messages: Vec<_> = ui.into_messages().collect();
    for message in messages {
        let _ = app.update(message);
    }
    let doc = app.text_mut(id).unwrap();
    assert_eq!(language::text_of(doc), "Color.Blue\nColor.Black\nColor.Blue");
    assert_eq!(doc.content.cursor().position, Position { line: 2, column: 10 });
    send(&mut app, EditorMsg::Undo(id));
    assert_eq!(language::text_of(app.text_mut(id).unwrap()), "Color.Blue\nColor.Black\nColor.");
    assert!(app.editor_popup.is_none());

    send(&mut app, EditorMsg::Action(id, Action::Edit(Edit::Insert('B'))));
    let (id, version) = app.completion_timer().unwrap();
    let _ = app.update(Message::Escape);
    send(&mut app, EditorMsg::CompleteAfterTyping(id, version));
    assert!(app.editor_popup.is_none(), "Escape also dismisses a pending request");
    send(&mut app, EditorMsg::Run(id, crate::keymap::Action::Complete));
    send(&mut app, EditorMsg::StepCompletion(id, 1));
    send(&mut app, EditorMsg::AcceptCompletion(id, None));
    assert_eq!(language::text_of(app.text_mut(id).unwrap()), "Color.Blue\nColor.Black\nColor.Blue");
}

#[test]
fn the_popup_pages_through_long_lists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("items.txt");
    let names: String = (0..18).map(|i| format!("item{i:02} ")).collect();
    std::fs::write(&path, format!("{names}\n")).unwrap();
    let mut app = app_with_a_project(dir.path(), dir.path());
    let id = open(&mut app, &path);
    type_text(&mut app, "ite");
    fire_timer(&mut app);
    for label in ["Next", "Next", "Previous", "item09"] {
        let mut ui =
            iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1100., 640.), app.view());
        ui.click(label).unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        for message in messages {
            let _ = app.update(message);
        }
    }
    assert_eq!(language::text_of(app.text_mut(id).unwrap()), format!("{names}\nitem09"));
}

#[test]
fn a_completion_with_an_import_is_one_edit_and_leaves_the_caret_after_the_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "// 😀\n😀foOld;").unwrap();
    let mut app = app_with_a_project(dir.path(), dir.path());
    let id = open(&mut app, &path);
    let at = Position { line: 1, column: 6 };
    app.text_mut(id).unwrap().content.set_cursor(at);
    app.queue_completion(id, Some('o'), false);
    let pos = |line, character| Pos { line, character };
    let item = Completion {
        label: "foo()".into(),
        filter_text: "foo".into(),
        sort_text: "0".into(),
        new_text: "foo()".into(),
        snippet: false,
        range: Some(Range { start: pos(1, 2), end: pos(1, 7) }),
        additional_edits: vec![TextEdit {
            range: Range { start: pos(0, 0), end: pos(0, 0) },
            new_text: "import foo\n".into(),
        }],
    };
    app.show_completions(id, vec![item], Encoding::Utf16);
    send(&mut app, EditorMsg::AcceptCompletion(id, None));
    let doc = app.text_mut(id).unwrap();
    assert_eq!(language::text_of(doc), "import foo\n// 😀\n😀foo();");
    assert_eq!(doc.content.cursor().position, Position { line: 2, column: 9 });
    send(&mut app, EditorMsg::Undo(id));
    assert_eq!(language::text_of(app.text_mut(id).unwrap()), "// 😀\n😀foOld;");
    assert_eq!(app.text_mut(id).unwrap().content.cursor().position, at);
    // Some servers return a multiline call with an argument to fill in.
    app.queue_completion(id, Some('o'), false);
    let item = Completion {
        label: "foo".into(),
        filter_text: "foo".into(),
        sort_text: "0".into(),
        new_text: "foo(\n  ${1:π}\n)$0".into(),
        snippet: true,
        range: Some(Range { start: pos(1, 2), end: pos(1, 7) }),
        additional_edits: vec![TextEdit { range: Range::default(), new_text: "import foo\n".into() }],
    };
    app.show_completions(id, vec![item], Encoding::Utf16);
    send(&mut app, EditorMsg::AcceptCompletion(id, None));
    let doc = app.text_mut(id).unwrap();
    assert_eq!(doc.content.selection().as_deref(), Some("π"));
    assert_eq!(language::text_of(doc), "import foo\n// 😀\n😀foo(\n  π\n);");
}

/// Run against installed tools with `cargo test -p termroost-iced live_completion -- --ignored`.
/// Each fixture must send a request through its installed server.
fn live_completion(file: &str, setup: &[(&str, &str)], before: &str, typed: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for &(name, contents) in setup {
        std::fs::write(root.join(name), contents).unwrap();
    }
    std::fs::write(&path, before).unwrap();
    let mut app = app_with_a_project(dir.path(), &root);
    app.lsp.hub = Hub::new();
    let id = open(&mut app, &path);
    let incoming = app.lsp.hub.incoming();
    let cold_start = file.ends_with(".rs");
    if cold_start {
        // Type the entire import once, even before rust-analyzer has initialized.
        type_text(&mut app, typed);
        fire_timer(&mut app);
        assert!(matches!(app.completion_for(id).unwrap().state, State::Initializing));
    }
    let until = Instant::now() + Duration::from_secs(90);
    let mut last_try = None;
    loop {
        while let Ok(message) = incoming.try_recv() {
            send(&mut app, EditorMsg::Server(vec![message]));
        }
        let status = app.lsp.hub.status(&path);
        assert!(matches!(status, Status::Ready(_) | Status::Starting(_) | Status::Busy(..)), "{file}: {status:?}");
        if let Some(index) = choices(&app, id).iter().position(|item| {
            item.new_text == expected
                || item.label == expected
                || item.filter_text == expected
                || item.label.strip_suffix("()") == Some(expected)
        }) {
            let list = choices(&app, id);
            let new_text = if list[index].snippet {
                editor_core::snippets::parse_snippet(&list[index].new_text).text
            } else {
                list[index].new_text.clone()
            };
            if file.ends_with(".rs") {
                for name in ["Span", "Event", "info"] {
                    assert!(list.iter().any(|i| i.new_text == name), "missing tracing::{name}");
                }
                for _ in 0..index {
                    send(&mut app, EditorMsg::StepCompletion(id, 1));
                }
                let mut ui = iced_test::Simulator::with_size(
                    iced::Settings::default(),
                    iced::Size::new(1100., 640.),
                    app.view(),
                );
                ui.click(expected).expect("rust-analyzer's suggestion is visible in the editor");
                let messages: Vec<_> = ui.into_messages().collect();
                for message in messages {
                    let _ = app.update(message);
                }
            } else {
                send(&mut app, EditorMsg::AcceptCompletion(id, Some(index)));
            }
            let completed = language::text_of(app.text_mut(id).unwrap());
            assert_ne!(completed, format!("{before}{typed}"));
            assert!(completed.contains(&new_text), "{completed:?} should include {new_text:?}");
            if file.ends_with(".rs") {
                assert_eq!(completed, "use tracing::Level");
            }
            send(&mut app, EditorMsg::Undo(id));
            assert_eq!(language::text_of(app.text_mut(id).unwrap()), format!("{before}{typed}"), "{file}");
            if file.ends_with(".rs") {
                send(&mut app, EditorMsg::Run(id, crate::keymap::Action::Complete));
                let State::Waiting(old) = app.completion_for(id).unwrap().state else { panic!("expected request") };
                let _ = app.update(Message::Escape);
                send(&mut app, EditorMsg::Action(id, Action::Edit(Edit::Insert('i'))));
                fire_timer(&mut app);
                app.completion_answered(old, Ok(Answer::Completion(Vec::new(), Encoding::Utf8)));
                assert!(
                    matches!(app.completion_for(id).unwrap().state, State::Waiting(new) if old != new),
                    "an answer from before dismissal cannot replace the next request"
                );
            }
            return;
        }
        assert!(
            Instant::now() < until,
            "{file}: expected {expected}, {status:?}, got {:?}",
            choices(&app, id).iter().take(20).map(|i| &i.label).collect::<Vec<_>>()
        );
        if cold_start {
            if app.completion_timer().is_some() {
                fire_timer(&mut app);
            }
        } else if matches!(status, Status::Ready(_) | Status::Busy(..))
            && last_try.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(2))
        {
            if last_try.is_none() {
                type_text(&mut app, typed);
            } else {
                // Servers can accept requests before they have indexed the project.
                send(&mut app, EditorMsg::Action(id, Action::Edit(Edit::Backspace)));
                send(&mut app, EditorMsg::Action(id, Action::Edit(Edit::Insert(typed.chars().last().unwrap()))));
            }
            fire_timer(&mut app);
            assert!(
                matches!(
                    app.completion_for(id).map(|s| &s.state),
                    Some(State::Waiting(_) | State::WaitingForClasses(_))
                ),
                "{file}: expected a language-server request"
            );
            last_try = Some(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

macro_rules! live {
    ($name:ident, $file:literal, $setup:expr, $before:literal, $typed:literal, $expected:literal) => {
        #[test]
        #[ignore = "requires the installed language server"]
        fn $name() {
            live_completion($file, $setup, $before, $typed, $expected);
        }
    };
}

live!(
    live_completion_rust,
    "src/lib.rs",
    &[("Cargo.toml", "[package]\nname='demo'\nversion='0.1.0'\nedition='2021'\n[dependencies]\ntracing='0.1'\n")],
    "",
    "use tracing::",
    "Level"
);
live!(
    live_completion_csharp,
    "Program.cs",
    &[(
        "Demo.csproj",
        "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net10.0</TargetFramework></PropertyGroup></Project>"
    )],
    "",
    "System.Console.",
    "WriteLine"
);
live!(live_completion_typescript, "index.ts", &[], "const x = 'hello';\n", "x.", "toUpperCase");
live!(live_completion_javascript, "index.js", &[], "const x = 'hello';\n", "x.", "toUpperCase");
live!(
    live_completion_tsx,
    "index.tsx",
    &[],
    "const view = <div/>; const person = { name: 'Pat' };\n",
    "person.",
    "name"
);
live!(
    live_completion_jsx,
    "index.jsx",
    &[],
    "const view = <div/>; const person = { name: 'Pat' };\n",
    "person.",
    "name"
);
live!(live_completion_html, "index.html", &[], "", "<", "div");
const TAILWIND: &[(&str, &str)] = &[("tailwind.config.js", "module.exports = { content: ['./*.html', './*.vue'] };")];
live!(live_completion_tailwind_html, "index.html", TAILWIND, "", "<div class=\"bg-re", "bg-red-500");
live!(live_completion_tailwind_vue, "App.vue", TAILWIND, "", "<template><div class=\"bg-re", "bg-red-500");
live!(live_completion_html_with_tailwind, "index.html", TAILWIND, "", "<di", "div");
live!(live_completion_css, "style.css", &[], "body {\n", "col", "color");
live!(live_completion_scss, "style.scss", &[], "body {\n", "col", "color");
live!(live_completion_less, "style.less", &[], "body {\n", "col", "color");
live!(live_completion_json, "data.json", &[], "[{\"enabled\":true},{\n", "\"ena", "enabled");
live!(live_completion_jsonc, "data.jsonc", &[], "// preferences\n[{\"enabled\":true},{\n", "\"ena", "enabled");
live!(live_completion_dart, "main.dart", &[], "void main() {\n", "'hi'.", "toUpperCase");
live!(live_completion_python, "demo.py", &[], "", "'hi'.", "upper");
live!(
    live_completion_go,
    "main.go",
    &[("go.mod", "module example.org/demo\ngo 1.25\n")],
    "package main\nimport \"fmt\"\nfunc main() {\n",
    "fmt.",
    "Println"
);
live!(
    live_completion_ocaml,
    "demo.ml",
    &[("dune-project", "(lang dune 3.0)"), ("dune", "(library (name demo))")],
    "",
    "let x = List.",
    "map"
);
live!(
    live_completion_haskell,
    "Demo.hs",
    &[],
    "module Demo where\nimport qualified Data.List as L\n",
    "x = L.",
    "group"
);
