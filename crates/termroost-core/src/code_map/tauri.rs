//! What joins the two sides of a Tauri app. Its windows, in JavaScript or
//! TypeScript, call the commands of its Rust side by name
//! (`invoke("load")`), and either side hears by name what the other sends
//! (`emit("saved", …)`, `listen("saved", …)`). To a language server those
//! names are text like any other, so they are read here.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use tree_sitter::Node;

use super::Language;
use super::language::{attributes, text};
use super::links::Files;

/// What code does by a name that both sides know.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Does {
    /// It is the command called so.
    Answers,
    /// It calls that command.
    Calls,
    /// It sends the event called so.
    Sends,
    /// It is told of that event.
    Hears,
}

/// A name both sides know, where a file has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wire {
    pub does: Does,
    pub name: String,
    /// The item it is in, or that it names, by its place in
    /// [`Outline::items`](super::outline::Outline::items); `None` at the top
    /// of the file.
    pub within: Option<usize>,
    /// It is Tauri that is given the name, rather than something which is
    /// only called like what Tauri has.
    pub sure: bool,
}

/// Finds the names in one file, as its syntax tree is walked.
#[derive(Default)]
pub(super) struct Reader {
    /// What a script has from Tauri, by what it calls that.
    from_tauri: HashMap<String, String>,
    /// A Rust file names something of Tauri's.
    has_tauri: bool,
}

impl Reader {
    /// For the file with this syntax tree. What it has from Tauri is looked
    /// for first: it may be said below where it is used.
    pub fn of(language: Language, root: Node<'_>, source: &str) -> Reader {
        let mut reader = Reader::default();
        match language {
            Language::Rust if source.contains("tauri") => each(root, |node| {
                let is_path = || node.next_sibling().is_some_and(|next| next.kind() == "::");
                reader.has_tauri |= node.kind() == "identifier" && text(node, source) == "tauri" && is_path();
            }),
            Language::JavaScript | Language::TypeScript | Language::Tsx
                if source.contains("@tauri-apps/") || source.contains("__TAURI") =>
            {
                let mut given = Vec::new();
                each(root, |node| match node.kind() {
                    "import_statement" => {
                        let from = node.child_by_field_name("source").map_or("", |from| text(from, source));
                        if is_tauris_package(from.trim_matches(['"', '\''])) {
                            reader.take(node, source);
                        }
                    }
                    "variable_declarator" => given.push(node),
                    _ => {}
                });
                given.into_iter().for_each(|node| reader.take_given(node, source));
            }
            _ => {}
        }
        reader
    }

    /// What `node` does, by which name, and whether that is sure.
    pub fn read(&self, language: Language, node: Node<'_>, source: &str) -> Option<(Does, String, bool)> {
        match language {
            Language::Rust => rust(node, source).map(|(does, name, sure)| (does, name, sure && self.has_tauri)),
            Language::JavaScript | Language::TypeScript | Language::Tsx => match node.kind() {
                "call_expression" => self.call(node, source),
                "identifier" | "property_identifier" => self.call_of_type(node, source),
                _ => None,
            },
            _ => None,
        }
    }

    /// Remembers the names that `node`, an import or a pattern, brings in.
    fn take(&mut self, node: Node<'_>, source: &str) {
        let (local, name) = match node.kind() {
            "import_specifier" => (node.child_by_field_name("alias"), node.child_by_field_name("name")),
            "pair_pattern" => match node.child_by_field_name("value").map(without_default) {
                // What is in it is taken apart further: `{ core: { invoke } }`.
                Some(value) if value.kind() != "identifier" => return self.take(value, source),
                value => (value, node.child_by_field_name("key")),
            },
            "object_assignment_pattern" | "assignment_pattern" => return self.take(without_default(node), source),
            "identifier" | "shorthand_property_identifier_pattern" => (None, Some(node)),
            _ => {
                let mut cursor = node.walk();
                return node.named_children(&mut cursor).for_each(|child| self.take(child, source));
            }
        };
        if let Some(name) = name {
            let local = text(local.unwrap_or(name), source);
            self.from_tauri.insert(local.to_owned(), text(name, source).to_owned());
        }
    }

