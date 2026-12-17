//! What each language's syntax tree calls the things the map is made of:
//! functions, types, the blocks that own them, names, and imports.

use std::ffi::OsStr;
use std::path::Path;

use tree_sitter::Node;

use super::outline::ItemKind;
use crate::lsp::Package;

/// A language whose files the map reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    Python,
    Go,
    OCaml,
    /// OCaml's `.mli` files, which have a grammar of their own.
    OCamlInterface,
    Haskell,
    CSharp,
    Dart,
    /// With JSX or without: one grammar reads both.
    JavaScript,
    TypeScript,
    Tsx,
}

/// What a node of a syntax tree begins.
pub(super) enum Opens<'t> {
    /// Something the map shows.
    Item { kind: ItemKind, name: Node<'t>, owner: Option<String>, test: bool },
    /// Something that owns what is in it without being shown itself, such
    /// as Rust's `impl App`, or only tells that all in it is for tests.
    /// `name` names the owner, and is no use of it.
    Scope { owner: Option<String>, name: Option<Node<'t>>, test: bool },
}

impl Language {
    #[cfg(test)]
    pub(super) const ALL: [Language; 11] = [
        Language::Rust,
        Language::Python,
        Language::Go,
        Language::OCaml,
        Language::OCamlInterface,
        Language::Haskell,
        Language::CSharp,
        Language::Dart,
        Language::JavaScript,
        Language::TypeScript,
        Language::Tsx,
    ];

    /// The language of the file at `path`, by its extension.
    pub fn of(path: &Path) -> Option<Language> {
        let ext = path.extension().and_then(OsStr::to_str)?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "rs" => Language::Rust,
            "py" | "pyi" | "pyw" => Language::Python,
            "go" => Language::Go,
            "ml" => Language::OCaml,
            "mli" => Language::OCamlInterface,
            "hs" => Language::Haskell,
            "cs" | "csx" => Language::CSharp,
            "dart" => Language::Dart,
            "js" | "mjs" | "cjs" | "jsx" => Language::JavaScript,
            "ts" | "mts" | "cts" => Language::TypeScript,
            "tsx" => Language::Tsx,
            _ => return None,
        })
    }

    pub(super) fn grammar(self) -> tree_sitter::Language {
        match self {
            Language::Rust => tree_sitter_rust::LANGUAGE,
            Language::Python => tree_sitter_python::LANGUAGE,
            Language::Go => tree_sitter_go::LANGUAGE,
            Language::OCaml => tree_sitter_ocaml::LANGUAGE_OCAML,
            Language::OCamlInterface => tree_sitter_ocaml::LANGUAGE_OCAML_INTERFACE,
            Language::Haskell => tree_sitter_haskell::LANGUAGE,
            Language::CSharp => tree_sitter_c_sharp::LANGUAGE,
            Language::Dart => tree_sitter_dart::LANGUAGE,
            Language::JavaScript => tree_sitter_javascript::LANGUAGE,
            Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
        }
        .into()
    }

    /// What is installed for its language server.
    pub(super) fn package(self) -> Package {
        match self {
            Language::Rust => Package::Rust,
            Language::Python => Package::Python,
            Language::Go => Package::Go,
            Language::OCaml | Language::OCamlInterface => Package::OCaml,
            Language::Haskell => Package::Haskell,
            Language::CSharp => Package::CSharp,
            Language::Dart => Package::Dart,
            Language::JavaScript | Language::TypeScript | Language::Tsx => Package::TypeScript,
        }
    }

    /// What stands between an owner and what it owns.
    pub fn separator(self) -> &'static str {
        match self {
            Language::Rust => "::",
            _ => ".",
        }
    }

    /// Whether a node of this kind is a name that can refer to a function
    /// or a type. Which of them do is the language server's to say.
    pub(super) fn is_name(self, kind: &str) -> bool {
        match self {
            Language::OCaml | Language::OCamlInterface => matches!(
                kind,
                "value_name" | "method_name" | "type_constructor" | "module_name" | "class_name" | "module_type_name"
            ),
            Language::Haskell => matches!(kind, "variable" | "name" | "constructor"),
            _ => matches!(
                kind,
                "identifier"
                    | "type_identifier"
                    | "field_identifier"
                    | "property_identifier"
                    | "private_property_identifier"
                    | "shorthand_property_identifier"
                    | "shorthand_field_identifier"
            ),
        }
    }

    /// Whether a node of this kind brings in names from elsewhere. Those in
    /// it use nothing yet: what is done with them does.
    pub(super) fn is_import(self, kind: &str) -> bool {
        match self {
            Language::Rust => matches!(kind, "use_declaration" | "extern_crate_declaration"),
            Language::Python => {
                matches!(kind, "import_statement" | "import_from_statement" | "future_import_statement")
            }
            Language::Go => matches!(kind, "import_declaration" | "package_clause"),
            Language::OCaml | Language::OCamlInterface => matches!(kind, "open_module" | "open_module_signature"),
            Language::Haskell => matches!(kind, "import" | "header"),
            Language::CSharp => matches!(kind, "using_directive" | "extern_alias_directive"),
            Language::Dart => matches!(kind, "import_or_export" | "library_name"),
            Language::JavaScript | Language::TypeScript | Language::Tsx => kind == "import_statement",
        }
    }

    /// What `node` begins, if anything.
    pub(super) fn opens<'t>(self, node: Node<'t>, source: &str) -> Option<Opens<'t>> {
        match self {
            Language::Rust => rust(node, source),
            Language::Python => match node.kind() {
                "function_definition" => named(node, ItemKind::Function),
                "class_definition" => named(node, ItemKind::Type),
                _ => None,
            },
            Language::Go => go(node, source),
            Language::OCaml | Language::OCamlInterface => ocaml(node),
            Language::Haskell => haskell(node, source),
            Language::CSharp => match node.kind() {
                "method_declaration"
                | "constructor_declaration"
                | "destructor_declaration"
                | "property_declaration"
                | "local_function_statement"
                | "delegate_declaration" => named(node, ItemKind::Function),
                "class_declaration"
                | "struct_declaration"
                | "record_declaration"
                | "interface_declaration"
                | "enum_declaration" => named(node, ItemKind::Type),
                _ => None,
            },
            Language::Dart => dart(node),
            Language::JavaScript | Language::TypeScript | Language::Tsx => script(node),
        }
    }
}

