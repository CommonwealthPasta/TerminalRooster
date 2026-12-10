//! Finding phrases in what a program prints, as it prints it.
//!
//! The output is the program's bytes, escape sequences and all, cut up as
//! they came. Colors don't count; moving the cursor does, as a line ends
//! there (ConPTY draws by moving it), but moving it forward is a space
//! (ConPTY moves over blanks rather than print them). Runs of spaces count
//! as one, in the output and in the phrases.

/// Phrases to look for, each with what it means.
pub(crate) struct Matcher<K> {
    phrases: Vec<(Vec<u8>, K)>,
    /// The line so far, without escapes, its spaces folded.
    line: Vec<u8>,
    /// Which phrases the line so far had.
    found: Vec<bool>,
    state: State,
    /// The numbers of a control sequence so far, for moving forward.
    params: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Text,
    Escape,
    /// In `ESC [`, up to its final byte.
    Control,
    /// In `ESC ]` (and the like), up to BEL or `ESC \`.
    String,
    StringEscape,
}

/// The longest line kept: more of it can't hold a phrase anyone looks for.
const MAX_LINE: usize = 2048;

impl<K: Copy> Matcher<K> {
    pub fn new(phrases: impl IntoIterator<Item = (String, K)>) -> Self {
        let phrases: Vec<(Vec<u8>, K)> =
            phrases.into_iter().map(|(p, k)| (fold(p.as_bytes()), k)).filter(|(p, _)| !p.is_empty()).collect();
        let found = vec![false; phrases.len()];
        Matcher { phrases, line: Vec::new(), found, state: State::Text, params: Vec::new() }
    }

    /// Takes more output; returns what the phrases it completed mean, in
    /// order. A phrase counts once per line.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<K> {
        let mut out = Vec::new();
        for &b in bytes {
            match self.state {
                State::Text => match b {
                    0x1b => self.state = State::Escape,
                    b'\r' | b'\n' => self.end_line(),
                    b' ' | b'\t' => self.push(b' ', &mut out),
                    0x08 => {
                        self.line.pop();
                    }
                    b if b < 0x20 || b == 0x7f => {}
                    b => self.push(b, &mut out),
                },
                State::Escape => {
                    self.state = match b {
                        b'[' => {
                            self.params.clear();
                            State::Control
                        }
                        b']' | b'P' | b'_' | b'^' | b'X' => State::String,
                        // Two-byte sequences (`ESC 7`, `ESC M`): a line ends
                        // where the cursor moves.
                        _ => {
                            self.end_line();
                            State::Text
                        }
                    }
                }
                State::Control => {
                    if (0x40..=0x7e).contains(&b) {
                        self.state = State::Text;
                        match b {
                            // Colors and erasing leave the line as it is.
                            b'm' | b'K' | b'X' => {}
                            b'C' => self.push(b' ', &mut out),
                            _ => self.end_line(),
                        }
                    } else if self.params.len() < 32 {
                        self.params.push(b);
                    }
                }
                State::String => match b {
                    0x07 => self.state = State::Text,
                    0x1b => self.state = State::StringEscape,
                    _ => {}
                },
                State::StringEscape => self.state = if b == b'\\' { State::Text } else { State::String },
            }
        }
        out
    }

    fn push(&mut self, b: u8, out: &mut Vec<K>) {
        if b == b' ' && self.line.last().is_none_or(|l| *l == b' ') {
            return;
        }
        if self.line.len() >= MAX_LINE {
            return;
        }
        self.line.push(b);
        for (i, (phrase, kind)) in self.phrases.iter().enumerate() {
            if !self.found[i] && self.line.ends_with(phrase) {
                self.found[i] = true;
                out.push(*kind);
            }
        }
    }

    fn end_line(&mut self) {
        self.line.clear();
        self.found.fill(false);
    }
}

/// `bytes` with runs of whitespace as one space, and none at either end.
fn fold(bytes: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for &b in bytes {
        if b.is_ascii_whitespace() {
            if out.last().is_some_and(|l| *l != b' ') {
                out.push(b' ');
            }
        } else {
            out.push(b);
        }
    }
    while out.last() == Some(&b' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matcher() -> Matcher<u8> {
        Matcher::new([
            ("Reloaded ".to_owned(), 1),
            ("Performing hot reload".to_owned(), 2),
            ("key   commands.".to_owned(), 3),
        ])
    }

    #[test]
    fn phrases_are_found_through_colors_and_split_reads() {
        let mut m = matcher();
        assert_eq!(m.feed(b"\x1b[1mPerforming hot "), Vec::<u8>::new());
        assert_eq!(m.feed(b"rel\x1b[0moad...\r\n"), [2]);
        assert_eq!(m.feed(b"\x1b[32mReloaded\x1b[0m 1 of 512 libraries in 345ms.\r\n"), [1]);
    }

    #[test]
    fn a_phrase_counts_once_per_line() {
        let mut m = matcher();
        assert_eq!(m.feed(b"Reloaded Reloaded x"), [1]);
        assert_eq!(m.feed(b"\nReloaded y"), [1]);
    }

    #[test]
    fn spaces_fold_and_forward_moves_are_spaces() {
        let mut m = matcher();
        assert_eq!(m.feed(b"Flutter run key\x1b[3Ccommands.\r\n"), [3]);
        assert_eq!(m.feed(b"Flutter run key \t commands."), [3]);
    }

    #[test]
    fn the_cursor_moving_ends_a_line() {
        let mut m = matcher();
        assert_eq!(m.feed(b"Performing hot\x1b[5;1Hreload"), Vec::<u8>::new());
        // Titles and the like are not text.
        assert_eq!(m.feed(b"\n\x1b]0;Reloaded \x07done"), Vec::<u8>::new());
        assert_eq!(m.feed(b"\n\x1b]0;x\x1b\\Reloaded "), [1]);
    }
}
