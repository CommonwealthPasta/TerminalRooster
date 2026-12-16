//! Finds parts of the map by name, or by what is said of them.

use std::collections::BTreeSet;

use super::graph::{Graph, Note, Place};
use super::scene::{Part, Sight, name_of, tree_of};

/// How well a word fits a name, the best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// It is the name, or all of it that is after the last `::`.
    Whole = 0,
    /// The name, or the last of it, starts so.
    Start = 1,
    /// A word in the name does (`open` in `show_open_files`).
    Word = 2,
    Inside = 3,
    /// Only the way to it has the word, or what is said of it.
    Around = 8,
}

/// How `word`, in small letters, fits `name`.
fn fit(name: &str, word: &str) -> Option<Fit> {
    let small = name.to_lowercase();
    let last = small.rsplit(['.', ':', '/']).next().unwrap_or_default();
    // A file is also called by its name alone.
    let stem = small.split('.').next().unwrap_or_default();
    if small == word || last == word || stem == word {
        return Some(Fit::Whole);
    }
    if small.starts_with(word) || last.starts_with(word) {
        return Some(Fit::Start);
    }
    let mut inside = false;
    for (at, _) in small.match_indices(word) {
        inside = true;
        // Small letters may take up other room than large ones: only where
        // they don't is the place in the name itself known.
        let before = small[..at].chars().next_back();
        let hump = small.len() == name.len()
            && name.get(at..).and_then(|rest| rest.chars().next()).is_some_and(char::is_uppercase);
        if hump || before.is_some_and(|c| !c.is_alphanumeric()) {
            return Some(Fit::Word);
        }
    }
    inside.then_some(Fit::Inside)
}

/// How `word` fits the path to a file or folder, where it has some of the
/// name at its end and of what that is in (`store/mod.rs`).
fn fit_path(path: &str, word: &str) -> Option<Fit> {
    let name = path.rfind('/')? + 1;
    let reaches = |at: &usize| *at < name && at + word.len() > name;
    let at = path.match_indices(word).map(|(at, _)| at).find(reaches)?;
    let is_whole = at + word.len() == path.len() && (at == 0 || path.as_bytes()[at - 1] == b'/');
    Some(if is_whole { Fit::Whole } else { Fit::Start })
}

impl Sight<'_> {
    /// The parts that `query` finds, those that fit best first: each of its
    /// words is in the part's name, in those of what it is in, or in what
    /// is said of it, and one at least is the part's own. A path finds what
    /// is there, also with a name after `#`.
    pub fn find(&self, query: &str) -> Vec<Part> {
        let words = query.split(|c: char| c.is_whitespace() || c == '#').filter(|word| !word.is_empty());
        let words: Vec<String> = words.map(str::to_lowercase).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let places = self.places();
        let tree = tree_of(&places);
        let mut found: BTreeSet<(usize, usize, Part)> = BTreeSet::new();
        let mut look = |part: Part, name: &str, way: &str, said: &str| {
            let way = way.to_lowercase();
            let is_place = matches!(part, Part::File(_) | Part::Folder(_));
            let by_path = |word: &str| is_place.then(|| fit_path(way.strip_suffix("/src").unwrap_or(&way), word))?;
            let mut own = false;
            let mut sum = 0;
            for word in &words {
                let fit = match fit(name, word).or_else(|| by_path(word)) {
                    Some(fit) => {
                        own = true;
                        fit
                    }
                    None if said.contains(word) => {
                        own = true;
                        Fit::Around
                    }
                    None if way.contains(word) => Fit::Around,
                    None => return,
                };
                sum += fit as usize;
            }
            if own {
                found.insert((sum, name.chars().count(), part));
            }
        };
        let mut folders = BTreeSet::new();
        for place in places.keys() {
            let said = said_of(self.now, place);
            if let Some(name) = place.outside_name() {
                look(Part::Outside((*place).clone()), name, "", &said);
            } else if place.is_top() {
                look(Part::File(place.file.clone()), name_of(&place.file), &place.file, &said);
                // Each part it is in, as the map has them.
                let mut at = tree.down("");
                while let Part::Folder(folder) = tree.part_in(&at, &place.file) {
                    at = folder.to_string();
                    folders.insert(folder);
                }
            } else {
                look(Part::Item((*place).clone()), &place.name, &place.file, &said);
            }
        }
        for folder in folders {
            // `src` says nothing of what is in it.
            let name = name_of(folder.strip_suffix("/src").unwrap_or(&folder)).to_owned();
            let way = folder.to_string();
            look(Part::Folder(folder), &name, &way, "");
        }
        found.into_iter().map(|(_, _, part)| part).collect()
    }
}

