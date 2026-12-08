//! Which lines of a file being edited differ from the last commit, for an
//! editor to mark beside them: [`Repo::committed`] reads the file as the
//! commit has it, and [`line_changes`] compares that with the text as it is
//! now (saved or not).

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{Repo, command, spawn_error};
use crate::remote::wire::GitOp;

/// How a line differs from the last commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineChange {
    /// It is new.
    Added,
    /// It stands where other text was.
    Changed,
    /// Lines were removed just above it.
    RemovedAbove,
    /// Lines were removed after it, the last line of the file.
    RemovedBelow,
}

/// A file as the last commit has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Committed {
    /// The commit HEAD was at.
    pub commit: String,
    /// The file's lines there, without their endings; `None` when the commit
    /// doesn't have the file (it is new), or has it as something other than
    /// text.
    pub lines: Option<Vec<String>>,
}

/// Files bigger than this in the commit are not compared.
const MAX_BYTES: usize = 8 * 1024 * 1024;

impl Repo {
    /// The commit HEAD points at, read from the files under `.git`: cheap
    /// enough to look at now and then, to know when [`Repo::committed`] is
    /// out of date. `None` before the first commit.
    pub fn head_id(&self) -> Option<String> {
        if let Some(out) = self.on_host(GitOp::HeadId, |_| None) {
            return out;
        }
        self.head_commit().filter(|id| id.len() >= 40 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// File `path` (anywhere in this working tree) as the commit HEAD is at
    /// has it. `None` outside the working tree or before the first commit.
    pub fn committed(&self, path: &Path) -> Option<Committed> {
        if let Some(out) = self.on_host(GitOp::Committed(path.into()), |_| None) {
            return out;
        }
        let commit = self.head_id()?;
        let inside = path.strip_prefix(&self.worktree).ok()?;
        let inside: Vec<_> = inside.components().map(|c| c.as_os_str().to_string_lossy()).collect();
        // By the commit's id, so a commit made meanwhile can't slip in under
        // the id read above.
        let spec = format!("{commit}:{}", inside.join("/"));
        let out = command(&self.worktree, &["cat-file", "blob", &spec]).output().map_err(spawn_error).ok()?;
        // git fails for a path the commit doesn't have.
        let lines = (out.status.success() && out.stdout.len() <= MAX_BYTES && !out.stdout.contains(&0))
            .then(|| String::from_utf8(out.stdout).ok())
            .flatten()
            .map(|text| split_lines(&text));
        Some(Committed { commit, lines })
    }
}

/// The lines of `text` as an editor counts them: what follows the last
/// line break is a line too, if an empty one.
fn split_lines(text: &str) -> Vec<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned()).collect()
}

/// How long comparing may take before the lines not yet matched count as
/// changed, all of them.
const DEADLINE: Duration = Duration::from_millis(400);
/// How many lines may differ before the same happens: the work, and what
/// is kept to find the way back, grow with the square of it.
const MAX_DIFFERENT: usize = 1000;

/// The lines of `now` (counted from 0) that differ from `base`, in order.
/// Where lines were only removed, the line after them is marked (or the
/// last line, after the end).
pub fn line_changes<A: AsRef<str>, B: AsRef<str>>(base: &[A], now: &[B]) -> Vec<(usize, LineChange)> {
    let same = |a: &A, b: &B| a.as_ref() == b.as_ref();
    let start = base.iter().zip(now).take_while(|(a, b)| same(a, b)).count();
    let end = base[start..].iter().rev().zip(now[start..].iter().rev()).take_while(|(a, b)| same(a, b)).count();
    let (base, now_mid) = (&base[start..base.len() - end], &now[start..now.len() - end]);
    // Lines as numbers, the same number for the same text.
    fn id_of<'a>(ids: &mut HashMap<&'a str, u32>, line: &'a str) -> u32 {
        let next = ids.len() as u32;
        *ids.entry(line).or_insert(next)
    }
    let mut ids = HashMap::new();
    let a: Vec<u32> = base.iter().map(|l| id_of(&mut ids, l.as_ref())).collect();
    let b: Vec<u32> = now_mid.iter().map(|l| id_of(&mut ids, l.as_ref())).collect();
    let mut changes = Vec::new();
    for (old, new) in hunks(&a, &b, Instant::now() + DEADLINE) {
        let new = new.start + start..new.end + start;
        if new.is_empty() {
            if new.start < now.len() {
                changes.push((new.start, LineChange::RemovedAbove));
            } else if let Some(last) = now.len().checked_sub(1) {
                changes.push((last, LineChange::RemovedBelow));
            }
        } else {
            let kind = if old.is_empty() { LineChange::Added } else { LineChange::Changed };
            changes.extend(new.map(|line| (line, kind)));
        }
    }
    changes
}

