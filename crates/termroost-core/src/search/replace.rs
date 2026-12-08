//! Replacing what a search found, in the files on disk.
//!
//! Only the matches that were listed are replaced, where they were listed:
//! each is matched again in the file as it is now, and a file in which one
//! no longer matches is left alone, as it changed since it was searched.
//! Everything else in a file stays as it is, byte for byte.
//!
//! What replaces a pattern's match can use its groups: `$1`, `${name}`,
//! `$&` for all of it (`$$` is a dollar sign), and `\n` and `\t`.

use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::engine::{Hit, Matcher, bom_len, line_around, read_exact};

/// What matches are replaced with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replacement {
    pub text: String,
    /// Written in capitals, or with a first capital, where the match is.
    pub preserve_case: bool,
}

/// Why a file is left alone when a match is no longer where it was.
const CHANGED: &str = "it changed since it was searched";

impl Matcher {
    /// What replaces the match at `range` of `text`, a file's; `None` when
    /// that is no longer a match.
    pub fn replacing(&self, text: &str, range: &Range<usize>, with: &Replacement) -> Option<String> {
        let skip = bom_len(text);
        let inside = skip <= range.start && range.start <= range.end && range.end <= text.len();
        if !inside || !text.is_char_boundary(range.start) || !text.is_char_boundary(range.end) {
            return None;
        }
        // Matched as it was found: in its line, or in the whole text.
        let (start, hay) = if self.whole { (skip, &text[skip..]) } else { line_around(text, range.start) };
        self.replacing_in(hay, &((range.start - start)..(range.end - start)), with)
    }

    /// What replaces the match at `span` of `hay`, if that is one.
    fn replacing_in(&self, hay: &str, span: &Range<usize>, with: &Replacement) -> Option<String> {
        if span.start > hay.len() {
            return None;
        }
        let groups = self.re.captures_at(hay, span.start)?;
        let all = groups.get(0)?;
        if all.range() != *span {
            return None;
        }
        let new = if self.pattern { expand(&groups, &with.text) } else { with.text.clone() };
        Some(if with.preserve_case { like_case(all.as_str(), &new) } else { new })
    }

    /// What replaces `hit`'s match, as far as its line as listed tells:
    /// else what was typed, a pattern's groups not filled in.
    pub fn shown_replacement(&self, hit: &Hit, with: &Replacement) -> String {
        self.replacing_in(&hit.preview, &hit.span, with).unwrap_or_else(|| with.text.clone())
    }
}

/// `template` with the groups of a pattern's match filled in.
fn expand(groups: &regex::Captures<'_>, template: &str) -> String {
    let group = |n: usize| groups.get(n).map_or("", |m| m.as_str());
    let digit = |c: char| c.to_digit(10).map(|d| d as usize);
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(at) = rest.find(['$', '\\']) {
        out.push_str(&rest[..at]);
        let sign = rest.as_bytes()[at];
        let tail = &rest[at + 1..];
        let mut next = tail.chars();
        // How much of `tail` belongs to the sign.
        let taken = match (sign, next.next()) {
            (b'\\', Some('n')) => {
                out.push('\n');
                1
            }
            (b'\\', Some('t')) => {
                out.push('\t');
                1
            }
            (b'\\', Some('\\')) => {
                out.push('\\');
                1
            }
            (b'$', Some('$')) => {
                out.push('$');
                1
            }
            (b'$', Some('&')) => {
                out.push_str(group(0));
                1
            }
            (b'$', Some('{')) if tail.contains('}') => {
                let close = tail.find('}').unwrap_or(tail.len());
                let name = &tail[1..close];
                let named = || groups.name(name).map_or("", |m| m.as_str());
                out.push_str(name.parse().map_or_else(|_| named(), group));
                close + 1
            }
            (b'$', Some(c)) if c.is_ascii_digit() => {
                let n = digit(c).unwrap_or(0);
                // A second digit is part of the number only if there are
                // that many groups: `$10` is group 1 and a 0 otherwise.
                match next.next().and_then(digit).map(|d| n * 10 + d).filter(|two| *two < groups.len()) {
                    Some(two) => {
                        out.push_str(group(two));
                        2
                    }
                    None => {
                        out.push_str(group(n));
                        1
                    }
                }
            }
            // A sign by itself.
            _ => {
                out.push(sign as char);
                0
            }
        };
        rest = &tail[taken..];
    }
    out.push_str(rest);
    out
}