fn item(kind: ItemKind, name: Node<'_>) -> Option<Opens<'_>> {
    Some(Opens::Item { kind, name, owner: None, test: false })
}

/// An item whose name is in the field the grammars agree to call `name`.
fn named(node: Node<'_>, kind: ItemKind) -> Option<Opens<'_>> {
    item(kind, node.child_by_field_name("name")?)
}

fn child_of_kind<'t>(node: Node<'t>, kinds: &[&str]) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).find(|child| kinds.contains(&child.kind()))
}

pub(super) fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    source.get(node.byte_range()).unwrap_or_default()
}

fn rust<'t>(node: Node<'t>, source: &str) -> Option<Opens<'t>> {
    let kind = match node.kind() {
        "function_item" | "function_signature_item" | "macro_definition" => ItemKind::Function,
        "struct_item" | "enum_item" | "union_item" | "trait_item" | "type_item" => ItemKind::Type,
        "impl_item" => {
            let name = bare_type(node.child_by_field_name("type")?);
            let owner = name.map(|name| text(name, source).to_owned());
            return Some(Opens::Scope { owner, name, test: for_tests(node, source) });
        }
        "mod_item" => return Some(Opens::Scope { owner: None, name: None, test: for_tests(node, source) }),
        _ => return None,
    };
    let name = node.child_by_field_name("name")?;
    Some(Opens::Item { kind, name, owner: None, test: for_tests(node, source) })
}

/// Whether a Rust item has `#[test]` (or a runtime's, such as
/// `#[tokio::test]`), or is only there for tests.
fn for_tests(node: Node<'_>, source: &str) -> bool {
    attributes(node, source).any(|inside| {
        let name = inside.split('(').next().unwrap_or_default().trim();
        name == "test" || name.ends_with("::test") || inside.replace(' ', "").starts_with("cfg(test)")
    })
}

