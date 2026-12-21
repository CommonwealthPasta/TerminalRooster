//! The ways a folder is written in what an agent runs.

use std::path::Path;

/// The names of one folder.
pub(super) struct Names {
    /// As [`plain`] writes them: the folder's path, on Windows also as Git
    /// Bash and WSL have it, and where links lead.
    full: Vec<String>,
}

impl Names {
    pub fn new(folder: &Path) -> Names {
        let mut full = Vec::new();
        let mut add = |path: &str| {
            let path = plain(path);
            let path = path.trim_end_matches('/');
            let mut forms = vec![path.to_owned()];
            if cfg!(windows)
                && let Some((drive, rest)) = path.split_once(":/")
            {
                forms.extend([format!("/{drive}/{rest}"), format!("/mnt/{drive}/{rest}")]);
            }
            for form in forms {
                if !full.contains(&form) {
                    full.push(form);
                }
            }
        };
        add(&folder.to_string_lossy());
        if let Ok(real) = folder.canonicalize() {
            add(real.to_string_lossy().trim_start_matches(r"\\?\"));
        }
        Names { full }
    }

    /// Whether `path` is the folder, or in it.
    pub fn hold(&self, path: &str) -> bool {
        let path = plain(path);
        self.full
            .iter()
            .any(|name| path.strip_prefix(name.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('/')))
    }

    /// Whether `text` names the folder, or something in it: a path, or a
    /// command run in `cwd`, which may write it from there.
    pub fn are_in(&self, text: &str, cwd: Option<&Path>) -> bool {
        let text = plain(text);
        if self.full.iter().any(|name| is_named(&text, name, false)) {
            return true;
        }
        let from_cwd = cwd.and_then(|cwd| from(&plain(&cwd.to_string_lossy()), &self.full[0]));
        // (`fix` alone may be any word.)
        from_cwd.is_some_and(|name| {
            name.contains('/') && is_named(&text, &name, true) || is_named(&text, &format!("./{name}"), true)
        })
    }

    /// `command` without the `cd` (or PowerShell `Set-Location`) to the folder
    /// it starts with: a sub-agent whose agent works elsewhere starts each one so.
    pub fn run_there<'a>(&self, command: &'a str) -> &'a str {
        let trimmed = command.trim_start();
        let after_cmd = if let Some(rest) = trimmed.strip_prefix("cd ").or_else(|| trimmed.strip_prefix("CD ")) {
            rest.trim_start().strip_prefix("/d ").or_else(|| rest.trim_start().strip_prefix("/D ")).unwrap_or(rest)
        } else if trimmed.len() > 13
            && trimmed[..12].eq_ignore_ascii_case("set-location")
            && trimmed.as_bytes()[12].is_ascii_whitespace()
        {
            &trimmed[13..]
        } else {
            return command;
        };
        let split = [after_cmd.find("&&").map(|i| (i, 2)), after_cmd.find(';').map(|i| (i, 1))]
            .into_iter()
            .flatten()
            .min_by_key(|(i, _)| *i);
        let Some((at, sep_len)) = split else { return command };
        let path = plain(after_cmd[..at].trim().trim_matches(['"', '\'']));
        if self.full.iter().any(|name| path.trim_end_matches('/') == name) {
            after_cmd[at + sep_len..].trim_start()
        } else {
            command
        }
    }

    /// `path` from the folder, if it is in it.
    pub fn within<'a>(&self, path: &'a str) -> &'a str {
        let written = one_way(path);
        let inside = self.full.iter().find_map(|name| written.strip_prefix(name.as_str())?.strip_prefix('/'));
        // Written one way, it is as long as it was.
        inside.filter(|rest| !rest.is_empty()).map_or(path, |rest| &path[path.len() - rest.len()..])
    }
}

/// `text` with its paths written one way, for comparing; each character
/// keeps its place.
fn one_way(text: &str) -> String {
    if cfg!(windows) { text.replace('\\', "/").to_ascii_lowercase() } else { text.to_owned() }
}

