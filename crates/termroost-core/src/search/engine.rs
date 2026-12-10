//! Finding text in the files of a folder: what the search dialog runs, on a
//! thread.
//!
//! A file is read whole and matched a line at a time, so a match stays on
//! its line, unless the pattern itself asks for a line break (`\n`): then
//! the text is matched whole.
//!
//! What git ignores is left out unless asked for (as git reads its rules:
//! only inside a repository), and so are `.git`, binary files and links.
//! Which files are searched can be narrowed with patterns written the way
//! `.gitignore` writes them: `*.rs`, `docs` (anywhere), `./build` (at the
//! top).

use std::ffi::OsStr;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ignore::WalkBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// The most matches a search lists: more are seldom read, and each takes
/// memory.
pub const MAX_HITS: usize = 10_000;
/// Larger files are not searched: they are read whole.
const MAX_FILE: u64 = 32 * 1024 * 1024;
/// How much of a file's start is looked at for NUL bytes, as git does to
/// spot binaries.
const BINARY_PROBE: usize = 8000;
/// The most characters of a line shown before a match.
const LEAD: usize = 40;
/// The most characters of a line shown.
const MAX_PREVIEW: usize = 240;
/// How long matches gather before they are passed on.
const FLUSH: Duration = Duration::from_millis(40);
/// What holds a version control system's own files: folders, and the file
/// a linked git worktree has in place of one.
const SKIPPED: [&str; 3] = [".git", ".svn", ".hg"];
const BOM: char = '\u{feff}';

/// What is searched for, and in which files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    pub text: String,
    /// `text` is a regular expression, not the text itself.
    pub regex: bool,
    pub match_case: bool,
    /// Only where it is not part of a longer word.
    pub whole_word: bool,
    /// Only files these patterns name, if any (separated by commas).
    pub include: String,
    /// Not the files and folders these patterns name.
    pub exclude: String,
    /// Also what git ignores.
    pub ignored_too: bool,
}

/// A query's text, ready to match.
#[derive(Clone, Debug)]
pub struct Matcher {
    pub(super) re: Regex,
    /// Matches may run over line breaks: a file's text is matched whole.
    pub(super) whole: bool,
    /// The query is a pattern: what replaces a match can use its groups.
    pub(super) pattern: bool,
    /// A file without a match in its whole text has none on a line either,
    /// which is quicker to find out.
    prefilter: bool,
}

/// What a pattern asks for that changes how a file is matched.
#[derive(Debug, Default, PartialEq, Eq)]
struct Pattern {
    /// The pattern, with each `\n` outside a class as `\r?\n`, so it finds
    /// the line breaks of Windows files too, and with `\r` beside each `\n`
    /// in a class of what it does not name.
    text: String,
    /// It names a line break, or lets `.` match one.
    line_break: bool,
    /// It can tell the start or end of a text from that of a line (`\A`,
    /// `\z`, or flags of its own).
    tells_text_from_line: bool,
}

fn read_pattern(pattern: &str) -> Pattern {
    let mut out = Pattern { text: String::with_capacity(pattern.len()), ..Pattern::default() };
    // The classes (`[…]`) the pattern is in, innermost last: whether each
    // is of what it does not name (`[^…]`).
    let mut classes: Vec<bool> = Vec::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        out.text.push(c);
        match c {
            '\\' => {
                let Some(next) = chars.next() else { break };
                match (next, classes.last()) {
                    ('n', None) => {
                        out.line_break = true;
                        out.text.pop();
                        out.text.push_str(r"\r?\n");
                        continue;
                    }
                    ('n', Some(false)) => out.line_break = true,
                    // "Not a line break" stays on its line, which is matched
                    // by itself; nor is it the other half of a Windows one.
                    ('n', Some(true)) => out.text.push_str(r"r\"),
                    ('A' | 'z', None) => out.tells_text_from_line = true,
                    _ => {}
                }
                out.text.push(next);
            }
            '[' => {
                let negated = chars.next_if_eq(&'^');
                classes.push(negated.is_some());
                out.text.extend(negated);
                // A `]` right after `[` or `[^` is a character of the class.
                out.text.extend(chars.next_if_eq(&']'));
            }
            ']' => {
                classes.pop();
            }
            '(' if classes.is_empty() && chars.peek() == Some(&'?') => {
                out.text.extend(chars.next());
                // Flags (`(?i)`, `(?s-m:…)`) rather than a group's name.
                if !matches!(chars.peek(), Some(':' | 'P' | '<')) {
                    out.tells_text_from_line = true;
                    let flags: String = chars.clone().take_while(|c| !matches!(c, ')' | ':')).collect();
                    out.line_break |= flags.split('-').next().is_some_and(|on| on.contains('s'));
                }
            }
            _ => {}
        }
    }
    out
}

/// `pattern` (made of `query`'s text), to match only where it is not part
/// of a longer word.
fn whole_word(query: &Query, pattern: &str) -> String {
    if query.regex {
        return format!(r"\b(?:{pattern})\b");
    }
    // An end of the text that is not a letter is no part of a word, whatever
    // is next to it: `f(` is a whole word in `x.f(1)`.
    let letter = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let start = if letter(query.text.chars().next()) { r"\b{start-half}" } else { "" };
    let end = if letter(query.text.chars().next_back()) { r"\b{end-half}" } else { "" };
    format!("{start}(?:{pattern}){end}")
}

/// The last line of what the regex crate says of a pattern, which names the
/// problem (the lines before it draw the pattern with a pointer).
fn why(e: &regex::Error) -> String {
    let said = e.to_string();
    let line = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("not a pattern").trim();
    line.strip_prefix("error: ").unwrap_or(line).to_owned()
}

