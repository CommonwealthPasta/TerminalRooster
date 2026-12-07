//! What a language server says of something in a file, shown in a card
//! over the text: its type, as code, and its documentation.
//!
//! Servers write that as Markdown. Only what they use of it is read: code
//! between fences, rules, and prose, whose marks are taken off.

use iced::widget::{Column, column, container, text};
use iced::{Element, Length};

use crate::app::Message;
use crate::theme::{self, MONO, TEXT};
use crate::ui;

/// How wide the card is, and how tall it gets before it scrolls.
const WIDTH: f32 = 560.0;
const MAX_HEIGHT: f32 = 340.0;

/// A part of what a server said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    /// Code, as written.
    Code(String),
    /// A paragraph.
    Text(String),
    /// A line across.
    Rule,
}

/// What `markdown` holds, in order.
pub fn blocks(markdown: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut code: Option<Vec<&str>> = None;
    let mut prose: Vec<String> = Vec::new();
    let end_prose = |prose: &mut Vec<String>, out: &mut Vec<Block>| {
        if !prose.is_empty() {
            out.push(Block::Text(std::mem::take(prose).join(" ")));
        }
    };
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            match code.take() {
                // The end of a fence.
                Some(lines) => out.push(Block::Code(lines.join("\n"))),
                None => {
                    end_prose(&mut prose, &mut out);
                    code = Some(Vec::new());
                }
            }
        } else if let Some(lines) = &mut code {
            lines.push(line);
        } else if trimmed.is_empty() {
            end_prose(&mut prose, &mut out);
        } else if trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-' || c == '*' || c == '_') {
            end_prose(&mut prose, &mut out);
            out.push(Block::Rule);
        } else if trimmed.starts_with('#') || trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            // A heading or an item of a list: a line of its own.
            end_prose(&mut prose, &mut out);
            out.push(Block::Text(plain(trimmed)));
        } else {
            prose.push(plain(trimmed));
        }
    }
    // A fence left open still holds code.
    if let Some(lines) = code {
        out.push(Block::Code(lines.join("\n")));
    }
    end_prose(&mut prose, &mut out);
    // A rule says nothing first, last, or after another.
    out.dedup_by(|a, b| *a == Block::Rule && *b == Block::Rule);
    while out.first() == Some(&Block::Rule) {
        out.remove(0);
    }
    while out.last() == Some(&Block::Rule) {
        out.pop();
    }
    out
}

/// A line of prose without Markdown's marks: `# `, `**`, backticks, and the
/// address of a link.
fn plain(line: &str) -> String {
    let line = line.trim_start_matches('#').trim_start();
    let line =
        line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).map_or(line.to_owned(), |item| format!("• {item}"));
    let mut out = String::with_capacity(line.len());
    let mut rest = line.as_str();
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        match c {
            // An escaped mark is the mark itself.
            '\\' if after.starts_with(|next: char| next.is_ascii_punctuation()) => {
                out.push_str(&after[..1]);
                rest = &after[1..];
                continue;
            }
            '`' => {}
            '*' if after.starts_with('*') => {
                rest = &after[1..];
                continue;
            }
            // `[text](address)` is its text.
            '[' => {
                let link = after.split_once("](").and_then(|(text, more)| Some((text, &more[address_end(more)?..])));
                if let Some((text, more)) = link.filter(|(text, _)| !text.contains('[')) {
                    out.push_str(&text.replace('`', ""));
                    rest = more;
                    continue;
                }
                out.push(c);
            }
            other => out.push(other),
        }
        rest = after;
    }
    out
}

/// Where what follows a link's address starts, in what follows its `(`:
/// past the `)` that closes it, which isn't one inside the address.
fn address_end(after: &str) -> Option<usize> {
    let mut depth = 1;
    for (at, c) in after.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(at + 1);
        }
    }
    None
}

/// The card: each part under the last.
pub fn card<'a>(markdown: &str) -> Element<'a, Message> {
    let parts = blocks(markdown).into_iter().map(|block| -> Element<'a, Message> {
        match block {
            Block::Code(code) => text(code).font(MONO).size(12.5).into(),
            Block::Text(prose) => text(prose).size(TEXT).into(),
            Block::Rule => ui::divider(),
        }
    });
    let body = Column::with_children(parts).spacing(8).padding([10, 12]).width(Length::Fill);
    container(column![ui::scroll(body)]).width(WIDTH).max_height(MAX_HEIGHT).style(theme::menu).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(s: &str) -> Block {
        Block::Code(s.into())
    }

    fn prose(s: &str) -> Block {
        Block::Text(s.into())
    }

    #[test]
    fn what_rust_analyzer_says_is_read() {
        let said = "```rust\ndemo::shapes::Circle\n```\n\n```rust\npub fn new(radius: f64) -> Circle\n```\n\n---\n\nA circle of the\ngiven radius.\n\n# Examples\n\nSee [`Shape`](https://example.com/a_(b)) and `area`.";
        assert_eq!(
            blocks(said),
            [
                code("demo::shapes::Circle"),
                code("pub fn new(radius: f64) -> Circle"),
                Block::Rule,
                prose("A circle of the given radius."),
                prose("Examples"),
                prose("See Shape and area."),
            ]
        );
    }

    #[test]
    fn prose_loses_its_marks_and_code_keeps_its_own() {
        assert_eq!(plain("**Note**: a\\_b is `x * y`"), "Note: a_b is x * y");
        assert_eq!(plain("## Panics"), "Panics");
        assert_eq!(plain("- first"), "• first");
        assert_eq!(plain("an [array] of [links](to/it)"), "an [array] of links");
        // In a fence nothing is touched, blank lines and indent included.
        assert_eq!(blocks("```\nfn a() {\n\n    **b**\n}\n```"), [code("fn a() {\n\n    **b**\n}")]);
        assert_eq!(blocks("```ts\nlet x"), [code("let x")], "a fence never closed");
        assert_eq!(blocks("plain words"), [prose("plain words")]);
        assert_eq!(blocks(""), []);
        assert_eq!(blocks("---\n\ntext\n\n---\n***\n"), [prose("text")], "rules at the ends say nothing");
        assert_eq!(blocks("a\n- one\n- two\nb"), [prose("a"), prose("• one"), prose("• two"), prose("b")]);
    }
}
