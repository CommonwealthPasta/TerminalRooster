//! Words of a command line that the shell reads, but for what quotes keep
//! from it: how VS Code's `shell` tasks give their command and arguments.
//!
//! The rules are VS Code's (`_buildShellCommandLine` of its
//! terminalTaskSystem.ts). Which quotes do what differs between shells, so
//! the line is made where the shell is known, with the choices filled in.

use serde::{Deserialize, Serialize};

use super::{cmd_word, powershell_word, sh_word};
use crate::agent::install::Syntax;

/// One word of an [`super::Invocation::Words`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    pub text: String,
    #[serde(default)]
    pub quoting: Quoting,
}

/// What a shell reads in a [`Word`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quoting {
    /// All of it (`*.c`, `$HOME`, `&&`), unless it would fall apart: with a
    /// space outside quotes it is quoted as [`Quoting::Strong`].
    #[default]
    AsNeeded,
    /// Nothing.
    Strong,
    /// Its variables.
    Weak,
    /// All but spaces and quotes, which are escaped.
    Escape,
}

/// The signs a shell quotes with.
struct Signs {
    quotes: &'static [char],
    /// Takes the meaning of the sign after it.
    escape: Option<char>,
    /// What [`Quoting::Escape`] escapes.
    escaped: &'static [char],
}

fn signs(syntax: Syntax) -> Signs {
    match syntax {
        Syntax::Posix => Signs { quotes: &['\'', '"'], escape: Some('\\'), escaped: &[' ', '"', '\''] },
        Syntax::PowerShell => Signs { quotes: &['\'', '"'], escape: Some('`'), escaped: &[' ', '"', '\'', '(', ')'] },
        Syntax::Cmd => Signs { quotes: &['"'], escape: None, escaped: &[] },
    }
}

/// `words` as a line of `syntax`; the first names what runs.
pub(super) fn line(syntax: Syntax, words: &[Word]) -> String {
    let mut parts = Vec::with_capacity(words.len());
    for (i, word) in words.iter().enumerate() {
        let (part, quoted) = one(syntax, word);
        if i == 0 && quoted && syntax == Syntax::PowerShell {
            // Else it is a text, not a command.
            parts.push("&".to_owned());
        }
        // An option left empty (`${input:flag}`) is no argument.
        if !part.is_empty() {
            parts.push(part);
        }
    }
    parts.join(" ")
}

/// A word as it goes in the line, and whether it was quoted for that.
fn one(syntax: Syntax, word: &Word) -> (String, bool) {
    let text = word.text.as_str();
    let signs = signs(syntax);
    match (word.quoting, signs.escape) {
        (Quoting::AsNeeded, _) if !falls_apart(syntax, text) => (text.to_owned(), false),
        (Quoting::AsNeeded | Quoting::Strong, _) => {
            let quote = match syntax {
                Syntax::Posix => sh_word,
                Syntax::PowerShell => powershell_word,
                Syntax::Cmd => cmd_word,
            };
            (quote(text), true)
        }
        (Quoting::Weak, Some(by)) => (format!("\"{}\"", escape(text, by, &['"'])), true),
        // cmd reads variables in its quotes anyway.
        (Quoting::Weak, None) => (cmd_word(text), true),
        (Quoting::Escape, Some(by)) => (escape(text, by, signs.escaped), true),
        // Nothing escapes a space for cmd.
        (Quoting::Escape, None) => (text.to_owned(), false),
    }
}

/// Whether a shell would take `text` for more than one word, or for less
/// than one: it has a space outside quotes, or a quote that nothing ends.
pub(super) fn falls_apart(syntax: Syntax, text: &str) -> bool {
    let signs = signs(syntax);
    let first = text.chars().next().filter(|c| signs.quotes.contains(c));
    if text.chars().count() > 1 && first.is_some() && first == text.chars().last() {
        return false;
    }
    let mut open = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match open {
            Some(quote) => {
                if c == quote {
                    open = None;
                }
            }
            None if Some(c) == signs.escape => {
                chars.next();
            }
            None if signs.quotes.contains(&c) => open = Some(c),
            None if c == ' ' => return true,
            None => {}
        }
    }
    open.is_some()
}