/// A regular expression that matches `text` and nothing else.
pub fn literal(text: &str) -> String {
    regex::escape(text)
}

impl Matcher {
    /// Why not, if `query`'s text is a pattern that can't be read.
    pub fn new(query: &Query) -> Result<Matcher, String> {
        let read = if query.regex {
            read_pattern(&query.text)
        } else {
            Pattern { text: regex::escape(&query.text), ..Pattern::default() }
        };
        let pattern = if query.whole_word { whole_word(query, &read.text) } else { read.text };
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!query.match_case)
            // `^` and `$` are a line's, also when the text is matched whole.
            .multi_line(true)
            .crlf(true)
            .build()
            .map_err(|e| why(&e))?;
        Ok(Matcher { re, whole: read.line_break, pattern: query.regex, prefilter: !read.tells_text_from_line })
    }

    /// The matches in `text`, a file's, from its start: at most `max`.
    pub fn find(&self, text: &str, max: usize) -> Vec<Hit> {
        let skip = bom_len(text);
        let body = &text[skip..];
        let mut hits = Vec::new();
        if max == 0 {
            return hits;
        }
        if self.whole {
            // Lines are counted from one match to the next.
            let (mut line_no, mut counted) = (0, 0);
            for m in self.re.find_iter(body) {
                // Not a match of nothing where no line is (see below).
                if m.is_empty() && m.start() == body.len() && (body.is_empty() || body.ends_with('\n')) {
                    break;
                }
                line_no += newlines(&body[counted..m.start()]);
                counted = m.start();
                hits.push(Hit::at(text, (m.start() + skip)..(m.end() + skip), line_no));
                if hits.len() == max {
                    break;
                }
            }
            return hits;
        }
        if self.prefilter && !self.re.is_match(body) {
            return hits;
        }
        let mut start = skip;
        let mut lines = body.split('\n').enumerate().peekable();
        while let Some((line_no, raw)) = lines.next() {
            // What follows the last line break is a line only if something
            // is there: `$` matches two times in `a\nb\n`, and an empty
            // file has no line.
            if raw.is_empty() && lines.peek().is_none() {
                break;
            }
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            for m in self.re.find_iter(line) {
                hits.push(Hit::on_line(line_no, line, start, (start + m.start())..(start + m.end())));
                if hits.len() == max {
                    return hits;
                }
            }
            start += raw.len() + 1;
        }
        hits
    }
}

/// How many bytes of `text` its byte order mark takes.
pub(super) fn bom_len(text: &str) -> usize {
    if text.starts_with(BOM) { BOM.len_utf8() } else { 0 }
}

fn newlines(text: &str) -> usize {
    text.bytes().filter(|b| *b == b'\n').count()
}

/// The line of `text` that byte `at` is on: where it starts, and its text
/// without its line break.
pub(super) fn line_around(text: &str, at: usize) -> (usize, &str) {
    let skip = bom_len(text);
    let start = text[skip..at].rfind('\n').map_or(skip, |i| skip + i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let line = &text[start..end];
    (start, line.strip_suffix('\r').unwrap_or(line))
}

/// One match in a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    /// Where it is in the file's text, in bytes.
    pub range: Range<usize>,
    /// The line it starts on, from 0.
    pub line: u32,
    /// How many characters of that line come before it.
    pub column: u32,
    /// That line, without the white space it starts with, and cut short
    /// around the match if it is long.
    pub preview: String,
    /// Where the match is in `preview`, as far as it is on that line.
    pub span: Range<usize>,
}

impl Hit {
    /// The match at `range` of a file's text, which starts on `line` (the
    /// line `line_no`, from 0, which starts at byte `start` of the text).
    fn on_line(line_no: usize, line: &str, start: usize, range: Range<usize>) -> Hit {
        // A match that goes on past its line, or starts in its line break.
        let on_line = |at: usize| at.saturating_sub(start).min(line.len());
        let span = on_line(range.start)..on_line(range.end);
        let column = line[..span.start].chars().count() as u32;
        let (preview, span) = preview(line, span);
        Hit { range, line: line_no as u32, column, preview, span }
    }

    /// The match at `range` of `text`, which starts on line `line_no`.
    pub(super) fn at(text: &str, range: Range<usize>, line_no: usize) -> Hit {
        let (start, line) = line_around(text, range.start);
        Hit::on_line(line_no, line, start, range)
    }
}

/// `line` as a search lists it, and where `span` of it is then: without
/// its indent, with at most [`LEAD`] characters before the match and
/// [`MAX_PREVIEW`] in all, an ellipsis where it was cut.
fn preview(line: &str, span: Range<usize>) -> (String, Range<usize>) {
    let indent = (line.len() - line.trim_start().len()).min(span.start);
    let before = &line[indent..span.start];
    // Where the last `LEAD` characters before the match start.
    let lead = before.char_indices().rev().nth(LEAD - 1).map(|(i, _)| indent + i);
    let from = lead.filter(|i| *i > indent).unwrap_or(indent);
    let to = line[from..].char_indices().nth(MAX_PREVIEW).map_or(line.len(), |(i, _)| from + i);
    let mut out = String::with_capacity(to - from + 6);
    if from > indent {
        out.push('…');
    }
    let shift = out.len();
    out.push_str(&line[from..to]);
    if to < line.len() {
        out.push('…');
    }
    let shown = |at: usize| at.clamp(from, to) - from + shift;
    (out, shown(span.start)..shown(span.end))
}