    /// Remembers what a variable is given that is Tauri's:
    /// `const { invoke } = window.__TAURI__.core`, or a window that came from
    /// something of Tauri's.
    fn take_given(&mut self, variable: Node<'_>, source: &str) {
        let (name, value) = (variable.child_by_field_name("name"), variable.child_by_field_name("value"));
        let (Some(name), Some(value)) = (name, value.map(bare)) else { return };
        if !self.is_tauris(value, source) {
            return;
        }
        match value.child_by_field_name("property").filter(|_| name.kind() == "identifier") {
            Some(property) => {
                self.from_tauri.insert(text(name, source).to_owned(), text(property, source).to_owned());
            }
            None => self.take(name, source),
        }
    }

    /// Whether `node` comes from something of Tauri's.
    fn is_tauris(&self, node: Node<'_>, source: &str) -> bool {
        let is_global = |name: Node<'_>| text(name, source).starts_with("__TAURI");
        let mut from = Some(node);
        while let Some(node) = from.map(bare) {
            from = match node.kind() {
                "identifier" => return is_global(node) || self.from_tauri.contains_key(text(node, source)),
                "member_expression" if node.child_by_field_name("property").is_some_and(is_global) => return true,
                "member_expression" => node.child_by_field_name("object"),
                "new_expression" => node.child_by_field_name("constructor"),
                "call_expression" => match node.child_by_field_name("function") {
                    Some(function) if function.kind() == "import" => {
                        let package = node.child_by_field_name("arguments").and_then(|from| given(from, 0, source));
                        return package.is_some_and(|package| is_tauris_package(&package));
                    }
                    function => function,
                },
                _ => return false,
            };
        }
        false
    }

    /// What calling `function` does, as which of its arguments it is given
    /// the name, and whether that is sure.
    fn does(&self, function: Node<'_>, source: &str) -> Option<(Does, usize, bool)> {
        let (called, sure) = match function.kind() {
            "identifier" => {
                let name = text(function, source);
                self.from_tauri.get(name).map_or((name, false), |name| (name, true))
            }
            "member_expression" => {
                let of = function.child_by_field_name("object")?;
                (text(function.child_by_field_name("property")?, source), self.is_tauris(of, source))
            }
            _ => return None,
        };
        // A window may have come here from elsewhere, in a file that has
        // something of Tauri's.
        let is_window = sure || (function.kind() == "member_expression" && !self.from_tauri.is_empty());
        script_does(called, is_window).map(|(does, nth)| (does, nth, sure))
    }

    fn call(&self, node: Node<'_>, source: &str) -> Option<(Does, String, bool)> {
        let (does, nth, sure) = self.does(bare(node.child_by_field_name("function")?), source)?;
        Some((does, given(node.child_by_field_name("arguments")?, nth, source)?, sure))
    }

    /// A call whose type is imported in place, which the grammar takes for
    /// a comparison: `invoke<import("./cart").Cart>("load")`, as
    /// tauri-specta writes some. Only what surely is Tauri's, as it may be a
    /// comparison after all.
    fn call_of_type(&self, name: Node<'_>, source: &str) -> Option<(Does, String, bool)> {
        let rest = source.get(name.end_byte()..)?.strip_prefix('<')?;
        let function = match name.kind() {
            "property_identifier" => name.parent().filter(|of| of.kind() == "member_expression")?,
            _ => name,
        };
        let is_call =
            |of: Node<'_>| of.kind() == "call_expression" && of.child_by_field_name("type_arguments").is_some();
        let around = std::iter::successors(function.parent(), |of| of.parent().filter(|_| is_around(*of)));
        if around.last().is_some_and(is_call) {
            return None;
        }
        let (does, 0, true) = self.does(function, source)? else { return None };
        let given = after_types(rest)?.strip_prefix('(')?.trim_start();
        let quote = given.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
        let name = given[1..].split(quote).next()?;
        (!name.is_empty() && !name.contains("${")).then(|| (does, name.to_owned(), true))
    }
}

