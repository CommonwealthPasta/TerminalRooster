//! Terminals that show what an agent's sub-agents do in a folder, instead
//! of running a shell ([`Follow`]).
//!
//! A sub-agent has no terminal to look at: Claude Code runs it in its own
//! process, and offers no way to watch it from another. It does write the
//! sub-agent's conversation down as it goes, in
//! `<claude home>/projects/<folder>/<session>/subagents/agent-<id>.jsonl`.
//! Beside that, `agent-<id>.meta.json` says what the sub-agent is called,
//! and has `finished` while it doesn't work (a finished one can be sent on;
//! seen with 2.1.354). A terminal follows these files.
//!
//! Nothing says which folder a sub-agent works in. It can be another than
//! its agent's without a trace at its start: the agent makes the worktree,
//! opens a session there, and then starts a sub-agent in its own folder,
//! told to work in the other. So a sub-agent is shown once it did something
//! there (see [`transcript::was_there`]), and then from its start.

mod names;
mod page;
mod transcript;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::detect;
use crate::session::TerminalHandle;
use crate::subagents::{find_claude_transcript, millis, read_added};
use names::Names;
use page::Page;
use transcript::Reader;

/// How often the transcripts are looked at.
const TICK: Duration = Duration::from_millis(300);
/// Every how many ticks new sub-agents are looked for, and whether those
/// known still work.
const LIST_TICKS: u32 = 5;
/// A sub-agent whose transcript changed this recently works, whatever is
/// known of its agent: that can go on under another session id (`/clear`).
const FRESH: Duration = Duration::from_secs(60);

/// What a terminal follows: the sub-agents Claude Code runs in a folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    /// Where the sub-agents work: a git worktree.
    pub folder: PathBuf,
    /// The session of the Claude Code that runs them. Those of its other
    /// sessions in the same project are shown too.
    pub session: String,
}

/// A sub-agent a terminal shows (see [`TerminalHandle::following`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Followed {
    /// What the agent called it, in a few words.
    pub name: String,
    pub stage: Stage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Working,
    Finished,
    /// It was stopped, or its agent ended before it was done.
    Stopped,
}

/// How the sub-agents a terminal shows stand, in a few words.
pub fn summary(shown: &[Followed]) -> String {
    let mut working = shown.iter().filter(|f| f.stage == Stage::Working);
    match (working.next(), working.count(), shown.last()) {
        (Some(one), 0, _) => format!("{}: working", one.name),
        (Some(_), more, _) => format!("{} sub-agents working", more + 1),
        (None, _, Some(last)) if last.stage == Stage::Finished => format!("{}: finished", last.name),
        (None, _, Some(last)) => format!("{}: stopped", last.name),
        (None, _, None) => "waiting for a sub-agent".to_owned(),
    }
}