/// The most characters of a line shown around a match's own.
const MAX_CONTEXT: usize = 400;
/// A match this many characters into its line is out of sight: the lines
/// around it are then shown from further in, with this many characters
/// before the match.
const COLUMNS_SHOWN: usize = 70;
const COLUMNS_BEFORE: usize = 30;

/// The lines of a file around a match.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    /// The number of the first line, from 0.
    pub first: usize,
    pub lines: Vec<ContextLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextLine {
    /// The line, from as far in as the others, and cut short if it is long.
    pub text: String,
    /// What matches in it.
    pub marks: Vec<Range<usize>>,
}

impl Matcher {
    /// Line `line` of `text` (from 0) and up to `around` lines before and
    /// after it, with what matches in them. When the match at character
    /// `column` of that line is far into it, the lines are given from
    /// further in, so that it is in view.
    pub fn context(&self, text: &str, line: usize, column: usize, around: usize) -> Context {
        let body = &text[bom_len(text)..];
        let first = line.saturating_sub(around);
        let lines = body.split('\n').skip(first).take(line - first + around + 1);
        let mut lines: Vec<ContextLine> = lines
            .map(|l| ContextLine { text: l.strip_suffix('\r').unwrap_or(l).to_owned(), marks: Vec::new() })
            .collect();
        if self.whole {
            // Matched together, as the file is; each match is marked on the
            // lines it is on.
            let joined = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
            let matches: Vec<Range<usize>> = self.re.find_iter(&joined).map(|m| m.range()).collect();
            let mut start = 0;
            for line in &mut lines {
                let end = start + line.text.len();
                let on_line = matches.iter().filter(|m| m.start < end && m.end > start);
                line.marks = on_line.map(|m| m.start.max(start) - start..m.end.min(end) - start).collect();
                start = end + 1;
            }
        } else {
            for line in &mut lines {
                line.marks = self.re.find_iter(&line.text).map(|m| m.range()).filter(|m| !m.is_empty()).collect();
            }
        }
        let skipped = if column > COLUMNS_SHOWN { column - COLUMNS_BEFORE } else { 0 };
        for line in &mut lines {
            let text = line.text.as_str();
            let from = match skipped {
                0 => 0,
                skipped => text.char_indices().nth(skipped).map_or(text.len(), |(i, _)| i),
            };
            let to = text[from..].char_indices().nth(MAX_CONTEXT).map_or(text.len(), |(i, _)| from + i);
            if from == 0 && to == text.len() {
                continue;
            }
            let cut = to < text.len();
            line.marks.retain_mut(|m| {
                *m = m.start.clamp(from, to) - from..m.end.clamp(from, to) - from;
                m.start < m.end
            });
            line.text = text[from..to].to_owned();
            if cut {
                line.text.push('…');
            }
        }
        Context { first, lines }
    }
}

/// The lines around line `line` of the file at `path`, as it is now (see
/// [`Matcher::context`]).
pub fn read_context(
    path: &Path,
    matcher: &Matcher,
    line: usize,
    column: usize,
    around: usize,
) -> Result<Context, String> {
    let (text, _) = read(path).ok_or("It can't be read any more.")?;
    Ok(matcher.context(&text, line, column, around))
}

/// The matches in one file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
    /// The file is UTF-8, so what was matched is what is in it, byte for
    /// byte, and can be replaced.
    pub exact: bool,
}

/// How a search ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    /// How many files were searched.
    pub files: usize,
    /// It stopped at [`MAX_HITS`] matches: there may be more.
    pub capped: bool,
}

/// News of a search.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// More files with matches, in the order they are listed in.
    Found(Vec<FileHits>),
    /// It is over (not sent when it was stopped).
    Done(Summary),
}

/// Which files a search reads, besides git's rules.
#[derive(Clone, Debug)]
pub struct Filters {
    root: PathBuf,
    include: Option<Gitignore>,
    exclude: Option<Gitignore>,
}

/// The pieces of a list separated by commas. A comma between braces
/// (`*.{rs,toml}`) or in a class (`[,]`) is part of its piece.
fn pieces(list: &str) -> Vec<&str> {
    let (mut pieces, mut start) = (Vec::new(), 0);
    let (mut braces, mut class) = (0usize, false);
    let mut chars = list.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            // A class only if it is closed; what it starts with is its own,
            // also a `]`.
            '[' if !class && list[i + 1..].contains(']') => {
                class = true;
                chars.next_if(|(_, c)| matches!(c, '!' | '^'));
                chars.next_if(|(_, c)| *c == ']');
            }
            ']' => class = false,
            '{' if !class => braces += 1,
            '}' if !class => braces = braces.saturating_sub(1),
            ',' if !class && braces == 0 => {
                pieces.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    pieces.push(&list[start..]);
    pieces
}

/// The patterns of a list separated by commas, as git's rules write them.
fn patterns(list: &str) -> impl Iterator<Item = String> + '_ {
    pieces(list).into_iter().map(str::trim).filter(|p| !p.is_empty()).map(|p| {
        // Typed as Windows writes paths.
        let p = if cfg!(windows) { p.replace('\\', "/") } else { p.to_owned() };
        let (not, p) = match p.strip_prefix('!') {
            Some(rest) => ("!", rest),
            None => ("", p.as_str()),
        };
        // `./src` is the one at the top, which git's rules write `/src`.
        match p.strip_prefix("./") {
            Some(rest) => format!("{not}/{rest}"),
            None => format!("{not}{p}"),
        }
    })
}

