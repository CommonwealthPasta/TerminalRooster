//! Editors that are apps of their own: which of them are installed, and how
//! each is started on a file at a line. A line of a diff can open in one
//! instead of in the editor files open in (see `git_view`).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use termroost_core::session::shell;

/// An editor that runs in a window of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditorApp {
    #[serde(rename = "vscode")]
    VsCode,
    #[serde(rename = "sublime")]
    Sublime,
    #[serde(rename = "notepad++")]
    NotepadPlusPlus,
    #[serde(rename = "notepad")]
    Notepad,
}

/// Where programs are looked for on a machine.
struct Places<'a> {
    /// `PATH`.
    path: &'a OsStr,
    /// The folder an environment variable names, such as `ProgramFiles`.
    #[cfg_attr(not(windows), allow(dead_code))]
    var: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// Where Windows has a program registered (under `App Paths`), by the
    /// name of its executable.
    #[cfg_attr(not(windows), allow(dead_code))]
    registered: &'a dyn Fn(&str) -> Vec<PathBuf>,
    /// The folders macOS keeps apps in; none elsewhere.
    #[cfg_attr(windows, allow(dead_code))]
    app_folders: &'a [PathBuf],
}

impl EditorApp {
    pub const ALL: [EditorApp; 4] =
        [EditorApp::VsCode, EditorApp::Sublime, EditorApp::NotepadPlusPlus, EditorApp::Notepad];

    pub fn name(self) -> &'static str {
        match self {
            EditorApp::VsCode => "VS Code",
            EditorApp::Sublime => "Sublime Text",
            EditorApp::NotepadPlusPlus => "Notepad++",
            EditorApp::Notepad => "Notepad",
        }
    }

    /// Whether there is one for this system: Notepad++ and Notepad are
    /// Windows programs.
    pub fn for_this_system(self) -> bool {
        cfg!(windows) || matches!(self, EditorApp::VsCode | EditorApp::Sublime)
    }

    /// Whether it goes to the line it is started with. Notepad takes none.
    pub fn goes_to_lines(self) -> bool {
        self != EditorApp::Notepad
    }

    /// The apps installed on this machine.
    pub fn installed() -> Vec<EditorApp> {
        EditorApp::ALL.into_iter().filter(|app| app.find().is_some()).collect()
    }

    /// Its program on this machine, when it is installed.
    fn find(self) -> Option<PathBuf> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let app_folders: Vec<PathBuf> = if cfg!(target_os = "macos") {
            std::iter::once(PathBuf::from("/Applications"))
                .chain(var("HOME").map(|home| home.join("Applications")))
                .collect()
        } else {
            Vec::new()
        };
        self.find_in(&Places { path: &path, var: &var, registered: &registered, app_folders: &app_folders })
    }

    fn find_in(self, places: &Places) -> Option<PathBuf> {
        self.candidates(places).into_iter().find(|p| p.is_file())
    }

    /// Where its program may be, likeliest first: where Windows has it
    /// registered (which follows an installation anywhere), then where its
    /// installer puts it, then `PATH`.
    #[cfg(windows)]
    fn candidates(self, places: &Places) -> Vec<PathBuf> {
        const PROGRAMS: [&str; 3] = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"];
        let under = |vars: &[&str], rel: &str| -> Vec<PathBuf> {
            vars.iter().filter_map(|v| (places.var)(v)).map(|dir| dir.join(rel)).collect()
        };
        let on_path = |name: &str| shell::find_program(name, places.path);
        let mut found = Vec::new();
        match self {
            EditorApp::VsCode => {
                found.extend((places.registered)("Code.exe"));
                found.extend(under(&["LOCALAPPDATA"], r"Programs\Microsoft VS Code\Code.exe"));
                found.extend(under(&PROGRAMS, r"Microsoft VS Code\Code.exe"));
                // What it puts on PATH is its `bin` folder, whose `code.cmd`
                // is a batch file: the program is one folder up.
                let above_bin = std::env::split_paths(places.path)
                    .filter(|dir| dir.is_absolute() && dir.join("code.cmd").is_file())
                    .filter_map(|dir| Some(dir.parent()?.join("Code.exe")));
                found.extend(above_bin);
            }
            EditorApp::Sublime => {
                found.extend((places.registered)("sublime_text.exe"));
                found.extend(under(&PROGRAMS, r"Sublime Text\sublime_text.exe"));
                found.extend(under(&PROGRAMS, r"Sublime Text 3\sublime_text.exe"));
                found.extend(on_path("sublime_text"));
                // `subl.exe`, next to it, is the one made to be given files.
                found = found.into_iter().flat_map(|exe| [exe.with_file_name("subl.exe"), exe]).collect();
                found.extend(on_path("subl"));
            }
            EditorApp::NotepadPlusPlus => {
                found.extend((places.registered)("notepad++.exe"));
                found.extend(under(&PROGRAMS, r"Notepad++\notepad++.exe"));
                found.extend(on_path("notepad++"));
            }
            // Not the one on PATH: a bash may have a `notepad` of its own there.
            EditorApp::Notepad => {
                found.extend(under(&["SystemRoot"], r"System32\notepad.exe"));
                found.extend(under(&["SystemRoot"], "notepad.exe"));
            }
        }
        found
    }

    /// Where its program may be: on `PATH`, or on macOS inside the app.
    #[cfg(not(windows))]
    fn candidates(self, places: &Places) -> Vec<PathBuf> {
        let (name, in_app) = match self {
            EditorApp::VsCode => ("code", "Visual Studio Code.app/Contents/Resources/app/bin/code"),
            EditorApp::Sublime => ("subl", "Sublime Text.app/Contents/SharedSupport/bin/subl"),
            EditorApp::NotepadPlusPlus | EditorApp::Notepad => return Vec::new(),
        };
        let mut found: Vec<PathBuf> = shell::find_program(name, places.path).into_iter().collect();
        found.extend(places.app_folders.iter().map(|folder| folder.join(in_app)));
        found
    }

    /// What it is started with to open `file` at `line` (from 1). VS Code
    /// takes the end of `name:12:7` for a line and a column, so a file
    /// named with `:` and a number at its end opens there without a line.
    fn args(self, file: &Path, line: u32) -> Vec<OsString> {
        let at_line = || {
            let mut arg = file.as_os_str().to_owned();
            arg.push(format!(":{line}"));
            arg
        };
        match self {
            EditorApp::VsCode if ends_in_a_number(file) => vec![file.into()],
            EditorApp::VsCode => vec!["--goto".into(), at_line()],
            EditorApp::Sublime => vec![at_line()],
            EditorApp::NotepadPlusPlus => vec![format!("-n{line}").into(), file.into()],
            EditorApp::Notepad => vec![file.into()],
        }
    }

    /// Opens `file` in it, at `line` (from 1) when it goes to lines. Says
    /// why not when it isn't installed or doesn't start. Looks for the
    /// program first, so call it on a thread.
    pub fn open(self, file: &Path, line: u32) -> Result<(), String> {
        let program = self.find().ok_or_else(|| format!("{} was not found.", self.name()))?;
        // As the system writes it: `\` all through on Windows.
        let file: PathBuf = file.components().collect();
        start(&program, &self.args(&file, line)).map_err(|e| format!("{} did not start: {e}", self.name()))
    }
}