/// Has `terminal`, which runs nothing, show what `follow` says, on a thread
/// of its own, until something is started in it or it is gone.
pub(crate) fn start(follow: Follow, claude_home: PathBuf, terminal: &TerminalHandle) {
    let run = terminal.start_following();
    let weak = terminal.downgrade();
    let pane = terminal.pane();
    let spawned = std::thread::Builder::new().name("terminalrooster-follow".into()).spawn(move || {
        let mut view = View::new(&follow, claude_home);
        loop {
            let Some(terminal) = weak.upgrade() else { return };
            view.look();
            let drawn = view.page.draw(terminal.size().cols as usize);
            if !terminal.show_followed(run, &drawn, view.shown()) {
                return;
            }
            drop(terminal);
            std::thread::sleep(TICK);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(%pane, error = %e, "can't follow sub-agents");
    }
}

/// The sub-agents of one folder, as their transcripts have them.
struct View {
    names: Names,
    session: String,
    home: PathBuf,
    /// When the folder was made: what was written before is of another one
    /// that had its name.
    since: SystemTime,
    /// Claude Code's folder for the project, once found.
    project: Option<PathBuf>,
    known: HashSet<PathBuf>,
    agents: Vec<Agent>,
    ticks: u32,
    page: Page,
}

struct Agent {
    transcript: PathBuf,
    name: String,
    stage: Stage,
    /// It was in the folder, so it is shown.
    shown: bool,
    offset: u64,
    reader: Reader,
}

impl View {
    fn new(follow: &Follow, home: PathBuf) -> View {
        let made = std::fs::metadata(&follow.folder).and_then(|m| m.created());
        View {
            names: Names::new(&follow.folder),
            session: follow.session.clone(),
            home,
            since: made.unwrap_or(SystemTime::UNIX_EPOCH),
            project: None,
            known: HashSet::new(),
            agents: Vec::new(),
            ticks: 0,
            page: Page::default(),
        }
    }

    /// Reads what the sub-agents did since the last look.
    fn look(&mut self) {
        if self.ticks.is_multiple_of(LIST_TICKS) {
            self.list();
            for agent in &mut self.agents {
                agent.stage = stage(&agent.transcript, &self.home);
            }
        }
        self.ticks = self.ticks.wrapping_add(1);
        let mut new = Vec::new();
        for (who, agent) in self.agents.iter_mut().enumerate() {
            agent.read(&self.names, |entry| new.push((who, entry)));
        }
        // Side by side, as it went (each one's own order is kept).
        new.sort_by_key(|(_, entry)| entry.at);
        for (who, entry) in new {
            self.page.add(who, &self.agents[who].name, entry.item);
        }
    }

    /// Looks for transcripts written since the folder was made.
    fn list(&mut self) {
        if self.project.is_none() {
            let session = find_claude_transcript(&self.home, &self.session);
            self.project = session.and_then(|file| Some(file.parent()?.to_path_buf()));
        }
        let Some(project) = &self.project else { return };
        let mut found = Vec::new();
        for session in std::fs::read_dir(project).into_iter().flatten().flatten() {
            for file in std::fs::read_dir(session.path().join("subagents")).into_iter().flatten().flatten() {
                let path = file.path();
                if path.extension().is_none_or(|e| e != "jsonl") || self.known.contains(&path) {
                    continue;
                }
                // (A listing's own times are old while a file is written to.)
                if std::fs::metadata(&path).and_then(|m| m.modified()).is_ok_and(|t| t >= self.since) {
                    found.push(path);
                }
            }
        }
        for path in found {
            tracing::debug!(transcript = %path.display(), "a sub-agent's transcript");
            self.known.insert(path.clone());
            self.agents.push(Agent {
                name: name(&path),
                stage: Stage::Working,
                shown: false,
                offset: 0,
                reader: Reader::default(),
                transcript: path,
            });
        }
    }

    fn shown(&self) -> Vec<Followed> {
        let shown = self.agents.iter().filter(|a| a.shown);
        shown.map(|a| Followed { name: a.name.clone(), stage: a.stage }).collect()
    }
}

impl Agent {
    /// Gives `add` what the sub-agent did since the last time, once it was
    /// in the folder.
    fn read(&mut self, names: &Names, mut add: impl FnMut(transcript::Entry)) {
        if !self.shown {
            let mut there = false;
            let read = read_added(&self.transcript, &mut self.offset, |line| {
                there = there || transcript::was_there(line, names);
            });
            if read.is_err() || !there {
                return;
            }
            self.shown = true;
            self.offset = 0;
        }
        let mut new = Vec::new();
        match read_added(&self.transcript, &mut self.offset, |line| self.reader.read(line, names, &mut new)) {
            Ok(true) => {}
            // Written anew: what it says is shown already, up to here.
            Ok(false) => {
                self.offset = std::fs::metadata(&self.transcript).map(|m| m.len()).unwrap_or_default();
            }
            Err(e) => tracing::debug!(error = %e, "could not read a sub-agent's transcript"),
        }
        new.into_iter().for_each(&mut add);
    }
}

/// What Claude Code keeps on a sub-agent beside its transcript.
fn meta(transcript: &Path) -> Value {
    let file = transcript.with_extension("meta.json");
    std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn name(transcript: &Path) -> String {
    let meta = meta(transcript);
    let said = ["description", "agentType"].iter().filter_map(|key| meta[*key].as_str());
    let mut said = said.map(|s| transcript::clean(s).split_whitespace().collect::<Vec<_>>().join(" "));
    said.find(|s| !s.is_empty()).unwrap_or_else(|| "Sub-agent".to_owned())
}

fn stage(transcript: &Path, claude_home: &Path) -> Stage {
    let meta = meta(transcript);
    if meta["finished"] == true {
        return Stage::Finished;
    }
    if meta["stoppedByUser"] == true || meta["sweptByStop"] == true {
        return Stage::Stopped;
    }
    let Ok(written) = std::fs::metadata(transcript).and_then(|m| m.modified()) else { return Stage::Stopped };
    if written.elapsed().unwrap_or_default() < FRESH {
        return Stage::Working;
    }
    // It may be busy with something long, unless its agent is gone, or
    // started anew since.
    let session = transcript.ancestors().nth(2).and_then(Path::file_name).unwrap_or_default().to_string_lossy();
    let started = detect::claude_session_started(claude_home, &session);
    if started.is_some_and(|started| started <= millis(written)) { Stage::Working } else { Stage::Stopped }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A Claude Code home with a session, and a folder its sub-agents work in.
    struct Setup {
        dir: tempfile::TempDir,
    }

    const SESSION: &str = "0b7e0c4e-1d8f-4a43-9a43-1f0c3f9b2a11";

    impl Setup {
        fn new() -> Setup {
            let dir = tempfile::tempdir().unwrap();
            let setup = Setup { dir };
            std::fs::create_dir(setup.folder()).unwrap();
            std::fs::create_dir_all(setup.subagents()).unwrap();
            std::fs::write(setup.home().join("projects/p").join(format!("{SESSION}.jsonl")), "{}\n").unwrap();
            setup
        }

        fn home(&self) -> PathBuf {
            self.dir.path().join("claude")
        }

        fn folder(&self) -> PathBuf {
            self.dir.path().join("app-fix")
        }

        fn subagents(&self) -> PathBuf {
            self.home().join("projects/p").join(SESSION).join("subagents")
        }

        fn view(&self) -> View {
            View::new(&Follow { folder: self.folder(), session: SESSION.into() }, self.home())
        }

        fn meta(&self, id: &str, meta: Value) {
            std::fs::write(self.subagents().join(format!("agent-{id}.meta.json")), meta.to_string()).unwrap();
        }

        /// Adds to a transcript what a sub-agent said at second `at`, or
        /// (`run`) the command it ran.
        fn write(&self, id: &str, at: u32, text: &str, run: bool) {
            use std::io::Write;
            let part = if run {
                json!({"type": "tool_use", "id": "1", "name": "Bash", "input": {"command": text}})
            } else {
                json!({"type": "text", "text": text})
            };
            let entry = json!({
                "type": "assistant", "cwd": self.dir.path(), "timestamp": format!("2026-12-21T20:03:{at:02}.000Z"),
                "message": {"content": [part]},
            });
            let file = self.subagents().join(format!("agent-{id}.jsonl"));
            let mut file = std::fs::File::options().create(true).append(true).open(file).unwrap();
            writeln!(file, "{entry}").unwrap();
        }
    }

    /// Looks as often as it takes to look for new ones.
    fn look(view: &mut View) -> String {
        (0..LIST_TICKS).for_each(|_| view.look());
        view.page.draw(80)
    }

    fn working(name: &str) -> Followed {
        Followed { name: name.into(), stage: Stage::Working }
    }

    #[test]
    fn sub_agents_show_once_they_work_in_the_folder() {
        let setup = Setup::new();
        let mut view = setup.view();
        assert_eq!((look(&mut view), view.shown()), (String::new(), vec![]));

        // Two start; what they say doesn't tell where they work.
        setup.meta("a", json!({"description": "Fix the login"}));
        setup.write("a", 1, "Let me look", false);
        setup.meta("b", json!({"description": "Something else"}));
        setup.write("b", 1, "Elsewhere", false);
        assert_eq!((look(&mut view), view.shown()), (String::new(), vec![]));

        // One goes there: it shows from its start.
        setup.write("a", 2, &format!("cd {} && ls", setup.folder().display()), true);
        setup.write("b", 2, "ls", true);
        let drawn = look(&mut view);
        assert!(drawn.contains("Fix the login") && drawn.contains("Let me look") && drawn.contains("  ls"), "{drawn}");
        assert!(!drawn.contains("lsewhere"), "{drawn}");
        assert_eq!(view.shown(), [working("Fix the login")]);

        // Then as it goes on, and with others beside it, in order.
        setup.write("b", 5, "ls ../nowhere ./app-fix/src", true);
        setup.write("a", 4, "Found it", false);
        setup.write("a", 6, "Fixed it", false);
        let drawn = look(&mut view);
        let at = |text: &str| drawn.find(text).unwrap_or_else(|| panic!("no {text} in {drawn}"));
        assert!(!drawn.contains("Let me look"), "drawn before");
        assert!(at("Elsewhere") < at("Found it") && at("Found it") < at("ls ../nowhere"));
        assert!(at("ls ../nowhere") < at("Fixed it"));
        assert_eq!(view.shown(), [working("Fix the login"), working("Something else")]);

        setup.meta("a", json!({"description": "Fix the login", "finished": true}));
        setup.meta("b", json!({"description": "Something else", "stoppedByUser": true}));
        look(&mut view);
        let stages: Vec<Stage> = view.shown().iter().map(|f| f.stage).collect();
        assert_eq!(stages, [Stage::Finished, Stage::Stopped]);
    }

    #[test]
    fn those_of_an_earlier_folder_of_that_name_stay_away() {
        let setup = Setup::new();
        setup.write("old", 1, &format!("ls {}", setup.folder().display()), true);
        let mut view = setup.view();
        view.since = SystemTime::now() + Duration::from_secs(60);
        assert_eq!((look(&mut view), view.shown()), (String::new(), vec![]));
        view.since = SystemTime::UNIX_EPOCH;
        assert!(look(&mut view).contains("Bash"));
        assert_eq!(view.shown(), [working("Sub-agent")], "nothing says what it is called");
    }

    #[test]
    fn one_whose_agent_is_gone_no_longer_works() {
        let setup = Setup::new();
        setup.write("a", 1, "Hi", false);
        let transcript = setup.subagents().join("agent-a.jsonl");
        assert_eq!(stage(&transcript, &setup.home()), Stage::Working, "it just wrote");
        let quiet = SystemTime::now() - FRESH * 2;
        std::fs::File::options().write(true).open(&transcript).unwrap().set_modified(quiet).unwrap();
        assert_eq!(stage(&transcript, &setup.home()), Stage::Stopped);
        // This process stands in for the agent; it started after that.
        let pid = std::process::id();
        std::fs::create_dir(setup.home().join("sessions")).unwrap();
        let registered = json!({"pid": pid, "sessionId": SESSION});
        std::fs::write(setup.home().join(format!("sessions/{pid}.json")), registered.to_string()).unwrap();
        assert_eq!(stage(&transcript, &setup.home()), Stage::Stopped);
        let started = detect::claude_session_started(&setup.home(), SESSION).expect("runs");
        assert!(started > millis(quiet) && started <= millis(SystemTime::now()));
        assert_eq!(detect::claude_session_started(&setup.home(), "another"), None);
    }

    #[test]
    fn how_they_stand_in_a_few_words() {
        let one = |name: &str, stage| Followed { name: name.into(), stage };
        assert_eq!(summary(&[]), "waiting for a sub-agent");
        assert_eq!(summary(&[one("Fix", Stage::Finished), one("Review", Stage::Working)]), "Review: working");
        assert_eq!(summary(&[one("Fix", Stage::Working), one("Review", Stage::Working)]), "2 sub-agents working");
        assert_eq!(summary(&[one("Fix", Stage::Stopped), one("Review", Stage::Finished)]), "Review: finished");
        assert_eq!(summary(&[one("Fix", Stage::Stopped)]), "Fix: stopped");
    }
}