/// Every node in `root`, down the file. Not by recursion: a long chain of
/// calls nests deep.
fn each<'t>(root: Node<'t>, mut see: impl FnMut(Node<'t>)) {
    let mut cursor = root.walk();
    loop {
        see(cursor.node());
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

fn is_tauris_package(name: &str) -> bool {
    name.starts_with("@tauri-apps/")
}

/// `node`, a pattern, without what it is where nothing is given:
/// `invoke = none`.
fn without_default(node: Node<'_>) -> Node<'_> {
    let has_default = matches!(node.kind(), "object_assignment_pattern" | "assignment_pattern");
    node.child_by_field_name("left").filter(|_| has_default).unwrap_or(node)
}

/// Whether `node` only stands around what it is about. With types given, the
/// grammar has the `await` within the call: `(await invoke)<Cart>("load")`.
fn is_around(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "await_expression"
            | "unary_expression"
            | "parenthesized_expression"
            | "non_null_expression"
            | "as_expression"
            | "satisfies_expression"
    )
}

/// `node` without what only stands around it.
fn bare(mut node: Node<'_>) -> Node<'_> {
    while let Some(inner) = node.named_child(0).filter(|_| is_around(node)) {
        node = inner;
    }
    node
}

/// What follows the types that `rest` is in, after their `<`.
fn after_types(rest: &str) -> Option<&str> {
    let mut depth = 1;
    let mut before = ' ';
    for (at, c) in rest.char_indices().take(1000) {
        match c {
            '<' => depth += 1,
            // Not that of a function's type: `() => void`.
            '>' if before != '=' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(&rest[at + 1..]);
        }
        before = c;
    }
    None
}

/// What a function called so does by a name it is given, and as which of its
/// arguments. `is_tauris`: it is of Tauri's windows or events.
fn script_does(called: &str, is_tauris: bool) -> Option<(Does, usize)> {
    Some(match called {
        "invoke" => (Does::Calls, 0),
        "listen" | "once" if is_tauris => (Does::Hears, 0),
        "emit" if is_tauris => (Does::Sends, 0),
        "emitTo" if is_tauris => (Does::Sends, 1),
        // One the app has around it, such as `safeInvoke`.
        own if own.to_lowercase().contains("invoke") => (Does::Calls, 0),
        _ => return None,
    })
}

fn rust(node: Node<'_>, source: &str) -> Option<(Does, String, bool)> {
    let function = match node.kind() {
        "function_item" => return Some((Does::Answers, command(node, source)?, true)),
        "arguments" => node.parent()?.child_by_field_name("function")?,
        // In a macro, such as `select!`, code is a mere row of words.
        "token_tree" => node.prev_sibling().filter(|before| before.kind() == "identifier")?,
        _ => return None,
    };
    let function = function.child_by_field_name("function").unwrap_or(function);
    let (name, is_method) = match function.kind() {
        "field_expression" => (function.child_by_field_name("field")?, true),
        "scoped_identifier" => (function.child_by_field_name("name")?, false),
        "identifier" => (function, function.prev_sibling().is_some_and(|before| text(before, source) == ".")),
        _ => return None,
    };
    let (does, nth) = match text(name, source) {
        "emit" | "emit_all" | "emit_str" | "emit_filter" | "emit_str_filter" => (Does::Sends, 0),
        "emit_to" | "emit_str_to" => (Does::Sends, 1),
        "listen" | "listen_any" | "listen_global" | "once" | "once_any" | "once_global" if is_method => {
            (Does::Hears, 0)
        }
        _ => return None,
    };
    // One that isn't a method is the app's own, around Tauri's.
    Some((does, given(node, nth, source)?, is_method))
}

/// What a Rust function is called by, if it is a command.
fn command(function: Node<'_>, source: &str) -> Option<String> {
    let own = || function.child_by_field_name("name").map(|name| text(name, source).to_owned());
    attributes(function, source).find_map(|attribute| {
        let (path, options) = attribute.split_once('(').unwrap_or((attribute, ""));
        if !matches!(path.trim(), "command" | "tauri::command") && !options.contains("tauri::command") {
            return None;
        }
        let renamed = options.split(',').find_map(|option| {
            let name = option.trim().strip_prefix("rename")?.trim_start().strip_prefix('=')?;
            name.split('"').nth(1).map(str::to_owned)
        });
        renamed.or_else(own)
    })
}

/// The text that is argument `nth`, if it is written there.
fn given(arguments: Node<'_>, nth: usize, source: &str) -> Option<String> {
    let mut cursor = arguments.walk();
    let mut commas = 0;
    let mut is_first = true;
    for child in arguments.children(&mut cursor) {
        match child.kind() {
            "(" | "line_comment" | "block_comment" | "comment" => {}
            "," => (commas, is_first) = (commas + 1, true),
            "string" | "string_literal" | "template_string" if commas == nth && is_first => {
                let name = text(child, source).trim_matches(['"', '\'', '`']);
                return (!name.is_empty() && !name.contains("${")).then(|| name.to_owned());
            }
            _ => is_first = false,
        }
        if commas > nth {
            break;
        }
    }
    None
}

/// The Tauri apps of a repository, which may be several: each has a
/// `src-tauri`, and is all that is in the folder which that is in.
pub(super) struct Apps<'a>(BTreeSet<&'a str>);

/// What a file of an app is part of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    /// Its windows, or what is beside them.
    Window,
    /// The `src-tauri`.
    Shell,
    /// Rust beside that, which it may be made of.
    Rust,
}

impl<'a> Apps<'a> {
    pub fn of(files: impl Iterator<Item = &'a str>) -> Apps<'a> {
        let folders = files.flat_map(|file| file.match_indices(SHELL).map(move |(at, _)| &file[..at]));
        Apps(folders.filter(|app| app.is_empty() || app.ends_with('/')).collect())
    }

    /// The folder of the app that `file` is in; `None` for code beside them,
    /// which they may share.
    fn app_of(&self, file: &str) -> Option<&'a str> {
        self.0.iter().filter(|app| file.starts_with(**app)).max_by_key(|app| app.len()).copied()
    }

    /// The same, and the side of it that `file` is on.
    pub fn side_of(&self, file: &str) -> Option<(&'a str, Side)> {
        let app = self.app_of(file)?;
        let in_shell = file[app.len()..].starts_with(SHELL);
        let side = match Language::of(Path::new(file))? {
            Language::Rust if in_shell => Side::Shell,
            Language::Rust => Side::Rust,
            Language::JavaScript | Language::TypeScript | Language::Tsx if !in_shell => Side::Window,
            _ => return None,
        };
        Some((app, side))
    }
}

/// What the folder of an app's Rust side is called.
const SHELL: &str = "src-tauri/";

/// A place in the code: a file, and the item in it.
pub(super) type End<'a> = (&'a Arc<str>, Option<usize>);