impl Filters {
    /// For a search of `root`. Why not, if a pattern can't be read.
    pub fn new(root: &Path, include: &str, exclude: &str) -> Result<Filters, String> {
        let rules = |list: &str| -> Result<Option<Gitignore>, String> {
            // Without what every such error starts with.
            let why = |e: ignore::Error| e.to_string().trim_start_matches("error parsing glob ").to_owned();
            let mut builder = GitignoreBuilder::new(root);
            builder.case_insensitive(true).map_err(why)?;
            let mut any = false;
            for pattern in patterns(list) {
                builder.add_line(None, &pattern).map_err(why)?;
                any = true;
            }
            if !any {
                return Ok(None);
            }
            builder.build().map(Some).map_err(why)
        };
        Ok(Filters { root: root.to_path_buf(), include: rules(include)?, exclude: rules(exclude)? })
    }

    /// `path` as the patterns see it: from the folder searched.
    fn inside<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.strip_prefix(&self.root).ok().filter(|rel| !rel.as_os_str().is_empty())
    }

    /// The file or folder at `path` is left out. Folders are asked about on
    /// the way down, so what is in a folder left out is never asked about.
    fn excludes(&self, path: &Path, is_dir: bool) -> bool {
        match (&self.exclude, self.inside(path)) {
            (Some(rules), Some(rel)) => rules.matched(rel, is_dir).is_ignore(),
            _ => false,
        }
    }

    /// The file at `path` is one to search: it is named, or a folder it is
    /// in is, or nothing is named at all.
    fn includes(&self, path: &Path) -> bool {
        match (&self.include, self.inside(path)) {
            (Some(rules), Some(rel)) => rules.matched_path_or_any_parents(rel, false).is_ignore(),
            _ => true,
        }
    }
}

/// Names in order, ignoring case as the Files tab does. (Files and folders
/// are not told apart here: that would take a look at each.)
fn by_name(a: &OsStr, b: &OsStr) -> std::cmp::Ordering {
    let (a, b) = (a.to_string_lossy(), b.to_string_lossy());
    let folded = |s: &str| s.chars().flat_map(char::to_lowercase).collect::<String>();
    folded(&a).cmp(&folded(&b)).then_with(|| a.cmp(&b))
}

/// The bytes start with UTF-16's byte order mark.
fn has_utf16_mark(bytes: &[u8]) -> bool {
    matches!(bytes, [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..])
}

/// UTF-16 text with a byte order mark, as some Windows tools write it.
fn utf16(bytes: &[u8]) -> Option<String> {
    let unit: fn([u8; 2]) -> u16 = match bytes {
        [0xFF, 0xFE, ..] => u16::from_le_bytes,
        [0xFE, 0xFF, ..] => u16::from_be_bytes,
        _ => return None,
    };
    let units = bytes[2..].as_chunks::<2>().0.iter().map(|pair| unit(*pair));
    Some(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect())
}

/// A file's bytes as text, and whether that is exactly what the bytes say
/// (UTF-8). `None` for a binary file.
fn decode(bytes: Vec<u8>) -> Option<(String, bool)> {
    // Full of NUL bytes, and text all the same.
    if let Some(text) = utf16(&bytes) {
        return Some((text, false));
    }
    if bytes[..bytes.len().min(BINARY_PROBE)].contains(&0) {
        return None;
    }
    match String::from_utf8(bytes) {
        Ok(text) => Some((text, true)),
        Err(e) => Some((String::from_utf8_lossy(e.as_bytes()).into_owned(), false)),
    }
}

/// The text of the file at `path`, if it is one to search.
fn read(path: &Path) -> Option<(String, bool)> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > MAX_FILE {
        return None;
    }
    // Its start first: a binary file is not read any further.
    let mut bytes = Vec::with_capacity(len as usize);
    file.by_ref().take(BINARY_PROBE as u64).read_to_end(&mut bytes).ok()?;
    if !has_utf16_mark(&bytes) && bytes.contains(&0) {
        return None;
    }
    file.read_to_end(&mut bytes).ok()?;
    decode(bytes)
}

/// The text of the file at `path` exactly as it is stored, to change it;
/// or why it can't be changed.
pub(super) fn read_exact(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_FILE {
        return Err(format!("it is larger than {} MB", MAX_FILE / (1024 * 1024)));
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "it is not UTF-8 text".to_owned())
}

