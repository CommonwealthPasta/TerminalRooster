//! What a file holds, read from its text alone: the functions and types it
//! defines, and every name in it that could refer to one.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use tree_sitter::{Node, Parser, Point};

use super::language::{Language, Opens};
use super::tauri::{self, Wire};
use crate::lsp::client::At;

/// A function or a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Function,
    Type,
}

/// Something a file defines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub kind: ItemKind,
    /// What it belongs to, outermost first: the type a method is of, the
    /// module or type that is in.
    pub owner: Option<String>,
    /// Where its name starts.
    pub at: At,
    /// The byte its name ends at, on the same line.
    pub end: usize,
    /// Where its name starts along the line in UTF-16 units, as most
    /// language servers count.
    pub at_utf16: usize,
    /// The lines it takes up, from 0.
    pub lines: Range<usize>,
    /// It is there for tests.
    pub test: bool,
    /// Stands for its text: another, when that changed.
    pub text: u64,
}

impl Item {
    /// Its name with what it belongs to: `App::view`.
    pub fn full_name(&self, language: Language) -> String {
        match &self.owner {
            Some(owner) => format!("{owner}{}{}", language.separator(), self.name),
            None => self.name.clone(),
        }
    }
}

/// A name in a file that could refer to something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub name: String,
    pub at: At,
    /// The item it is in, by its place in [`Outline::items`]; `None` at the
    /// top of the file.
    pub within: Option<usize>,
    /// Arguments follow it.
    pub called: bool,
}

/// What a file holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outline {
    /// Down the file.
    pub items: Vec<Item>,
    /// Down the file. Not the names items are defined by, nor imports.
    pub mentions: Vec<Mention>,
    /// Names the file gives to what it imports: `use a::b as c`.
    pub aliases: Vec<String>,
    /// Down the file. The names by which the two sides of a Tauri app know
    /// each other's code.
    pub wires: Vec<Wire>,
    /// Parts of it could not be read as its language.
    pub broken: bool,
    /// How many lines it has.
    pub lines: usize,
    /// Stands for the whole text: another, when that changed.
    pub text: u64,
}

thread_local! {
    /// A parser for each language a thread has read.
    static PARSERS: RefCell<HashMap<Language, Parser>> = RefCell::new(HashMap::new());
}

/// Reads the outline of a file with this text.
pub fn read(language: Language, source: &str) -> Outline {
    PARSERS.with_borrow_mut(|parsers| {
        let parser = parsers.entry(language).or_insert_with(|| {
            let mut parser = Parser::new();
            if let Err(e) = parser.set_language(&language.grammar()) {
                tracing::error!(?language, error = %e, "a grammar does not go with the parser");
            }
            parser
        });
        parser.parse(source, None).map(|tree| walk(language, source, tree.root_node())).unwrap_or_default()
    })
}

/// What the walk is inside of.
#[derive(Clone, Default)]
struct Inside {
    /// An item, by its place among them.
    item: Option<usize>,
    /// A function, whose own functions and types are part of it.
    function: bool,
    owner: Option<String>,
    test: bool,
    import: bool,
}

fn walk(language: Language, source: &str, root: Node<'_>) -> Outline {
    let mut out = Outline {
        broken: root.has_error(),
        lines: source.lines().count(),
        text: stands_for(source),
        ..Outline::default()
    };
    // The nodes that name the items, which mention nothing.
    let mut names = std::collections::HashSet::new();
    let wires = tauri::Reader::of(language, root, source);
    let mut cursor = root.walk();
    // Not by recursion: a long chain of calls or a big list nests deep.
    let mut inside = vec![Inside::default()];
    loop {
        let node = cursor.node();
        let within = inside.last().cloned().unwrap_or_default();
        let here = enter(language, source, node, &within, &mut out, &mut names);
        if let Some((does, name, sure)) = wires.read(language, node, source) {
            out.wires.push(Wire { does, name, within: here.item, sure });
        }
        if cursor.goto_first_child() {
            inside.push(here);
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return out;
            }
            inside.pop();
        }
    }
}