/// What is in each `#[…]` over a Rust item, the nearest first.
pub(super) fn attributes<'s>(node: Node<'_>, source: &'s str) -> impl Iterator<Item = &'s str> {
    let is_over = |s: &Node<'_>| matches!(s.kind(), "attribute_item" | "line_comment" | "block_comment");
    let over = std::iter::successors(node.prev_named_sibling(), |s| s.prev_named_sibling()).take_while(is_over);
    let attributes = over.filter(|s| s.kind() == "attribute_item");
    attributes.map(|s| text(s, source).trim_start_matches("#[").trim_end_matches(']').trim())
}

/// The name of a type without what it is generic over, or where it is.
fn bare_type(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "type_identifier" | "primitive_type" => Some(node),
        "generic_type" => bare_type(node.child_by_field_name("type")?),
        "scoped_type_identifier" => bare_type(node.child_by_field_name("name")?),
        "reference_type" | "pointer_type" => {
            bare_type(node.child_by_field_name("type").or_else(|| node.named_child(0))?)
        }
        _ => None,
    }
}

fn go<'t>(node: Node<'t>, source: &str) -> Option<Opens<'t>> {
    match node.kind() {
        "function_declaration" | "method_elem" => named(node, ItemKind::Function),
        "type_spec" | "type_alias" => named(node, ItemKind::Type),
        "method_declaration" => {
            let receiver = child_of_kind(node.child_by_field_name("receiver")?, &["parameter_declaration"]);
            let owner = receiver.and_then(|r| bare_type(r.child_by_field_name("type")?));
            let owner = owner.map(|owner| text(owner, source).to_owned());
            let name = node.child_by_field_name("name")?;
            Some(Opens::Item { kind: ItemKind::Function, name, owner, test: false })
        }
        _ => None,
    }
}

fn ocaml(node: Node<'_>) -> Option<Opens<'_>> {
    match node.kind() {
        // `let f x = …` and `let f = fun x -> …`, not `let n = 1`; nor one
        // inside an expression, which is part of what it is in.
        "let_binding" => {
            let definition = node.parent()?;
            if definition.parent().is_some_and(|p| p.kind() == "let_expression") {
                return None;
            }
            let name = node.child_by_field_name("pattern").filter(|p| p.kind() == "value_name")?;
            let body = node.child_by_field_name("body");
            let takes = child_of_kind(node, &["parameter"]).is_some()
                || body.is_some_and(|b| matches!(b.kind(), "fun_expression" | "function_expression"));
            if takes { item(ItemKind::Function, name) } else { None }
        }
        "external" | "value_specification" => item(ItemKind::Function, child_of_kind(node, &["value_name"])?),
        "method_definition" | "method_specification" => {
            item(ItemKind::Function, child_of_kind(node, &["method_name"])?)
        }
        "type_binding" => named(node, ItemKind::Type),
        "module_binding" => item(ItemKind::Type, child_of_kind(node, &["module_name"])?),
        "module_type_definition" => item(ItemKind::Type, child_of_kind(node, &["module_type_name"])?),
        "class_binding" => item(ItemKind::Type, child_of_kind(node, &["class_name"])?),
        _ => None,
    }
}

fn haskell<'t>(node: Node<'t>, source: &str) -> Option<Opens<'t>> {
    match node.kind() {
        "function" => named(node, ItemKind::Function),
        // `main = …`: a value, which in Haskell runs as a function does.
        "bind" => item(ItemKind::Function, node.child_by_field_name("name")?),
        // A class names its functions by their types.
        "signature" if node.parent().is_some_and(|p| p.kind() == "class_declarations") => {
            named(node, ItemKind::Function)
        }
        // The type of a function beside it, whose name it only repeats.
        "signature" => Some(Opens::Scope { owner: None, name: node.child_by_field_name("name"), test: false }),
        "data_type" | "newtype" | "class" | "type_synonym" => named(node, ItemKind::Type),
        "instance" => {
            let patterns = node.child_by_field_name("patterns");
            let owner = patterns.or_else(|| node.child_by_field_name("name")).map(|n| text(n, source).to_owned());
            Some(Opens::Scope { owner, name: None, test: false })
        }
        _ => None,
    }
}