/// Searches the files under `root` for `matcher`'s text, each folder's
/// files and folders by name, passing what it finds to `emit` every few
/// moments. It stops when `cancel` is set, or when `emit` says no.
pub fn run(
    root: &Path,
    query: &Query,
    matcher: &Matcher,
    filters: Filters,
    cancel: &AtomicBool,
    mut emit: impl FnMut(Event) -> bool,
) {
    let filters = Arc::new(filters);
    let rules = !query.ignored_too;
    let mut walk = WalkBuilder::new(root);
    walk.hidden(false)
        .ignore(rules)
        .git_ignore(rules)
        .git_global(rules)
        .git_exclude(rules)
        .parents(rules)
        .sort_by_file_name(by_name);
    let pruning = filters.clone();
    walk.filter_entry(move |entry| {
        let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
        !SKIPPED.iter().any(|name| entry.file_name() == *name) && !pruning.excludes(entry.path(), is_dir)
    });

    let mut summary = Summary::default();
    let mut found = 0;
    let mut batch = Vec::new();
    let mut sent = Instant::now();
    for entry in walk.build() {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        if !batch.is_empty() && sent.elapsed() >= FLUSH {
            if !emit(Event::Found(std::mem::take(&mut batch))) {
                return;
            }
            sent = Instant::now();
        }
        let Ok(entry) = entry else { continue };
        // Not folders, and not links (a link to a folder could go around).
        if !entry.file_type().is_some_and(|t| t.is_file()) || !filters.includes(entry.path()) {
            continue;
        }
        let Some((text, exact)) = read(entry.path()) else { continue };
        summary.files += 1;
        let hits = matcher.find(&text, MAX_HITS - found);
        if hits.is_empty() {
            continue;
        }
        found += hits.len();
        batch.push(FileHits { path: entry.into_path(), hits, exact });
        if found >= MAX_HITS {
            summary.capped = true;
            break;
        }
    }
    if (batch.is_empty() || emit(Event::Found(batch))) && !cancel.load(Ordering::Relaxed) {
        emit(Event::Done(summary));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str) -> Query {
        Query { text: text.into(), ..Query::default() }
    }

    fn pattern(text: &str) -> Query {
        Query { regex: true, ..query(text) }
    }

    /// What `query` matches in `text`: each match's line (from 1) and text.
    fn found<'a>(query: &Query, text: &'a str) -> Vec<(u32, &'a str)> {
        let hits = Matcher::new(query).unwrap().find(text, usize::MAX);
        hits.iter().map(|h| (h.line + 1, &text[h.range.clone()])).collect()
    }

    #[test]
    fn text_is_found_whatever_its_case_unless_asked() {
        let text = "let Total = total(x);\n// TOTAL\n";
        assert_eq!(found(&query("total"), text), [(1, "Total"), (1, "total"), (2, "TOTAL")]);
        let exact = Query { match_case: true, ..query("total") };
        assert_eq!(found(&exact, text), [(1, "total")]);
        assert_eq!(found(&query("a.b(c)"), "a.b(c) aXb(c)"), [(1, "a.b(c)")], "not read as a pattern");
        assert!(found(&query("missing"), text).is_empty());
    }

    #[test]
    fn whole_words_are_not_parts_of_longer_ones() {
        let word = |text: &str| Query { whole_word: true, ..query(text) };
        assert_eq!(found(&word("cat"), "cat concat cat_ cat's (cat)"), [(1, "cat"), (1, "cat"), (1, "cat")]);
        assert_eq!(found(&word("f("), "f(1) self.f(2) elf(3)"), [(1, "f("), (1, "f(")], "ends in a sign");
        assert_eq!(found(&word("->"), "a->b a -> b"), [(1, "->"), (1, "->")], "signs are no part of a word");
        let either = Query { whole_word: true, ..pattern("in|out") };
        assert_eq!(found(&either, "in input out outer"), [(1, "in"), (1, "out")], "the whole pattern");
    }

    #[test]
    fn a_pattern_matches_a_line_at_a_time() {
        assert_eq!(found(&pattern(r"fn \w+"), "fn a() {}\nfn  b\nfn c"), [(1, "fn a"), (3, "fn c")]);
        assert_eq!(found(&pattern(r"a\s+b"), "a  b\na\nb"), [(1, "a  b")], "white space is not a line break");
        assert_eq!(found(&pattern(r"[^;]+"), "a\nb;c"), [(1, "a"), (2, "b"), (2, "c")]);
        assert_eq!(found(&pattern("^b$"), "a\r\nb\r\nb c\r\n"), [(2, "b")], "each line has a start and an end");
        assert_eq!(found(&pattern(r"\z"), "a\nb"), [(1, ""), (2, "")], "a line is all a pattern sees");
        assert_eq!(found(&pattern(r"(?-m)^b"), "a\nb"), [(2, "b")]);
        assert_eq!(found(&pattern("x*"), "ab").len(), 3, "matches of nothing count");
        // Nothing follows the last line break: no line there to match.
        assert_eq!(found(&pattern("$"), "a\nb\n"), [(1, ""), (2, "")]);
        assert_eq!(found(&pattern("^$"), "a\n\n"), [(2, "")], "an empty line before it is one");
        assert!(found(&pattern("^"), "").is_empty() && found(&pattern("$"), "\u{feff}").is_empty());
        // What is not a line break is not half of one either.
        assert_eq!(found(&pattern(r"a[^\n]*"), "a b\r\na\r\n"), [(1, "a b"), (2, "a")]);
    }

    #[test]
    fn a_pattern_with_a_line_break_matches_across_lines() {
        assert_eq!(found(&pattern(r"a\nb"), "a\nb\na\r\nb\n"), [(1, "a\nb"), (3, "a\r\nb")]);
        assert_eq!(found(&pattern(r"\{\n\s*\}"), "x {\n  }\ny {\n\n}"), [(1, "{\n  }"), (3, "{\n\n}")]);
        assert_eq!(found(&pattern(r"(?s)a.+c"), "a\nb\nc"), [(1, "a\nb\nc")], "the dot was let match one");
        assert_eq!(found(&pattern(r"[\n;]x"), "a;x\nx"), [(1, ";x"), (1, "\nx")], "in a class");
        assert_eq!(found(&pattern(r"\\n"), "a\\n\nb"), [(1, "\\n")], "a backslash and an n");
        assert_eq!(found(&pattern(r"\n*$"), "a\n"), [(1, "\n")], "nothing after the last line break");
        assert_eq!(found(&pattern(r"a\n[^\n]*"), "a\r\nb c\r\nd"), [(1, "a\r\nb c")], "up to the line break");
        // The match is listed by its first line.
        let hits = Matcher::new(&pattern(r"b\nc")).unwrap().find("a\n  b\nc", 9);
        assert_eq!((hits[0].line, hits[0].column, hits[0].preview.as_str(), hits[0].span.clone()), (1, 2, "b", 0..1));
    }

    #[test]
    fn patterns_are_read_for_what_they_ask() {
        let read = |p: &str| {
            let read = read_pattern(p);
            (read.text, read.line_break, read.tells_text_from_line)
        };
        assert_eq!(read(r"a\nb"), (r"a\r?\nb".into(), true, false));
        assert_eq!(read(r"[a\n]\n"), (r"[a\n]\r?\n".into(), true, false), "a class keeps its own");
        assert_eq!(read(r"[]\n]"), (r"[]\n]".into(), true, false), "a ] that opens a class is in it");
        assert_eq!(read(r"[^\n]*"), (r"[^\r\n]*".into(), false, false), "what is not a line break is on a line");
        assert_eq!(read(r"a\n[^;\n]"), (r"a\r?\n[^;\r\n]".into(), true, false));
        assert_eq!(read(r"[^a[\n]]"), (r"[^a[\n]]".into(), true, false), "the class it is in counts");
        assert_eq!(read(r"\\n\."), (r"\\n\.".into(), false, false));
        assert_eq!(read(r"\Afoo(?:a|b)(?P<n>x)(?<m>y)"), (r"\Afoo(?:a|b)(?P<n>x)(?<m>y)".into(), false, true));
        assert_eq!(read(r"(a)\z"), (r"(a)\z".into(), false, true));
        assert_eq!(read(r"(?i)a"), (r"(?i)a".into(), false, true));
        assert_eq!(read(r"(?is)a"), (r"(?is)a".into(), true, true));
        assert_eq!(read(r"(?i-s:a)"), (r"(?i-s:a)".into(), false, true), "turned off");
        assert_eq!(read(r"\(?s\)[(?s)]"), (r"\(?s\)[(?s)]".into(), false, false), "not flags");
        assert_eq!(read("a\\"), ("a\\".into(), false, false), "left for the regex crate to refuse");
    }

    #[test]
    fn a_bad_pattern_says_why_in_a_line() {
        let why = |p: &str| Matcher::new(&pattern(p)).unwrap_err();
        assert_eq!(why("a("), "unclosed group");
        assert_eq!(why("a)"), "unopened group");
        assert!(!why("[a").contains('\n'));
        assert!(Matcher::new(&query("a(")).is_ok(), "text is never a bad pattern");
    }

    #[test]
    fn matches_know_their_line_and_column() {
        let text = "one\n\ttwo ünï two\r\nthree";
        let hits = Matcher::new(&query("two")).unwrap().find(text, usize::MAX);
        let at: Vec<_> = hits.iter().map(|h| (h.line, h.column, h.range.clone())).collect();
        assert_eq!(at, [(1, 1, 5..8), (1, 9, 15..18)], "columns count characters, ranges bytes");
        assert_eq!(hits[1].preview, "two ünï two", "without the indent or the line break");
        assert_eq!(&hits[1].preview[hits[1].span.clone()], "two");
        assert_eq!(hits[1].span, 10..13);
        assert_eq!(Matcher::new(&query("o")).unwrap().find(text, 2).len(), 2, "no more than asked for");
    }

    #[test]
    fn a_byte_order_mark_is_not_part_of_the_first_line() {
        let text = "\u{feff}first\nsecond first";
        assert_eq!(found(&pattern("^first"), text), [(1, "first")]);
        let hits = Matcher::new(&query("first")).unwrap().find(text, usize::MAX);
        assert_eq!(hits[0].range, 3..8, "but it is part of the file");
        assert_eq!((hits[0].column, hits[0].preview.as_str()), (0, "first"));
        let across = Matcher::new(&pattern(r"t\ns")).unwrap().find(text, usize::MAX);
        assert_eq!((across[0].range.clone(), across[0].line, across[0].column), (7..10, 0, 4));
        assert_eq!(line_around(text, 5), (3, "first"));
    }

    #[test]
    fn the_lines_around_a_match_are_marked() {
        let text = "\u{feff}zero\r\none x\r\ntwo\r\nthree x x\r\nfour";
        let shown = |query: &Query, line, around| {
            let context = Matcher::new(query).unwrap().context(text, line, 0, around);
            let lines: Vec<String> = context
                .lines
                .iter()
                .map(|l| {
                    let marks: Vec<&str> = l.marks.iter().map(|m| &l.text[m.clone()]).collect();
                    format!("{} {marks:?}", l.text)
                })
                .collect();
            (context.first, lines)
        };
        assert_eq!(
            shown(&query("x"), 3, 1),
            (2, vec!["two []".into(), "three x x [\"x\", \"x\"]".into(), "four []".into()])
        );
        assert_eq!(shown(&query("zero"), 0, 1).1, ["zero [\"zero\"]", "one x []"], "the first line");
        assert_eq!(shown(&query("x"), 9, 2), (7, vec![]), "the file got shorter");
        // A match across lines is marked on each of them.
        let across = shown(&pattern(r"x\ntwo\nth"), 1, 9).1;
        assert_eq!(across[1..4], ["one x [\"x\"]", "two [\"two\"]", "three x x [\"th\"]"]);

        let long = format!("{}x{}x", "a".repeat(MAX_CONTEXT - 1), "b".repeat(9));
        let context = Matcher::new(&query("x")).unwrap().context(&long, 0, 0, 0);
        assert_eq!(context.lines[0].text.chars().count(), MAX_CONTEXT + 1, "cut, with an ellipsis");
        let first = MAX_CONTEXT - 1..MAX_CONTEXT;
        assert_eq!(context.lines[0].marks, [first], "the match past the cut is not marked");

        // A match far into its line: every line is shown from further in.
        let far = format!("{}né x{}\nshort\n{}x", "é".repeat(2000), "b".repeat(500), "c".repeat(1990));
        let context = Matcher::new(&query("x")).unwrap().context(&far, 0, 2003, 2);
        let shown: Vec<(usize, &str)> = context
            .lines
            .iter()
            .map(|l| (l.text.chars().count(), l.marks.first().map_or("", |m| &l.text[m.clone()])))
            .collect();
        assert_eq!(shown, [(MAX_CONTEXT + 1, "x"), (0, ""), (18, "x")]);
        assert!(context.lines[0].text.starts_with(&format!("{}né x", "é".repeat(COLUMNS_BEFORE - 3))));
        assert_eq!(context.lines[0].marks[0].start, 2 * COLUMNS_BEFORE - 2, "bytes from where it is shown");
        let near = Matcher::new(&query("x")).unwrap().context(&far, 2, COLUMNS_SHOWN, 0);
        assert!(near.lines[0].text.starts_with("ccc"), "near enough: from the start");
    }

    #[test]
    fn long_lines_are_cut_around_the_match() {
        let shown = |line: &str, span: Range<usize>| {
            let (preview, at) = preview(line, span);
            let found = preview[at].to_owned();
            (preview, found)
        };
        assert_eq!(shown("    let a = b;", 8..9), ("let a = b;".into(), "a".into()));
        assert_eq!(shown("\tif x {\ty }", 4..5), ("if x {\ty }".into(), "x".into()), "as it is in the file");
        assert_eq!(shown("  x", 1..3), (" x".into(), " x".into()), "white space that was matched stays");

        let long = format!("{}needle{}", "a".repeat(100), "b".repeat(400));
        let (preview, found) = shown(&long, 100..106);
        assert_eq!(found, "needle");
        assert!(preview.starts_with(&format!("…{}needle", "a".repeat(LEAD))), "{preview}");
        assert!(preview.ends_with("b…"));
        assert_eq!(preview.chars().count(), MAX_PREVIEW + 2);

        let exact = format!("{}needle", "é".repeat(LEAD));
        assert_eq!(shown(&exact, 2 * LEAD..2 * LEAD + 6).0, exact, "just short enough: not cut");
        // A match longer than what is shown is marked as far as that goes.
        let wide = "x".repeat(MAX_PREVIEW + 50);
        let (preview, at) = super::preview(&wide, 0..wide.len());
        assert_eq!(at, 0..MAX_PREVIEW);
        assert!(preview.ends_with('…'));
    }

    /// A folder with files in it, as a search finds them.
    struct Tree(tempfile::TempDir);

    impl Tree {
        fn new(files: &[(&str, &str)]) -> Tree {
            let dir = tempfile::tempdir().unwrap();
            for (name, text) in files {
                let path = dir.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            }
            Tree(dir)
        }

        fn events(&self, query: &Query) -> Vec<Event> {
            let mut events = Vec::new();
            let filters = Filters::new(self.0.path(), &query.include, &query.exclude).unwrap();
            let matcher = Matcher::new(query).unwrap();
            run(self.0.path(), query, &matcher, filters, &AtomicBool::new(false), |e| {
                events.push(e);
                true
            });
            events
        }

        /// The files with matches, with how many: `src/a.rs:2`.
        fn search(&self, query: &Query) -> Vec<String> {
            let files = self.events(query).into_iter().flat_map(|e| match e {
                Event::Found(files) => files,
                Event::Done(_) => Vec::new(),
            });
            files
                .map(|f| {
                    let rel = f.path.strip_prefix(self.0.path()).unwrap();
                    let rel: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect();
                    format!("{}:{}", rel.join("/"), f.hits.len())
                })
                .collect()
        }
    }

    #[test]
    fn a_folder_is_searched_by_name() {
        let tree = Tree::new(&[
            ("b.txt", "x x"),
            ("A.txt", "x"),
            ("src/deep/c.rs", "x\nx\nx"),
            ("src/a.rs", "nothing"),
            (".hidden/d", "x"),
            (".git/config", "x"),
            ("bin.dat", "x\0x"),
        ]);
        assert_eq!(tree.search(&query("x")), [".hidden/d:1", "A.txt:1", "b.txt:2", "src/deep/c.rs:3"]);
        let done = tree.events(&query("x")).pop();
        assert_eq!(done, Some(Event::Done(Summary { files: 5, capped: false })), "not .git, nor the binary file");
        assert_eq!(tree.events(&query("no such text")), [Event::Done(Summary { files: 5, capped: false })]);
        // A linked worktree has a file named `.git`.
        let linked = Tree::new(&[(".git", "gitdir: x/.git/worktrees/x"), ("a.txt", "x")]);
        assert_eq!(linked.search(&query("x")), ["a.txt:1"]);
    }

    #[test]
    fn what_git_ignores_is_left_out_unless_asked_for() {
        let tree = Tree::new(&[
            (".git/HEAD", "ref: refs/heads/main"),
            (".gitignore", "target/\n*.log\n"),
            ("src/main.rs", "x"),
            ("src/.gitignore", "gen/\n"),
            ("src/gen/out.rs", "x"),
            ("target/debug/app.d", "x"),
            ("build.log", "x"),
        ]);
        assert_eq!(tree.search(&query("x")), ["src/main.rs:1"]);
        let all = Query { ignored_too: true, ..query("x") };
        assert_eq!(tree.search(&all), ["build.log:1", "src/gen/out.rs:1", "src/main.rs:1", "target/debug/app.d:1"]);
        // Outside a repository the rules don't count, as in git.
        let plain = Tree::new(&[(".gitignore", "*.log\n"), ("build.log", "x")]);
        assert_eq!(plain.search(&query("x")), ["build.log:1"]);
    }

    #[test]
    fn patterns_narrow_the_files_searched() {
        let tree = Tree::new(&[
            ("main.rs", "x"),
            ("notes.md", "x"),
            ("src/lib.rs", "x"),
            ("src/docs/guide.md", "x"),
            ("docs/api.md", "x"),
            ("docs/src/gen.rs", "x"),
        ]);
        let only = |include: &str, exclude: &str| {
            tree.search(&Query { include: include.into(), exclude: exclude.into(), ..query("x") })
        };
        assert_eq!(only("*.rs", ""), ["docs/src/gen.rs:1", "main.rs:1", "src/lib.rs:1"]);
        assert_eq!(only("*.RS", "docs"), ["main.rs:1", "src/lib.rs:1"], "whatever the case; a folder anywhere");
        assert_eq!(only("docs", ""), ["docs/api.md:1", "docs/src/gen.rs:1", "src/docs/guide.md:1"]);
        assert_eq!(only("./docs", ""), ["docs/api.md:1", "docs/src/gen.rs:1"], "the one at the top");
        assert_eq!(only("src/docs, main.rs", ""), ["main.rs:1", "src/docs/guide.md:1"], "a path is from the top");
        assert_eq!(only("", "./src, *.md"), ["docs/src/gen.rs:1", "main.rs:1"]);
        assert_eq!(only("docs/, !*.rs", ""), ["docs/api.md:1", "src/docs/guide.md:1"], "but not these");
        assert_eq!(only(" , ", " ").len(), 6, "nothing named");
        // A comma between braces or in a class is part of its pattern.
        assert_eq!(
            only("*.{rs,toml}, guide.md", ""),
            ["docs/src/gen.rs:1", "main.rs:1", "src/docs/guide.md:1", "src/lib.rs:1"]
        );
        assert_eq!(pieces("a[,]b, c{d,e}f,[!,]g,[]],h[,i"), ["a[,]b", " c{d,e}f", "[!,]g", "[]]", "h[", "i"]);
        assert!(only("nothing-like-this", "").is_empty());
        #[cfg(windows)]
        assert_eq!(only(r"src\docs", ""), ["src/docs/guide.md:1"]);
        let why = Filters::new(tree.0.path(), "*.rs, {a", "").unwrap_err();
        assert!(why.starts_with("'{a': unclosed"), "not a pattern: {why}");
        assert!(Filters::new(tree.0.path(), "", "[z-a]").is_err());
    }

    #[test]
    fn a_search_stops_at_the_most_matches_it_lists() {
        let line = "x ".repeat(100);
        let text = format!("{line}\n").repeat(60);
        let tree = Tree::new(&[("a.txt", text.as_str()), ("b.txt", text.as_str()), ("c.txt", "x")]);
        let events = tree.events(&query("x"));
        let listed: usize = events
            .iter()
            .map(|e| match e {
                Event::Found(files) => files.iter().map(|f| f.hits.len()).sum(),
                Event::Done(_) => 0,
            })
            .sum();
        assert_eq!(listed, MAX_HITS);
        assert_eq!(events.last(), Some(&Event::Done(Summary { files: 2, capped: true })));
    }

    #[test]
    fn a_stopped_search_says_no_more() {
        let tree = Tree::new(&[("a.txt", "x"), ("b.txt", "x")]);
        let q = query("x");
        let run_with = |cancel: bool, takes: bool| {
            let mut events = Vec::new();
            let filters = Filters::new(tree.0.path(), "", "").unwrap();
            run(tree.0.path(), &q, &Matcher::new(&q).unwrap(), filters, &AtomicBool::new(cancel), |e| {
                events.push(e);
                takes
            });
            events
        };
        assert!(run_with(true, true).is_empty());
        assert_eq!(run_with(false, false).len(), 1, "nobody listens: not even that it is over");
        assert_eq!(run_with(false, true).len(), 2);
    }

    #[test]
    fn text_that_is_not_utf8_is_searched_but_not_exact() {
        let dir = tempfile::tempdir().unwrap();
        let utf16: Vec<u8> =
            [0xFF, 0xFE].into_iter().chain("wide x\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        std::fs::write(dir.path().join("wide.txt"), utf16).unwrap();
        std::fs::write(dir.path().join("latin.txt"), b"caf\xe9 x\n").unwrap();
        std::fs::write(dir.path().join("plain.txt"), "plain x\n").unwrap();
        let q = query("x");
        let mut files = Vec::new();
        let filters = Filters::new(dir.path(), "", "").unwrap();
        run(dir.path(), &q, &Matcher::new(&q).unwrap(), filters, &AtomicBool::new(false), |e| {
            if let Event::Found(found) = e {
                files.extend(found);
            }
            true
        });
        let seen: Vec<_> = files.iter().map(|f| (f.hits[0].preview.as_str(), f.exact)).collect();
        assert_eq!(seen, [("caf\u{fffd} x", false), ("plain x", true), ("wide x", false)]);
        assert!(read_exact(&dir.path().join("latin.txt")).unwrap_err().contains("UTF-8"));
        assert_eq!(read_exact(&dir.path().join("plain.txt")).unwrap(), "plain x\n");
    }
}