/// Takes what `node` says, and returns what its children are inside of.
fn enter<'t>(
    language: Language,
    source: &str,
    node: Node<'t>,
    within: &Inside,
    out: &mut Outline,
    names: &mut std::collections::HashSet<usize>,
) -> Inside {
    let mut here = within.clone();
    if !node.is_named() {
        return here;
    }
    let kind = node.kind();
    if here.import {
        if let Some(alias) = node.child_by_field_name("alias").or_else(|| default_import(node)) {
            out.aliases.extend(source.get(alias.byte_range()).map(str::to_owned));
        }
        return here;
    }
    if language.is_import(kind) {
        here.import = true;
        return here;
    }
    // Within a function, what it defines is part of it.
    if !within.function {
        match language.opens(node, source) {
            Some(Opens::Scope { owner, name, test }) => {
                names.extend(name.map(|name| name.id()));
                here.owner = joined(language, within.owner.as_deref(), owner);
                here.test |= test;
            }
            Some(Opens::Item { kind, name, owner, test }) => {
                names.insert(name.id());
                here.test |= test;
                let owner = joined(language, within.owner.as_deref(), owner);
                here.item = add(language, source, node, name, kind, owner, here.test, out);
                here.function = kind == ItemKind::Function;
                if kind == ItemKind::Type {
                    let own = source.get(name.byte_range()).map(str::to_owned);
                    here.owner = joined(language, within.owner.as_deref(), own);
                }
            }
            None => {}
        }
    }
    if language.is_name(kind)
        && !names.contains(&node.id())
        && let Some(name) = source.get(node.byte_range())
    {
        let called = is_called(&source[node.end_byte()..]);
        let at = at(node.start_position());
        out.mentions.push(Mention { name: name.to_owned(), at, within: within.item, called });
    }
    here
}

/// Adds an item, or its next part: Haskell writes a function as several
/// equations, one after the other.
#[allow(clippy::too_many_arguments)]
fn add(
    language: Language,
    source: &str,
    node: Node<'_>,
    name: Node<'_>,
    kind: ItemKind,
    owner: Option<String>,
    test: bool,
    out: &mut Outline,
) -> Option<usize> {
    let lines = node.start_position().row..node.end_position().row + 1;
    let text = source.get(name.byte_range())?;
    let body = stands_for(source.get(node.byte_range()).unwrap_or_default());
    if language == Language::Haskell
        && let Some((index, last)) = out.items.iter_mut().enumerate().next_back()
        && last.kind == kind
        && last.name == text
        && last.owner == owner
    {
        last.lines.end = lines.end;
        last.text = last.text.rotate_left(1) ^ body;
        return Some(index);
    }
    let start = name.start_position();
    let end = if name.end_position().row == start.row { name.end_position().column } else { start.column };
    let line = source.get(name.start_byte().saturating_sub(start.column)..name.start_byte()).unwrap_or_default();
    let at_utf16 = line.encode_utf16().count();
    out.items.push(Item { name: text.to_owned(), kind, owner, at: at(start), end, at_utf16, lines, test, text: body });
    Some(out.items.len() - 1)
}

/// A number that stands for `text`, whichever line breaks it has: the same
/// text gives the same one in every run.
fn stands_for(text: &str) -> u64 {
    // FNV-1a.
    let each = |hash: u64, byte: u8| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    text.bytes().filter(|b| *b != b'\r').fold(0xcbf2_9ce4_8422_2325, each)
}

/// Whether what follows a name gives it arguments: `(`, perhaps after the
/// types it is for (`parse::<u8>(`, `List<int>(`) or a macro's `!`.
fn is_called(rest: &str) -> bool {
    let rest = rest.trim_start_matches(['!', ' ']);
    let rest = rest.strip_prefix("::").unwrap_or(rest);
    if rest.starts_with('(') {
        return true;
    }
    let mut depth = 0;
    if !rest.starts_with('<') {
        return false;
    }
    for (at, c) in rest.char_indices().take(200) {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return rest[at + 1..].starts_with('(');
                }
            }
            // Not types: `a < b`.
            ';' | '{' | '\n' => return false,
            _ => {}
        }
    }
    false
}

/// The name a JavaScript file gives to what another exports by default.
fn default_import(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() != "import_clause" {
        return None;
    }
    node.named_child(0).filter(|n| n.kind() == "identifier")
}

fn joined(language: Language, outer: Option<&str>, inner: Option<String>) -> Option<String> {
    match (outer, inner) {
        (Some(outer), Some(inner)) => Some(format!("{outer}{}{inner}", language.separator())),
        (outer, inner) => inner.or_else(|| outer.map(str::to_owned)),
    }
}