/// `text` with `by` before each of `which` that hasn't one already.
fn escape(text: &str, by: char, which: &[char]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == by {
            out.push(c);
            out.extend(chars.next());
            continue;
        }
        if which.contains(&c) {
            out.push(by);
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Syntax; 3] = [Syntax::Posix, Syntax::PowerShell, Syntax::Cmd];

    /// A line that runs `x` with this one argument, in each shell.
    fn each(text: &str, quoting: Quoting) -> [String; 3] {
        let words = [("x", Quoting::AsNeeded), (text, quoting)].map(|(t, quoting)| Word { text: t.into(), quoting });
        ALL.map(|syntax| line(syntax, &words).strip_prefix("x").unwrap().trim_start().to_owned())
    }

    #[test]
    fn what_holds_together_is_the_shells_to_read() {
        for plain in ["*.c", "$HOME/out", "&&", "'as is'", "\"a b\"", "-DAPP=\"My App\"", "don\"'\"t"] {
            let [posix, powershell, _] = each(plain, Quoting::AsNeeded);
            assert_eq!([posix.as_str(), powershell.as_str()], [plain; 2]);
        }
        assert_eq!(each("-DAPP=\"My App\"", Quoting::AsNeeded)[2], "-DAPP=\"My App\"");
        assert_eq!(each("my app", Quoting::AsNeeded), ["'my app'", "'my app'", "\"my app\""]);
        assert_eq!(each("built by O'Brien", Quoting::AsNeeded)[0], r"'built by O'\''Brien'");
        assert_eq!(each("built by O'Brien", Quoting::AsNeeded)[1], "'built by O''Brien'");
        // A quote that nothing ends would take in the rest of the line.
        assert_eq!(each("O'Brien", Quoting::AsNeeded), [r"'O'\''Brien'", "'O''Brien'", "O'Brien"]);
        assert_eq!(each("", Quoting::AsNeeded), ["", "", ""], "no argument at all");
    }

    #[test]
    fn an_escaped_space_is_no_end_of_a_word() {
        assert_eq!(each(r"my\ file.c", Quoting::AsNeeded)[0], r"my\ file.c");
        assert_eq!(each("my` file.c", Quoting::AsNeeded)[1], "my` file.c");
        // In a Windows path a `\` is only that.
        assert_eq!(each(r"C:\a\ b", Quoting::AsNeeded)[1..], [r"'C:\a\ b'", "\"C:\\a\\ b\""]);
    }

    #[test]
    fn quoting_asked_for_is_the_kind_asked_for() {
        assert_eq!(each("$x", Quoting::Strong), ["'$x'", "'$x'", "\"$x\""]);
        assert_eq!(each("say \"hi\" now", Quoting::Strong)[0], "'say \"hi\" now'");
        assert_eq!(each("say \"hi\" now", Quoting::Strong)[1], "'say \"hi\" now'");
        assert_eq!(each("", Quoting::Strong), ["''", "''", "\"\""]);
        assert_eq!(each("$HOME/My Output", Quoting::Weak), ["\"$HOME/My Output\""; 3]);
        assert_eq!(each("say \"hi\"", Quoting::Weak)[..2], [r#""say \"hi\"""#, "\"say `\"hi`\"\""]);
        assert_eq!(each(r#"say \"hi\""#, Quoting::Weak)[0], r#""say \"hi\"""#, "escaped already");
        assert_eq!(each("a b's $x", Quoting::Escape), [r"a\ b\'s\ $x", "a` b`'s` $x", "a b's $x"]);
    }

    #[test]
    fn a_quoted_command_still_runs() {
        let words = |command: &str| [command, "*.c"].map(|t| Word { text: t.into(), quoting: Quoting::AsNeeded });
        assert_eq!(
            ALL.map(|s| line(s, &words("/my app/cc"))),
            ["'/my app/cc' *.c", "& '/my app/cc' *.c", "\"/my app/cc\" *.c"]
        );
        assert_eq!(ALL.map(|s| line(s, &words("cc"))), ["cc *.c"; 3]);
    }
}