/// `text` written as `of` is: all in capitals, all in small letters, or
/// with a first capital. As typed when `of` is none of these.
fn like_case(of: &str, text: &str) -> String {
    // The letters that have a case: most scripts have none to keep.
    let mut letters = of.chars().filter(|c| c.is_uppercase() || c.is_lowercase()).peekable();
    let Some(first) = letters.peek().copied() else { return text.to_owned() };
    let (capitals, small) = letters.fold((true, true), |(u, l), c| (u && c.is_uppercase(), l && c.is_lowercase()));
    if capitals {
        text.to_uppercase()
    } else if small {
        text.to_lowercase()
    } else if first.is_uppercase() {
        let mut chars = text.chars();
        chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
    } else {
        text.to_owned()
    }
}

/// `text` with the matches at `replace` replaced, and the hits at `keep` as
/// they are in it then. Both lists are in the order of the text.
pub fn apply(
    text: &str,
    matcher: &Matcher,
    with: &Replacement,
    replace: &[Range<usize>],
    keep: &[Range<usize>],
) -> Result<(String, Vec<Hit>), String> {
    let mut out = String::with_capacity(text.len());
    // Where each replaced match ended, and how much longer the text is from
    // there on.
    let mut shifts: Vec<(usize, isize)> = Vec::with_capacity(replace.len());
    let (mut at, mut longer) = (0, 0isize);
    for range in replace {
        if range.start < at {
            return Err(CHANGED.into());
        }
        let new = matcher.replacing(text, range, with).ok_or(CHANGED)?;
        out.push_str(&text[at..range.start]);
        out.push_str(&new);
        at = range.end;
        longer += new.len() as isize - range.len() as isize;
        shifts.push((range.end, longer));
    }
    out.push_str(&text[at..]);

    let skip = bom_len(&out);
    let mut kept = Vec::with_capacity(keep.len());
    // Lines are counted from one hit to the next.
    let (mut line_no, mut counted) = (0, skip);
    for range in keep {
        // What ended before it moved it; what reaches into it replaced it.
        let before = shifts.partition_point(|(end, _)| *end <= range.start);
        let reached = replace.get(before).is_some_and(|next| next.start < range.end);
        let moved = before.checked_sub(1).map_or(0, |i| shifts[i].1);
        let start = range.start.checked_add_signed(moved).filter(|s| *s >= counted && out.is_char_boundary(*s));
        let end = range.end.checked_add_signed(moved).filter(|e| *e <= out.len() && out.is_char_boundary(*e));
        let (Some(start), Some(end)) = (start, end) else { continue };
        if reached || start > end {
            continue;
        }
        line_no += out[counted..start].bytes().filter(|b| *b == b'\n').count();
        counted = start;
        kept.push(Hit::at(&out, start..end, line_no));
    }
    Ok((out, kept))
}