/// Whether `file` ends in `:` and a number, as a line given with it does.
fn ends_in_a_number(file: &Path) -> bool {
    let file = file.to_string_lossy();
    file.rsplit_once(':').is_some_and(|(_, end)| !end.is_empty() && end.bytes().all(|b| b.is_ascii_digit()))
}

/// Where Windows has the program `exe` registered, for the user and for
/// the machine. The path may be written with environment variables.
#[cfg(windows)]
fn registered(exe: &str) -> Vec<PathBuf> {
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
    [windows_registry::CURRENT_USER, windows_registry::LOCAL_MACHINE]
        .into_iter()
        .filter_map(|root| root.open(&key).ok()?.get_string("").ok())
        .map(|path| expand(&path, |name| std::env::var(name).ok()))
        .map(|path| PathBuf::from(path.trim().trim_matches('"')))
        .collect()
}

/// `value` with each `%NAME%` in it replaced by what `var` gives for the
/// name. A name `var` doesn't know stays as it is written.
#[cfg(windows)]
fn expand(value: &str, var: impl Fn(&str) -> Option<String>) -> String {
    let mut expanded = String::new();
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        expanded.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let named = after.find('%').map(|end| (&after[..end], &after[end + 1..]));
        match named.and_then(|(name, tail)| Some((var(name).filter(|_| !name.is_empty())?, tail))) {
            Some((value, tail)) => {
                expanded.push_str(&value);
                rest = tail;
            }
            // Not a name: its end may be where one starts.
            None => {
                expanded.push('%');
                rest = after;
            }
        }
    }
    expanded + rest
}

#[cfg(not(windows))]
fn registered(_exe: &str) -> Vec<PathBuf> {
    Vec::new()
}