/// All that is said of a place, and of what it has to do with others, in
/// small letters.
fn said_of(now: &Graph, place: &Place) -> String {
    let notes = now.notes.get(place).into_iter().flatten();
    // Few are said, so going through them is nothing.
    let of_uses = now.said.iter().filter(|((from, to), _)| from == place || to == place).flat_map(|(_, notes)| notes);
    notes.chain(of_uses).map(|Note { label, .. }| label.to_lowercase()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::super::said::Said;
    use super::super::scene::Options;
    use super::super::scene::tests::{graph, shop};
    use super::*;

    fn found(now: &Graph, query: &str) -> Vec<String> {
        let sight = Sight { now, before: None, options: Options::default() };
        let name = |part: Part| match part {
            Part::Folder(folder) => format!("{folder}/"),
            Part::File(file) => file.to_string(),
            Part::Item(place) | Part::Outside(place) => place.end(),
        };
        sight.find(query).into_iter().map(name).collect()
    }

    #[test]
    fn what_fits_best_comes_first() {
        let now = graph(
            &[
                "src/tabs.rs App::close",
                "src/tabs.rs close_tab",
                "src/tabs.rs App::closeAll",
                "src/tabs.rs enclose",
                "src/tabs.rs unclosed",
                "src/close.rs run",
                "src/tabs.rs is_close",
            ],
            &[],
        );
        assert_eq!(
            found(&now, "Close"),
            [
                "src/close.rs",
                "src/tabs.rs#App::close",
                "src/tabs.rs#close_tab",
                "src/tabs.rs#App::closeAll",
                "src/tabs.rs#is_close",
                "src/tabs.rs#enclose",
                "src/tabs.rs#unclosed",
            ]
        );
        assert!(found(&now, "  ").is_empty() && found(&now, "open").is_empty());
    }

    #[test]
    fn words_may_be_of_what_a_part_is_in() {
        let now = shop();
        assert_eq!(found(&now, "store load"), ["core/src/store/mod.rs#load"]);
        assert_eq!(found(&now, "store"), ["core/src/store/"], "not all that is in it");
        assert_eq!(found(&now, "core"), ["core/src/"]);
        assert_eq!(found(&now, "works"), [] as [&str; 0], "tests aren't shown");
        // Paths, as one copies them or an agent gives them.
        assert_eq!(found(&now, "core/src/store/mod.rs"), ["core/src/store/mod.rs"]);
        assert_eq!(found(&now, "store/mod"), ["core/src/store/mod.rs"]);
        assert_eq!(found(&now, "src/store"), ["core/src/store/"], "not what is in it");
        assert_eq!(found(&now, "store/mod.rs#load"), ["core/src/store/mod.rs#load"]);
    }

    #[test]
    fn what_is_said_is_looked_through_too() {
        let mut now = shop();
        let one = |from: &str, to: Option<&str>, label: &str| Said {
            from: from.into(),
            to: to.map(str::to_owned),
            outside: to.is_some(),
            label: label.into(),
            seen: String::new(),
        };
        now.say(&[
            one("core/src/store/mod.rs#load", Some("Stripe"), "GET /orders"),
            one("app/src/view.rs#draw", None, "Runs each frame"),
        ]);
        assert_eq!(found(&now, "/orders"), ["core/src/store/mod.rs#load", "Stripe"]);
        assert_eq!(found(&now, "stripe"), ["Stripe"]);
        assert_eq!(found(&now, "each frame"), ["app/src/view.rs#draw"]);
    }
}