/// Which place calls which command or sends what is heard at which, and
/// whether that is sure.
pub(super) fn joined(files: &Files) -> Vec<(End<'_>, End<'_>, bool)> {
    let wires = || files.iter().flat_map(|(file, f)| f.outline.wires.iter().map(move |wire| (file, wire)));
    // Each app has commands and events of its own, also one whose `src-tauri`
    // has none in it.
    let apps = Apps::of(files.keys().map(|file| &**file));
    let mut ends: HashMap<(Does, &str), Vec<(End<'_>, bool)>> = HashMap::new();
    for (file, wire) in wires().filter(|(_, wire)| matches!(wire.does, Does::Answers | Does::Hears)) {
        ends.entry((wire.does, &wire.name)).or_default().push(((file, wire.within), wire.sure));
    }
    let mut joined = Vec::new();
    for (file, wire) in wires() {
        let to = match wire.does {
            Does::Calls => Does::Answers,
            Does::Sends => Does::Hears,
            Does::Answers | Does::Hears => continue,
        };
        let is_same_app = |other: &str| match (apps.app_of(file), apps.app_of(other)) {
            (Some(one), Some(other)) => one == other,
            _ => true,
        };
        // What neither end has from Tauri is some other bus or socket.
        let there = ends.get(&(to, wire.name.as_str())).into_iter().flatten().filter(|(_, sure)| wire.sure || *sure);
        let there: Vec<_> = there.filter(|((other, _), _)| is_same_app(other)).collect();
        // Several commands called so are for different systems: one of them
        // is built. An event is heard wherever it is listened for.
        let is_one = to == Does::Hears || there.len() == 1;
        joined.extend(there.iter().map(|(end, sure)| ((file, wire.within), *end, wire.sure && *sure && is_one)));
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::super::outline;
    use super::*;

    /// Each name in a file, as `where does name`, a guess in brackets.
    fn wires(language: Language, source: &str) -> Vec<String> {
        let outline = outline::read(language, source);
        let one = |wire: &Wire| {
            let place = wire.within.map_or("top", |at| outline.items[at].name.as_str());
            let said = format!("{place} {:?} {}", wire.does, wire.name);
            if wire.sure { said } else { format!("({said})") }
        };
        outline.wires.iter().map(one).collect()
    }

    #[test]
    fn commands_are_known_by_what_is_said_over_them() {
        let source = r#"
#[tauri::command]
#[specta::specta]
pub async fn load(id: u32) -> Cart { todo!() }

/// Saves it.
#[specta::specta]
#[tauri::command(async, rename_all = "snake_case")]
fn save() {}

#[command(rename = "cart_total", root = "crate")]
fn total() {}

#[cfg_attr(feature = "app", tauri::command)]
fn shared() {}

#[derive(Parser)]
#[command(version)]
struct Args;

#[test]
fn none() {}
"#;
        let wanted = ["load Answers load", "save Answers save", "total Answers cart_total", "shared Answers shared"];
        assert_eq!(wires(Language::Rust, source), wanted);
    }

    #[test]
    fn rust_sends_and_hears() {
        let source = r#"
use tauri::{AppHandle, Emitter, Listener};

fn run(app: AppHandle) {
    app.emit("saved", 1).unwrap();
    app
        .emit(
            // What the window lists.
            "carts",
            Carts::new("many"),
        )?;
    app.emit_to("main", "opened", ());
    app.emit::<Cart>("typed", cart);
    app.emit(name, "not a name");
    app.listen("closed", |event| {});
    global::emit("helped", 1);
    std::iter::once("a word");
    tokio::select! {
        _ = tick() => { app.emit("ticked", 1); app.emit_to(window, "timed", 2); }
    }
}
"#;
        let wanted = [
            "run Sends saved",
            "run Sends carts",
            "run Sends opened",
            "run Sends typed",
            "run Hears closed",
            "(run Sends helped)",
            "run Sends ticked",
            "run Sends timed",
        ];
        assert_eq!(wires(Language::Rust, source), wanted);
        // Other things have an `emit` too. Where nothing is Tauri's, these
        // may be such.
        let other = source.replace("use tauri::", "// As with tauri::emit.\nuse bus::");
        assert!(wires(Language::Rust, &other).iter().all(|wire| wire.starts_with('(')));
        // It may be said below, or in a macro.
        for below in ["mod app { use tauri::Emitter; }", "setup! { tauri::generate_context!() }"] {
            assert_eq!(wires(Language::Rust, &format!("{other}{below}\n")), wanted, "{below}");
        }
    }

    #[test]
    fn a_window_calls_sends_and_hears() {
        let source = r#"
import { invoke as __TAURI_INVOKE, Channel } from "@tauri-apps/api/core";
import { listen, emitTo } from '@tauri-apps/api/event';
import { getCurrentWindow } from "@tauri-apps/api/window";
import { safeInvoke } from "./ipc";

export const commands = {
    load: (id: number) => __TAURI_INVOKE<Cart>("load", { id }),
    total: (id: number) => __TAURI_INVOKE<import("./cart").Total | null>("total", { id }),
};
function Cart({ map }: Props) {
    useEffect(() => { listen<Cart>("saved", (event) => show(event.payload)); }, []);
    const shown = getCurrentWindow();
    shown.once(`closed`, done);
    emitTo("main", "opened", 1);
    safeInvoke("save");
    map.once("moved", done);
    listen(`cart-${id}`, done);
    return open("load");
}
"#;
        let wanted = [
            "load Calls load",
            "total Calls total",
            "Cart Hears saved",
            "Cart Hears closed",
            "Cart Sends opened",
            "(Cart Calls save)",
            "(Cart Hears moved)",
        ];
        assert_eq!(wires(Language::Tsx, source), wanted);

        // Without a bundler, all of it is in one place.
        let plain = r#"
const { invoke } = window.__TAURI__.core;
const hear = window.__TAURI__.event.listen;
async function greet() { await invoke("greet"); hear("saved", done); window.__TAURI__.core.invoke("load"); }
"#;
        let wanted = ["greet Calls greet", "greet Hears saved", "greet Calls load"];
        assert_eq!(wires(Language::JavaScript, plain), wanted);
        // Taken apart at once, with something else where there is no Tauri.
        let given = plain.split_once("\nasync").unwrap().0;
        for taken in [
            "const { core: { invoke }, event: { listen: hear } } = window.__TAURI__;",
            "const { core: { invoke = none } = {}, event: { listen: hear = none } = {} } = window.__TAURI__;",
        ] {
            assert_eq!(wires(Language::JavaScript, &plain.replace(given, taken)), wanted, "{taken}");
        }
        // Nothing here is Tauri's.
        let other = "socket.emit('saved'); emitter.once('closed', f); emit('update');\n";
        assert!(wires(Language::JavaScript, other).is_empty());
    }

    #[test]
    fn a_call_that_is_waited_for_is_one() {
        let from = "import { invoke } from '@tauri-apps/api/core';\nimport { listen } from '@tauri-apps/api/event';\n\
                    import { getCurrentWindow } from '@tauri-apps/api/window';\n";
        let invokes = [
            "await invoke('load');",
            "await invoke<Cart>('load', { id });",
            "const cart = await invoke<Cart[]>('load');",
            "const name = (await invoke<Cart | null>('load'))!.name;",
            "return await invoke<{ id: number; name: string }>('load').catch(show);",
            "await invoke<\n  Record<string, Cart>\n>(\n  'load',\n);",
            "void invoke<void>('load');",
            "if (!invoke<boolean>('load')) return;",
            "await invoke<import('./cart').Cart>('load');",
            "const cart = await invoke<import('./cart').Cart | null>(`load`);",
            "return invoke<import('./cart').Cart>('load');",
        ];
        let listens = [
            "const stop = await listen<string>('load', (event) => show(event.payload));",
            "const stop = await getCurrentWindow().listen<string>('load', show);",
            "await getCurrentWindow().once<import('./cart').Cart>('load', show);",
        ];
        for language in [Language::TypeScript, Language::Tsx] {
            for (calls, wanted) in [(&invokes[..], "f Calls load"), (&listens[..], "f Hears load")] {
                for call in calls {
                    let source = format!("{from}async function f() {{ {call} }}\n");
                    assert_eq!(wires(language, &source), [wanted], "{call}");
                }
            }
            // A comparison, and a name that isn't written there.
            for call in ["if (invoke < limit) show('load');", "await invoke<Cart>(`load-${id}`);"] {
                let source = format!("{from}async function f() {{ {call} }}\n");
                assert!(wires(language, &source).is_empty(), "{call}");
            }
        }
    }

    #[test]
    fn what_is_tauris_may_be_imported_anywhere_and_in_any_quotes() {
        let uses = "function open() { run('load'); hear('saved', done); }\n";
        let wanted = ["open Calls load", "open Hears saved"];
        let imports = [
            "import { invoke as run } from '@tauri-apps/api/core';\nimport { listen as hear } from \"@tauri-apps/api/event\";\n",
            "const { invoke: run } = window.__TAURI__.core;\nconst hear = window.__TAURI__.event.listen;\n",
            "const { invoke: run } = await import('@tauri-apps/api/core');\n\
             const hear = (await import(\"@tauri-apps/api/event\")).listen;\n",
            "const { invoke: run } = await import(`@tauri-apps/api/core`);\n\
             const { listen: hear } = await import(\n  /* @vite-ignore */\n  '@tauri-apps/api/event'\n);\n",
        ];
        for import in imports {
            for source in [format!("{import}{uses}"), format!("{uses}{import}")] {
                assert_eq!(wires(Language::TypeScript, &source), wanted, "{source}");
            }
        }
        // Another package has a `listen` too.
        let other = imports[0].replace("@tauri-apps/api", "bus");
        assert!(wires(Language::TypeScript, &format!("{other}{uses}")).is_empty());
    }

    /// What uses what among these files, guesses in brackets.
    fn uses(files: &[(&str, &str)]) -> Vec<String> {
        use super::super::graph::Graph;
        use super::super::links::File;
        let texts: Vec<_> = files.iter().map(|(path, text)| (std::path::PathBuf::from(path), *text)).collect();
        let reads = super::super::scan::read_texts(&texts);
        let files = files.iter().map(|(path, _)| {
            let read = reads.iter().find(|read| read.path == std::path::Path::new(path)).unwrap();
            (Arc::from(*path), File::known(read, Vec::new()))
        });
        let graph = Graph::of(&files.collect(), &[], &Graph::default());
        let one = |((from, to), uses): (&(_, _), &super::super::graph::Uses)| {
            let (from, to): (&super::super::graph::Place, &super::super::graph::Place) = (from, to);
            let said = format!("{} > {} {}", from.end(), to.end(), uses.calls);
            if uses.is_guess() { format!("({said})") } else { said }
        };
        graph.uses.iter().map(one).collect()
    }

    const CALLS: &str =
        "import { invoke } from '@tauri-apps/api/core';\nexport function open() { invoke('load'); invoke('load'); }\n";
    const HEARS: &str = "import { listen } from '@tauri-apps/api/event';\nlisten('saved', show);\n";
    const ANSWERS: &str =
        "#[tauri::command]\nfn load(app: AppHandle) { app.emit(\"saved\", ()); app.emit(\"unheard\", ()); }\n";

    #[test]
    fn the_two_sides_are_joined() {
        let app = [("src-tauri/src/lib.rs", ANSWERS), ("src/cart.ts", CALLS), ("src/hear.ts", HEARS)];
        assert_eq!(
            uses(&app),
            ["src-tauri/src/lib.rs#load > src/hear.ts 1", "src/cart.ts#open > src-tauri/src/lib.rs#load 2"]
        );
        // A name that only looks like a command's: nothing answers it.
        assert!(uses(&[("src-tauri/src/lib.rs", "fn load() {}\n"), ("src/cart.ts", CALLS)]).is_empty());
        // Neither does a bus that isn't Tauri's send what another hears.
        let sends = "fn send(bus: Bus) { bus.emit(\"saved\"); }\n";
        let hears = "fn hear(socket: Socket) { socket.once(\"saved\", show); }\n";
        assert!(uses(&[("bus/src/lib.rs", sends), ("net/src/lib.rs", hears)]).is_empty());
        // It may be Tauri's, if what hears it is.
        assert_eq!(
            uses(&[("src-tauri/src/lib.rs", sends), ("src/hear.ts", HEARS)]),
            ["(src-tauri/src/lib.rs#send > src/hear.ts 1)"]
        );
    }

    #[test]
    fn each_app_has_commands_of_its_own() {
        let apps = [
            ("one/src-tauri/src/lib.rs", ANSWERS),
            ("one/src/cart.ts", CALLS),
            ("shared/cart.ts", CALLS),
            ("two/src-tauri/src/lib.rs", ANSWERS),
            ("two/src/hear.ts", HEARS),
        ];
        assert_eq!(
            uses(&apps),
            [
                "one/src/cart.ts#open > one/src-tauri/src/lib.rs#load 2",
                // Which of them it is, nothing says.
                "(shared/cart.ts#open > one/src-tauri/src/lib.rs#load 2)",
                "(shared/cart.ts#open > two/src-tauri/src/lib.rs#load 2)",
                "two/src-tauri/src/lib.rs#load > two/src/hear.ts 1",
            ]
        );
        // The Rust side of one may be in crates beside it, with nothing of
        // the kind in its `src-tauri`.
        let main = "fn main() { tauri::Builder::default().run(tauri::generate_context!()); }\n";
        let apps = [
            ("one/crates/commands/src/lib.rs", ANSWERS),
            ("one/src-tauri/src/main.rs", main),
            ("one/src/cart.ts", CALLS),
            ("two/src-tauri/src/lib.rs", ANSWERS),
        ];
        assert_eq!(uses(&apps), ["one/src/cart.ts#open > one/crates/commands/src/lib.rs#load 2"]);
        assert!(uses(&apps[1..]).is_empty(), "that of the other app isn't called");
        // One for each system, of which one is built.
        let both =
            "#[cfg(windows)]\n#[tauri::command]\nfn load() {}\n#[cfg(not(windows))]\n#[tauri::command]\nfn load() {}\n";
        let found = uses(&[("src-tauri/src/lib.rs", both), ("src/cart.ts", CALLS)]);
        assert!(found.len() == 2 && found.iter().all(|use_| use_.starts_with('(')), "{found:?}");
    }
}