/// Replaces the matches at `replace` in the file at `path`, and says where
/// the hits at `keep` are in it then. Why not, if not: nothing is written
/// then.
pub fn replace_in_file(
    path: &Path,
    matcher: &Matcher,
    with: &Replacement,
    replace: &[Range<usize>],
    keep: &[Range<usize>],
) -> Result<Vec<Hit>, String> {
    let text = read_exact(path)?;
    let (new, kept) = apply(&text, matcher, with, replace, keep)?;
    std::fs::write(path, new).map_err(|e| e.to_string())?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::super::engine::Query;
    use super::*;

    fn query(text: &str) -> Query {
        Query { text: text.into(), ..Query::default() }
    }

    fn pattern(text: &str) -> Query {
        Query { regex: true, match_case: true, ..query(text) }
    }

    fn with(text: &str) -> Replacement {
        Replacement { text: text.into(), preserve_case: false }
    }

    /// `text` with everything `query` finds in it replaced.
    fn replaced(query: &Query, text: &str, with: &Replacement) -> String {
        let matcher = Matcher::new(query).unwrap();
        let ranges: Vec<_> = matcher.find(text, usize::MAX).into_iter().map(|h| h.range).collect();
        apply(text, &matcher, with, &ranges, &[]).unwrap().0
    }

    #[test]
    fn text_replaces_text_as_typed() {
        assert_eq!(replaced(&query("cat"), "Cat cat\nconcat", &with("dog")), "dog dog\ncondog");
        assert_eq!(replaced(&query("a.b"), "a.b axb", &with("$1 \\n $&")), "$1 \\n $& axb", "not a pattern's");
        assert_eq!(replaced(&query("x"), "x", &with("")), "");
        assert_eq!(replaced(&query("é"), "café é", &with("e")), "cafe e");
    }

    #[test]
    fn a_pattern_fills_in_its_groups() {
        let swap = pattern(r"(\w+)=(\w+)");
        assert_eq!(replaced(&swap, "a=1, b=2", &with("$2=$1")), "1=a, 2=b");
        assert_eq!(replaced(&swap, "a=1", &with("[$&] [$0] $$1 ${2}x $3 $")), "[a=1] [a=1] $1 1x  $");
        assert_eq!(replaced(&swap, "a=1", &with(r"$1\n\t$2 \\n \d")), "a\n\t1 \\n \\d");
        assert_eq!(replaced(&swap, "a=1", &with("$10 ${unclosed")), "a0 ${unclosed", "group 1, then a 0");
        let named = pattern(r"(?P<key>\w+): (?P<value>\w+)");
        assert_eq!(replaced(&named, "id: 7", &with("${value} <- ${key}${none}")), "7 <- id");
        let many = pattern("(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)");
        assert_eq!(replaced(&many, "abcdefghijk", &with("$11$1$01")), "kaa", "two digits when there is such a group");
        // What the match is next to still counts.
        assert_eq!(replaced(&pattern(r"\bcat\b"), "cat concat", &with("dog")), "dog concat");
        assert_eq!(replaced(&pattern("^"), "a\nb", &with("// ")), "// a\n// b", "a match of nothing");
    }

    #[test]
    fn matches_across_lines_are_replaced_whole() {
        assert_eq!(replaced(&pattern(r"\{\n\s*\}"), "a {\r\n  }\nb {\n}", &with("{}")), "a {}\nb {}");
        assert_eq!(replaced(&pattern(r"(a)\n(b)"), "a\nb", &with("$2\\n$1")), "b\na");
        // A file's line breaks are not what is not a line break.
        assert_eq!(replaced(&pattern(r"foo[^\n]*"), "foo bar\r\nbaz\r\n", &with("X")), "X\r\nbaz\r\n");
        assert_eq!(replaced(&pattern("$"), "a\nb\n", &with(";")), "a;\nb;\n", "nothing after the last one");
    }

    #[test]
    fn the_case_of_what_was_matched_can_be_kept() {
        let keep = Replacement { text: "newName".into(), preserve_case: true };
        assert_eq!(replaced(&query("old"), "old Old OLD oLd", &keep), "newname NewName NEWNAME newName");
        assert_eq!(like_case("Été", "élan"), "Élan");
        assert_eq!(like_case("123", "aB"), "aB", "nothing to go by");
        assert_eq!(like_case("X", ""), "");
        assert_eq!(like_case("MAX_SIZE", "min_len"), "MIN_LEN");
        assert_eq!(like_case("設定", "Settings"), "Settings", "letters without a case");
        assert_eq!(like_case("設定ID", "key"), "KEY", "those with one are gone by");
    }

    #[test]
    fn only_the_matches_listed_are_replaced_and_the_rest_follow() {
        let text = "\u{feff}one two\r\ntwo two\r\nlast two";
        let matcher = Matcher::new(&query("two")).unwrap();
        let hits = matcher.find(text, usize::MAX);
        let ranges: Vec<_> = hits.iter().map(|h| h.range.clone()).collect();
        assert_eq!(ranges.len(), 4);

        let (new, kept) = apply(text, &matcher, &with("three\nfour"), &ranges[1..2], &ranges).unwrap();
        assert_eq!(new, "\u{feff}one two\r\nthree\nfour two\r\nlast two", "the rest byte for byte");
        // The one replaced is no longer listed; those after it moved.
        let now: Vec<_> = kept.iter().map(|h| (h.line, h.column, &new[h.range.clone()])).collect();
        assert_eq!(now, [(0, 4, "two"), (2, 5, "two"), (3, 5, "two")]);
        assert_eq!(kept[1].preview, "four two");
        assert_eq!(kept, matcher.find(&new, usize::MAX), "as a new search finds them");

        let (new, kept) = apply(text, &matcher, &with(""), &ranges, &ranges).unwrap();
        assert_eq!(new, "\u{feff}one \r\n \r\nlast ");
        assert!(kept.is_empty());
    }

    #[test]
    fn a_text_that_changed_is_left_alone() {
        let matcher = Matcher::new(&query("two")).unwrap();
        let two = 4..7;
        let ranges = [two];
        let changed = |text: &str| apply(text, &matcher, &with("2"), &ranges, &[]).unwrap_err();
        assert_eq!(apply("one two", &matcher, &with("2"), &ranges, &[]).unwrap().0, "one 2");
        assert_eq!(changed("one, two"), CHANGED, "it moved");
        assert_eq!(changed("one"), CHANGED, "it is gone");
        assert_eq!(changed("oné two"), CHANGED, "not even a character there");
        assert_eq!(apply("one twoo", &matcher, &with("2"), &ranges, &[]).unwrap().0, "one 2o", "still one there");
        // In the wrong order, or one over the other.
        assert!(apply("two two", &matcher, &with("2"), &[4..7, 0..3], &[]).is_err());
        let word = Matcher::new(&Query { whole_word: true, ..query("two") }).unwrap();
        assert!(apply("one twoo", &word, &with("2"), &ranges, &[]).is_err(), "no longer a whole word");
    }

    #[test]
    fn a_listed_line_shows_what_it_becomes() {
        let swap = Matcher::new(&pattern(r"(\w+)=(\w+)")).unwrap();
        let hit = &swap.find("    let a=1;", 1)[0];
        assert_eq!(swap.shown_replacement(hit, &with("$2=$1")), "1=a");
        let text = Matcher::new(&query("a=1")).unwrap();
        assert_eq!(text.shown_replacement(hit, &with("$2=$1")), "$2=$1");
        // A tab is listed as the file has it, so it matches there too.
        let columns = Matcher::new(&pattern(r"(\w+)\t(\w+)")).unwrap();
        assert_eq!(columns.shown_replacement(&columns.find("\tkey\tvalue", 1)[0], &with("$2-$1")), "value-key");
        // A match the line as listed doesn't hold whole: as typed.
        let across = Matcher::new(&pattern(r"(a)\n(b)")).unwrap();
        assert_eq!(across.shown_replacement(&across.find("a\nb", 1)[0], &with("$2$1")), "$2$1");
    }

    #[test]
    fn a_file_is_written_only_when_all_its_matches_are_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "one two\r\n").unwrap();
        let matcher = Matcher::new(&query("two")).unwrap();
        let ranges: Vec<_> = matcher.find("one two\r\n", 9).into_iter().map(|h| h.range).collect();

        assert_eq!(replace_in_file(&file, &matcher, &with("2"), &ranges, &ranges), Ok(Vec::new()));
        assert_eq!(std::fs::read(&file).unwrap(), b"one 2\r\n");
        assert_eq!(replace_in_file(&file, &matcher, &with("3"), &ranges, &[]), Err(CHANGED.into()), "replaced already");
        assert_eq!(std::fs::read(&file).unwrap(), b"one 2\r\n");

        std::fs::write(&file, b"caf\xe9 two").unwrap();
        let two = 5..8;
        assert!(replace_in_file(&file, &matcher, &with("2"), &[two], &[]).unwrap_err().contains("UTF-8"));
        assert_eq!(std::fs::read(&file).unwrap(), b"caf\xe9 two");
        assert!(replace_in_file(&dir.path().join("gone"), &matcher, &with("2"), &ranges, &[]).is_err());
    }
}