/// The stretches of `a` and `b` that don't match, in order: each a range of
/// `a` and the range of `b` in its place (either may be empty). Myers'
/// algorithm, which finds the fewest lines to remove and add.
fn hunks(a: &[u32], b: &[u32], deadline: Instant) -> Vec<(Range<usize>, Range<usize>)> {
    let (n, m) = (a.len(), b.len());
    if n == 0 && m == 0 {
        return Vec::new();
    }
    if n == 0 || m == 0 {
        return vec![(0..n, 0..m)];
    }
    let max = (n + m).min(MAX_DIFFERENT);
    // At least as many lines differ as one side is longer than the other.
    if n.abs_diff(m) > max {
        return vec![(0..n, 0..m)];
    }
    // `v[k + max]` is how far along `a` the furthest path on diagonal `k`
    // (x - y) got; `trace[d]` is `v` before step `d`, to find the way back.
    let mut v = vec![0usize; 2 * max + 2];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let at = |k: isize| (k + max as isize) as usize;
    let mut found = None;
    'steps: for d in 0..=max as isize {
        if d % 64 == 0 && Instant::now() > deadline {
            break;
        }
        trace.push(v[at(-d)..=at(d)].to_vec());
        let mut k = -d;
        while k <= d {
            let mut x =
                if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) { v[at(k + 1)] } else { v[at(k - 1)] + 1 };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'steps;
            }
            k += 2;
        }
    }
    let Some(steps) = found else {
        // Too different to say how: all of it changed.
        return vec![(0..n, 0..m)];
    };
    // Back from the end: each step removed a line of `a` or added one of
    // `b`, then followed matching lines.
    let (mut x, mut y) = (n, m);
    let mut edits: Vec<(usize, usize, bool)> = Vec::new();
    for d in (1..=steps).rev() {
        // `trace[d]` holds diagonals -d..=d of `v` as it was before step d.
        let before = &trace[d as usize];
        let get = |k: isize| before[(k + d) as usize];
        let k = x as isize - y as isize;
        let down = k == -d || (k != d && get(k - 1) < get(k + 1));
        let prev_k = if down { k + 1 } else { k - 1 };
        let prev_x = get(prev_k);
        let prev_y = (prev_x as isize - prev_k) as usize;
        // The edit of this step: a line added (down) or removed (right).
        edits.push((prev_x, prev_y, down));
        x = prev_x;
        y = prev_y;
    }
    edits.reverse();
    // Edits that touch make one stretch.
    let mut out: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for (x, y, added) in edits {
        let (old, new) = if added { (x..x, y..y + 1) } else { (x..x + 1, y..y) };
        match out.last_mut() {
            Some((last_old, last_new)) if last_old.end == old.start && last_new.end == new.start => {
                last_old.end = old.end;
                last_new.end = new.end;
            }
            _ => out.push((old, new)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(base: &str, now: &str) -> Vec<(usize, LineChange)> {
        line_changes(&split_lines(base), &split_lines(now))
    }

    use LineChange::{Added, Changed, RemovedAbove, RemovedBelow};

    #[test]
    fn the_same_text_has_no_changes() {
        assert_eq!(changes("a\nb\nc\n", "a\nb\nc\n"), []);
        assert_eq!(changes("", ""), []);
        assert_eq!(changes("a\r\nb\r\n", "a\nb\n"), [], "line endings aren't the lines");
    }

    #[test]
    fn added_changed_and_removed_lines_are_told_apart() {
        assert_eq!(changes("a\nb\nc\n", "a\nb\nnew\nc\n"), [(2, Added)]);
        assert_eq!(changes("a\nb\nc\n", "a\nB\nc\n"), [(1, Changed)]);
        assert_eq!(changes("a\nb\nc\n", "a\nc\n"), [(1, RemovedAbove)]);
        assert_eq!(changes("a\nb\nc\n", "x\ny\nb\nc\n"), [(0, Changed), (1, Changed)], "one line became two");
        assert_eq!(changes("a\nb\nc\n", "b\nc\n"), [(0, RemovedAbove)], "the first line");
        assert_eq!(changes("", "a\nb"), [(0, Changed), (1, Changed)], "an empty line became two");
    }

    #[test]
    fn lines_removed_at_the_end_mark_the_last_line() {
        // The text after the last line break is a line of its own.
        assert_eq!(changes("a\nb\nc", "a"), [(0, RemovedBelow)]);
        assert_eq!(changes("a\nb\n", "a\n"), [(1, RemovedAbove)], "above the empty last line");
    }

    #[test]
    fn several_changes_are_each_found() {
        let base = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
        let now = "one\nTWO\nthree\nfive\nsix\nand a half\nseven\nmore\n";
        assert_eq!(changes(base, now), [(1, Changed), (3, RemovedAbove), (5, Added), (7, Added)]);
    }

    #[test]
    fn lines_moved_show_where_they_went() {
        let base = "a\nb\nc\nd\n";
        let now = "b\nc\nd\na\n";
        assert_eq!(changes(base, now), [(0, RemovedAbove), (3, Added)]);
    }

    #[test]
    fn what_is_too_different_counts_as_changed() {
        let base: Vec<String> = (0..3 * MAX_DIFFERENT).map(|i| format!("old {i}")).collect();
        let now: Vec<String> = (0..10).map(|i| format!("new {i}")).collect();
        let all = line_changes(&base, &now);
        assert_eq!(all.len(), 10);
        assert!(all.iter().all(|(_, change)| *change == Changed));
        // Out of time before the first step: the same.
        assert_eq!(hunks(&[1, 2, 3], &[1, 4, 3], Instant::now() - Duration::from_secs(1)), [(0..3, 0..3)]);
    }

    #[test]
    fn a_file_is_read_as_the_last_commit_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git").arg("-C").arg(&root).args(args).output().is_ok_and(|o| o.status.success())
        };
        if !git(&["init", "-q", "-b", "main"]) {
            return eprintln!("git not available; skipping");
        }
        for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgsign", "false")] {
            assert!(git(&["config", key, value]));
        }
        let repo = Repo::discover(&root).unwrap();
        let file = root.join("src").join("a.txt");
        assert_eq!(repo.committed(&file), None, "no commit yet");

        std::fs::write(&file, "one\r\ntwo\r\n").unwrap();
        assert!(git(&["-c", "core.autocrlf=false", "add", "-A"]) && git(&["commit", "-q", "-m", "first"]));
        let first = repo.committed(&file).unwrap();
        assert_eq!(first.commit, repo.head_id().unwrap());
        assert_eq!(first.lines.as_deref(), Some(&["one".to_owned(), "two".to_owned(), String::new()][..]));

        // Changing the file in the working tree changes nothing of that.
        std::fs::write(&file, "one\n").unwrap();
        assert_eq!(repo.committed(&file), Some(first.clone()));
        let new = root.join("new.txt");
        std::fs::write(&new, "x").unwrap();
        assert_eq!(repo.committed(&new).unwrap().lines, None, "the commit doesn't have it");
        assert_eq!(repo.committed(dir.path()), None, "outside the working tree");

        assert!(git(&["commit", "-q", "-am", "second"]));
        let second = repo.committed(&file).unwrap();
        assert_ne!(second.commit, first.commit);
        assert_eq!(second.lines.as_deref(), Some(&["one".to_owned(), String::new()][..]));
    }
}