/// [`one_way`], also for paths whose backslashes are escaped (`D:\\work`).
fn plain(text: &str) -> String {
    if cfg!(windows) { one_way(&text.replace(r"\\", r"\")) } else { text.to_owned() }
}

/// How `folder` is written from `cwd`, when it isn't far.
fn from(cwd: &str, folder: &str) -> Option<String> {
    let (cwd, folder): (Vec<&str>, Vec<&str>) = (parts(cwd), parts(folder));
    let shared = cwd.iter().zip(&folder).take_while(|(a, b)| a == b).count();
    let up = cwd.len() - shared;
    if shared == 0 || shared == folder.len() || up > 3 {
        return None;
    }
    Some("../".repeat(up) + &folder[shared..].join("/"))
}

fn parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|part| !part.is_empty()).collect()
}

/// Whether `text` has `name` in it, as a whole: not the start of another
/// name (`app-fix` in `app-fix-2`), nor the end of one. `relative`: nor the
/// end of a longer path.
fn is_named(text: &str, name: &str, relative: bool) -> bool {
    let of_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let mut after = text[at + name.len()..].chars();
        let ends = match after.next() {
            // The end of a sentence, or `app.old`.
            Some('.') => !after.next().is_some_and(of_name),
            Some(c) => !of_name(c),
            None => true,
        };
        ends && !before.is_some_and(|c| of_name(c) || (relative && matches!(c, '.' | '/')))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_known_by_its_names() {
        let (folder, main) =
            if cfg!(windows) { (r"D:\Work\app-fix", r"D:\Work\app") } else { ("/work/app-fix", "/work/app") };
        let names = Names::new(Path::new(folder));
        let main = Some(Path::new(main));
        let named = |text: &str| names.are_in(text, main);
        assert!(named(folder));
        assert!(named(&format!("cd \"{folder}\" && cargo test")));
        assert!(named(&format!("The work is in {folder}.")));
        assert!(!named(&format!("{folder}-2/src")));
        assert!(!named(&format!("{folder}.old")));
        assert!(!named(&format!("{folder}ed")));
        assert!(named("git -C ../app-fix status"));
        assert!(named("ls ./../app-fix/src"));
        assert!(!named("ls ../../app-fix"));
        assert!(!named("ls ../app-fixes"));
        assert!(!named("echo app-fix"));
        if cfg!(windows) {
            assert!(named("cd /d/work/app-fix && ls"));
            assert!(named("ls /mnt/d/work/app-fix"));
            assert!(named(r#"{"path": "d:\\work\\APP-FIX\\src"}"#));
            assert!(named("D:/Work/app-fix/src"));
        }
    }

    #[test]
    fn a_folder_inside_the_other_is_named_from_there() {
        let (folder, main) = if cfg!(windows) { (r"D:\app\trees\fix", r"D:\app") } else { ("/app/trees/fix", "/app") };
        let names = Names::new(Path::new(folder));
        assert!(names.are_in("cd trees/fix && make", Some(Path::new(main))));
        assert!(names.are_in("cd ./trees/fix", Some(Path::new(main))));
        assert!(!names.are_in("cd other/trees/fix", Some(Path::new(main))));
        assert!(!names.are_in("cd trees/fix", None));
        let trees = Path::new(folder).parent();
        assert!(names.are_in("cd ./fix && make", trees) && !names.are_in("make fix", trees));
        // From the folder itself, or from in it, there is no such name.
        assert!(!names.are_in("fix", Some(Path::new(folder))));
    }

    #[test]
    fn paths_read_from_the_folder() {
        let (folder, file, short) = if cfg!(windows) {
            (r"D:\Work\app-fix", r"d:\work\app-fix\src\Größe.rs", r"src\Größe.rs")
        } else {
            ("/work/app-fix", "/work/app-fix/src/Größe.rs", "src/Größe.rs")
        };
        let names = Names::new(Path::new(folder));
        assert!(names.hold(folder) && names.hold(file) && !names.hold(&format!("{folder}-2")));
        assert_eq!(names.within(file), short);
        assert_eq!(names.within(folder), folder);
        assert_eq!(names.within("notes.md"), "notes.md");
        assert_eq!(names.run_there(&format!("cd \"{folder}\" && make && ls")), "make && ls");
        assert_eq!(names.run_there(&format!("cd '{folder}'; make")), "make");
        assert_eq!(names.run_there(&format!("cd /d \"{folder}\" && make")), "make");
        assert_eq!(names.run_there(&format!("Set-Location \"{folder}\"; cargo test")), "cargo test");
        assert_eq!(names.run_there(&format!("set-location '{folder}'; cargo test")), "cargo test");
        for command in [
            "make",
            "cd .. && make",
            &format!("cd {folder}-2 && make"),
            &format!("cd {folder}"),
            &format!("Set-Location {folder}-2; make"),
        ] {
            assert_eq!(names.run_there(command), command);
        }
    }
}