fn dart(node: Node<'_>) -> Option<Opens<'_>> {
    const SIGNATURES: [&str; 6] = [
        "function_signature",
        "getter_signature",
        "setter_signature",
        "constructor_signature",
        "constant_constructor_signature",
        "factory_constructor_signature",
    ];
    match node.kind() {
        "function_declaration" => {
            item(ItemKind::Function, node.child_by_field_name("signature").and_then(|s| s.child_by_field_name("name"))?)
        }
        "getter_declaration" | "setter_declaration" => {
            item(ItemKind::Function, node.child_by_field_name("signature").and_then(|s| s.child_by_field_name("name"))?)
        }
        "method_declaration" => {
            let signature = node.child_by_field_name("signature")?;
            item(ItemKind::Function, child_of_kind(signature, &SIGNATURES)?.child_by_field_name("name")?)
        }
        // Without a body: abstract, or a constructor that only sets fields.
        "declaration" => item(ItemKind::Function, child_of_kind(node, &SIGNATURES)?.child_by_field_name("name")?),
        "class_declaration" | "mixin_declaration" | "extension_declaration" | "enum_declaration" => {
            let name = node.child_by_field_name("name").or_else(|| child_of_kind(node, &["identifier"]))?;
            item(ItemKind::Type, name)
        }
        "extension_type_declaration" => {
            let name = node.child_by_field_name("name")?;
            item(ItemKind::Type, child_of_kind(name, &["identifier"]).unwrap_or(name))
        }
        "type_alias" => item(ItemKind::Type, child_of_kind(node, &["type_identifier"])?),
        _ => None,
    }
}

fn script(node: Node<'_>) -> Option<Opens<'_>> {
    let is_function = |value: Option<Node<'_>>| {
        value.is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression" | "generator_function"))
    };
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "method_definition"
        | "function_signature"
        | "method_signature"
        | "abstract_method_signature" => named(node, ItemKind::Function),
        "class_declaration"
        | "abstract_class_declaration"
        | "class"
        | "interface_declaration"
        | "type_alias_declaration"
        | "enum_declaration" => named(node, ItemKind::Type),
        "internal_module" | "module" => {
            named(node, ItemKind::Type).filter(|_| node.child_by_field_name("body").is_some())
        }
        "variable_declarator" => {
            let name = node.child_by_field_name("name").filter(|n| n.kind() == "identifier")?;
            if is_function(node.child_by_field_name("value").map(unwrapped)) {
                item(ItemKind::Function, name)
            } else {
                None
            }
        }
        "public_field_definition" | "field_definition" => {
            let name = node.child_by_field_name("name").or_else(|| node.child_by_field_name("property"))?;
            if is_function(node.child_by_field_name("value")) { item(ItemKind::Function, name) } else { None }
        }
        "pair" => {
            let key = node.child_by_field_name("key").filter(|k| k.kind() == "property_identifier")?;
            if is_function(node.child_by_field_name("value")) { item(ItemKind::Function, key) } else { None }
        }
        // `exports.load = function …`
        "assignment_expression" => {
            let left = node.child_by_field_name("left")?;
            let name = if left.kind() == "member_expression" { left.child_by_field_name("property")? } else { left };
            let is_name = matches!(name.kind(), "identifier" | "property_identifier");
            if is_name && is_function(node.child_by_field_name("right")) {
                item(ItemKind::Function, name)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// The function in `memo(() => …)` and `forwardRef(function …)`, as React's
/// components are often written; else `node` itself.
fn unwrapped(node: Node<'_>) -> Node<'_> {
    if node.kind() != "call_expression" {
        return node;
    }
    node.child_by_field_name("arguments").and_then(|a| a.named_child(0)).map_or(node, unwrapped)
}