/// Starts `program`, which runs on its own: it stays open when Terminal
/// Rooster quits. It starts in its own folder: the folder a program is in
/// can't be removed while it runs, which the file's or Terminal Rooster's
/// (a project's, when it was started from one) may need to be.
fn start(program: &Path, args: &[OsString]) -> std::io::Result<()> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(folder) = program.parent().filter(|folder| folder.is_dir()) {
        command.current_dir(folder);
    }
    // VS Code given this runs a script instead of opening, and what started
    // Terminal Rooster (VS Code itself, say) may have set it.
    command.env_remove("ELECTRON_RUN_AS_NODE");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // No console window for a program that would open one (those with
        // windows of their own ignore it), and out of a job Terminal Rooster
        // may be in, which could end it with us. A job that lets nothing
        // out refuses (access denied).
        command.creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB);
        if let Err(e) = command.spawn() {
            if e.raw_os_error() != Some(5) {
                return Err(e);
            }
            command.creation_flags(CREATE_NO_WINDOW);
            command.spawn()?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::process::CommandExt;
        // Out of Terminal Rooster's process group, so signals to it pass by.
        command.process_group(0);
        let mut child = command.spawn()?;
        // `code` and `subl` hand the file to the app and end: waited for,
        // so that none is left behind as a zombie.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// Reads a saved app. One this build doesn't know (a later build's) reads
/// as none, so that the preferences saved with it are still read.
pub fn known<'de, D: serde::Deserializer<'de>>(saved: D) -> Result<Option<EditorApp>, D::Error> {
    let saved = Option::<serde_json::Value>::deserialize(saved)?;
    Ok(saved.and_then(|app| serde_json::from_value(app).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Prefs;

    #[test]
    fn each_app_is_told_the_line_its_own_way() {
        let file = Path::new("/w/src/main.rs");
        let args = |app: EditorApp| app.args(file, 42);
        let at_line = OsString::from(format!("{}:42", file.display()));
        assert_eq!(args(EditorApp::VsCode), [OsString::from("--goto"), at_line.clone()]);
        assert_eq!(args(EditorApp::Sublime), [at_line]);
        assert_eq!(args(EditorApp::NotepadPlusPlus), [OsString::from("-n42"), file.into()]);
        assert_eq!(args(EditorApp::Notepad), [OsString::from(file)], "it takes no line");
        assert!(!EditorApp::Notepad.goes_to_lines() && EditorApp::NotepadPlusPlus.goes_to_lines());

        // VS Code would take the end of this name for the line.
        let numbered = Path::new("/w/notes/build:2024");
        assert_eq!(EditorApp::VsCode.args(numbered, 7), [OsString::from(numbered)]);
        assert!(!ends_in_a_number(Path::new("/w/a:b.rs")) && !ends_in_a_number(Path::new(r"C:\w\a.rs")));
    }

    #[cfg(windows)]
    #[test]
    fn a_registered_path_written_with_variables_is_expanded() {
        let var = |name: &str| (name == "TOOLS").then(|| r"D:\Tools".to_owned());
        assert_eq!(expand(r"%TOOLS%\Notepad++\notepad++.exe", var), r"D:\Tools\Notepad++\notepad++.exe");
        assert_eq!(expand(r"C:\Program Files\x.exe", var), r"C:\Program Files\x.exe");
        assert_eq!(expand(r"%NONE%\a%TOOLS%", var), r"%NONE%\aD:\Tools", "an unknown name stays");
        assert_eq!(expand("100% %% %", var), "100% %% %");
    }

    #[test]
    fn the_app_saved_is_read_back_and_an_unknown_one_is_none() {
        let prefs = Prefs { diff_editor: Some(EditorApp::NotepadPlusPlus), ..Prefs::default() };
        let saved = serde_json::to_string(&prefs).unwrap();
        assert!(saved.contains(r#""diff_editor":"notepad++""#), "{saved}");
        let read: Prefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(read.diff_editor, Some(EditorApp::NotepadPlusPlus));

        // Saved before there was the setting, and by a build with more apps.
        let read: Prefs = serde_json::from_str(r#"{"font_size":20}"#).unwrap();
        assert_eq!(read.diff_editor, None);
        let read: Prefs = serde_json::from_str(r#"{"diff_editor":"some-later-app","font_size":20}"#).unwrap();
        assert_eq!(read.diff_editor, None);
        assert_eq!(read.font_size, 20.0, "the rest is still read");
    }

    /// An empty file at `path`, standing for a program.
    fn program(path: &Path) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
        path.to_path_buf()
    }

    fn nowhere(_: &str) -> Vec<PathBuf> {
        Vec::new()
    }

    #[cfg(windows)]
    #[test]
    fn apps_are_found_where_their_installers_put_them() {
        let dir = tempfile::tempdir().unwrap();
        let (local, programs) = (dir.path().join("local"), dir.path().join("programs"));
        let var = |name: &str| match name {
            "LOCALAPPDATA" => Some(local.clone()),
            "ProgramFiles" => Some(programs.clone()),
            _ => None,
        };
        let places = Places { path: OsStr::new(""), var: &var, registered: &nowhere, app_folders: &[] };
        for app in EditorApp::ALL {
            assert_eq!(app.find_in(&places), None, "{} isn't installed", app.name());
        }

        let code = program(&local.join(r"Programs\Microsoft VS Code\Code.exe"));
        let npp = program(&programs.join(r"Notepad++\notepad++.exe"));
        let sublime = program(&programs.join(r"Sublime Text\sublime_text.exe"));
        assert_eq!(EditorApp::VsCode.find_in(&places), Some(code));
        assert_eq!(EditorApp::NotepadPlusPlus.find_in(&places), Some(npp));
        assert_eq!(EditorApp::Sublime.find_in(&places), Some(sublime.clone()));
        // The program made to be given files, where there is one.
        let subl = program(&sublime.with_file_name("subl.exe"));
        assert_eq!(EditorApp::Sublime.find_in(&places), Some(subl));
        assert_eq!(EditorApp::Notepad.find_in(&places), None);
    }

    #[cfg(windows)]
    #[test]
    fn an_app_installed_elsewhere_is_found_by_its_registration_or_path() {
        let dir = tempfile::tempdir().unwrap();
        let none = |_: &str| None;
        let npp = program(&dir.path().join(r"tools\npp\notepad++.exe"));
        let gone = dir.path().join(r"old\notepad++.exe");
        let registered = |exe: &str| if exe == "notepad++.exe" { vec![gone.clone(), npp.clone()] } else { Vec::new() };
        let places = Places { path: OsStr::new(""), var: &none, registered: &registered, app_folders: &[] };
        assert_eq!(EditorApp::NotepadPlusPlus.find_in(&places), Some(npp.clone()), "not the one that is gone");
        assert_eq!(EditorApp::VsCode.find_in(&places), None);

        // VS Code puts a batch file on PATH, in `bin` under its program.
        let code = program(&dir.path().join(r"vscode\Code.exe"));
        let bin = program(&dir.path().join(r"vscode\bin\code.cmd")).parent().unwrap().to_path_buf();
        let places = Places { path: bin.as_os_str(), var: &none, registered: &nowhere, app_folders: &[] };
        assert_eq!(EditorApp::VsCode.find_in(&places), Some(code));

        // Windows' own Notepad, whatever is named notepad on PATH.
        let root = dir.path().join("windows");
        let notepad = program(&root.join(r"System32\notepad.exe"));
        let other = program(&dir.path().join(r"bash\notepad.exe")).parent().unwrap().to_path_buf();
        let var = |name: &str| (name == "SystemRoot").then(|| root.clone());
        let places = Places { path: other.as_os_str(), var: &var, registered: &nowhere, app_folders: &[] };
        assert_eq!(EditorApp::Notepad.find_in(&places), Some(notepad));
    }

    #[cfg(not(windows))]
    #[test]
    fn apps_are_found_on_path_or_among_the_apps() {
        let dir = tempfile::tempdir().unwrap();
        let none = |_: &str| None;
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let app_folders = [dir.path().join("Applications")];
        let places = Places { path: bin.as_os_str(), var: &none, registered: &nowhere, app_folders: &app_folders };
        assert_eq!(EditorApp::VsCode.find_in(&places), None);
        // As macOS has them, with nothing on PATH.
        let in_app = app_folders[0].join("Visual Studio Code.app/Contents/Resources/app/bin/code");
        assert_eq!(EditorApp::VsCode.find_in(&places), Some(program(&in_app)));
        let code = program(&bin.join("code"));
        let subl = program(&bin.join("subl"));
        assert_eq!(EditorApp::VsCode.find_in(&places), Some(code), "the one on PATH first");
        assert_eq!(EditorApp::Sublime.find_in(&places), Some(subl));
        // Windows programs.
        program(&bin.join("notepad"));
        assert_eq!(EditorApp::Notepad.find_in(&places), None);
        assert!(!EditorApp::Notepad.for_this_system() && EditorApp::VsCode.for_this_system());
    }
}