fn at(point: Point) -> At {
    (point.row, point.column)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each item as `kind full-name lines`, tests marked.
    fn items(language: Language, source: &str) -> Vec<String> {
        let outline = read(language, source);
        assert!(!outline.broken, "{language:?} could not be read");
        let one = |i: &Item| {
            let kind = if i.kind == ItemKind::Function { "fn" } else { "type" };
            let test = if i.test { " test" } else { "" };
            format!("{kind} {} {}-{}{test}", i.full_name(language), i.lines.start + 1, i.lines.end)
        };
        outline.items.iter().map(one).collect()
    }

    /// Each mention of one of `names`, as `where: name`.
    fn mentions(language: Language, source: &str, names: &[&str]) -> Vec<String> {
        let outline = read(language, source);
        let of = |m: &Mention| m.within.map_or("top".to_owned(), |i| outline.items[i].full_name(language));
        outline
            .mentions
            .iter()
            .filter(|m| names.contains(&m.name.as_str()))
            .map(|m| format!("{}: {}", of(m), m.name))
            .collect()
    }

    #[test]
    fn every_grammar_goes_with_the_parser() {
        for language in Language::ALL {
            let mut parser = Parser::new();
            parser.set_language(&language.grammar()).unwrap_or_else(|e| panic!("{language:?}: {e}"));
        }
    }

    #[test]
    fn rust() {
        let source = "\
use crate::b::load as fetch;
struct App { n: u32 }
impl App {
    fn view(&self) { helper(); tracing::info!(\"{}\", helper()); }
}
impl<T> Draw for Frame<T> { fn draw(&self) { self.view() } }
trait Draw { fn draw(&self); }
fn helper() { fn inner() {} inner() }
macro_rules! shout { () => {} }
#[cfg(test)]
mod tests {
    #[test]
    fn works() { super::helper() }
}
";
        assert_eq!(
            items(Language::Rust, source),
            [
                "type App 2-2",
                "fn App::view 4-4",
                "fn Frame::draw 6-6",
                "type Draw 7-7",
                "fn Draw::draw 7-7",
                "fn helper 8-8",
                "fn shout 9-9",
                "fn works 13-13 test",
            ]
        );
        // Also in a macro; a function's own functions are part of it.
        assert_eq!(
            mentions(Language::Rust, source, &["helper", "inner"]),
            ["App::view: helper", "App::view: helper", "helper: inner", "helper: inner", "works: helper"]
        );
        assert_eq!(read(Language::Rust, source).aliases, ["fetch"]);
        assert!(mentions(Language::Rust, source, &["App"]).is_empty(), "`impl App` is no use of it");
    }

    #[test]
    fn python() {
        let source = "\
from shop import load as fetch, save

class Cart:
    def total(self):
        return add(self)

def add(cart):
    def inner(): pass
    return map(save, cart)

add(None)
";
        assert_eq!(items(Language::Python, source), ["type Cart 3-5", "fn Cart.total 4-5", "fn add 7-9"]);
        assert_eq!(mentions(Language::Python, source, &["add", "save"]), ["Cart.total: add", "add: save", "top: add"]);
        assert_eq!(read(Language::Python, source).aliases, ["fetch"]);
    }

    #[test]
    fn go() {
        let source = "\
package shop

import \"fmt\"

type Cart struct{ n int }

type Store interface { Load(id int) Cart }

func (c *Cart) Total() int { return add(c.n) }

func add(n int) int { fmt.Println(n); return n }
";
        assert_eq!(
            items(Language::Go, source),
            ["type Cart 5-5", "type Store 7-7", "fn Store.Load 7-7", "fn Cart.Total 9-9", "fn add 11-11"]
        );
        assert_eq!(
            mentions(Language::Go, source, &["add", "Cart"]),
            ["Store.Load: Cart", "Cart.Total: Cart", "Cart.Total: add"]
        );
    }

    #[test]
    fn ocaml() {
        let source = "\
open Printf
type cart = { n : int }
let limit = 3
let add x = let twice y = y * 2 in twice x
let show = fun c -> printf \"%d\" (add c.n)
module Store = struct
  let load id = add id
end
";
        assert_eq!(
            items(Language::OCaml, source),
            ["type cart 2-2", "fn add 4-4", "fn show 5-5", "type Store 6-8", "fn Store.load 7-7"]
        );
        assert_eq!(mentions(Language::OCaml, source, &["add"]), ["show: add", "Store.load: add"]);
        assert_eq!(
            items(Language::OCamlInterface, "type cart\nval add : int -> int\n"),
            ["type cart 1-1", "fn add 2-2"]
        );
    }

    #[test]
    fn haskell() {
        let source = "\
module Shop where

import Data.List (sort)

data Cart = Cart Int
type Carts = [Cart]

class Priced a where
  price :: a -> Int

instance Priced Cart where
  price (Cart n) = add n 1

add :: Int -> Int -> Int
add 0 m = m
add n m = go n
  where go k = k + m

main :: IO ()
main = print (add 1 2)
";
        assert_eq!(
            items(Language::Haskell, source),
            [
                "type Cart 5-5",
                "type Carts 6-6",
                "type Priced 8-9",
                "fn Priced.price 9-9",
                "fn Cart.price 12-12",
                "fn add 15-17",
                "fn main 20-20"
            ]
        );
        assert_eq!(mentions(Language::Haskell, source, &["add"]), ["Cart.price: add", "main: add"]);
    }

    #[test]
    fn csharp() {
        let source = "\
using System;
namespace Shop {
    interface IStore { Cart Load(int id); }
    class Cart {
        public Cart(int n) { Count = n; }
        public int Count { get; set; }
        public int Total() => Add(Count);
        static int Add(int n) { int Twice(int k) => k * 2; return Twice(n); }
        enum Size { Small }
    }
}
";
        assert_eq!(
            items(Language::CSharp, source),
            [
                "type IStore 3-3",
                "fn IStore.Load 3-3",
                "type Cart 4-10",
                "fn Cart.Cart 5-5",
                "fn Cart.Count 6-6",
                "fn Cart.Total 7-7",
                "fn Cart.Add 8-8",
                "type Cart.Size 9-9",
            ]
        );
        assert_eq!(mentions(Language::CSharp, source, &["Add"]), ["Cart.Total: Add"]);
    }

    #[test]
    fn dart() {
        let source = "\
import 'dart:io';

abstract class Store {
  Cart load(int id);
}

class Cart extends Store {
  Cart(this.n);
  final int n;
  int get total => add(n);
  @override
  Cart load(int id) { return Cart(id); }
}

int add(int n) => n + 1;

void main() { print(add(1)); }
";
        assert_eq!(
            items(Language::Dart, source),
            [
                "type Store 3-5",
                "fn Store.load 4-4",
                "type Cart 7-13",
                "fn Cart.Cart 8-8",
                "fn Cart.total 10-10",
                "fn Cart.load 11-12",
                "fn add 15-15",
                "fn main 17-17",
            ]
        );
        assert_eq!(mentions(Language::Dart, source, &["add"]), ["Cart.total: add", "main: add"]);
    }

    #[test]
    fn scripts() {
        let source = "\
import Cart, { load as fetch } from './cart';
export function total(c) { return add(c.n); }
const add = (n) => n + 1;
export const View = memo(() => <Cart onLoad={add} />);
class Store { load(id) { const inner = () => id; return inner(); } clear = () => add(0); }
const api = { save: function () { total(); } };
exports.run = function () {};
const limit = 3;
add(limit);
";
        let wanted = [
            "fn total 2-2",
            "fn add 3-3",
            "fn View 4-4",
            "type Store 5-5",
            "fn Store.load 5-5",
            "fn Store.clear 5-5",
            "fn save 6-6",
            "fn run 7-7",
        ];
        assert_eq!(items(Language::JavaScript, source), wanted);
        assert_eq!(items(Language::Tsx, source), wanted);
        assert_eq!(
            mentions(Language::JavaScript, source, &["add"]),
            ["total: add", "View: add", "Store.clear: add", "top: add"]
        );
        assert_eq!(read(Language::JavaScript, source).aliases, ["Cart", "fetch"]);

        let typed = "\
interface Store { load(id: number): Cart; }
type Cart = { n: number };
enum Size { Small }
abstract class Base { abstract total(): number; }
function add(n: number): number { return n; }
";
        assert_eq!(
            items(Language::TypeScript, typed),
            [
                "type Store 1-1",
                "fn Store.load 1-1",
                "type Cart 2-2",
                "type Size 3-3",
                "type Base 4-4",
                "fn Base.total 4-4",
                "fn add 5-5",
            ]
        );
    }

    #[test]
    fn a_call_is_told_from_a_mere_name() {
        for called in ["(a)", "!(a)", " (a)", "::<u8>(a)", "<List<int>>(a)"] {
            assert!(is_called(called), "{called}");
        }
        for not in ["", ";", ".field", " < b && c > (d)", "<T> {", ", (a)"] {
            assert!(!is_called(not), "{not}");
        }
    }

    #[test]
    fn a_text_is_the_same_with_either_line_breaks() {
        let one = |source: &str| read(Language::Rust, source).items[0].text;
        assert_eq!(one("fn a() {\n    b()\n}\n"), one("fn a() {\r\n    b()\r\n}\r\n"));
        assert_ne!(one("fn a() {\n    b()\n}\n"), one("fn a() {\n    c()\n}\n"));
    }

    #[test]
    fn half_written_code_still_has_an_outline() {
        let outline = read(Language::Rust, "fn whole() { part() }\nfn cut( {\nfn after() {}\n");
        assert!(outline.broken);
        assert_eq!(outline.items[0].name, "whole");
    }
}
