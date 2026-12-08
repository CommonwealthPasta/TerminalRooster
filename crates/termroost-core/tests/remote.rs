//! Projects on a remote host. The host is this computer: the core reaches it
//! by running this test binary as the remote helper (its `remote_entry`
//! test, with `REMOTE_ENV` set) instead of over SSH, and that helper starts
//! terminals' helpers the same way (`host_entry`, with `HOST_ENV` set).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use termroost_core::*;

const REMOTE_ENV: &str = "TERMROOST_TEST_REMOTE";
const HOST_ENV: &str = "TERMROOST_TEST_REMOTE_HOST";
const MCP_ENV: &str = "TERMROOST_TEST_REMOTE_MCP";
const HOST: &str = "testhost";
/// A folder only the host's `PATH` has.
const HOST_PATH: &str = "/only/on/the/host/bin";

#[test]
fn remote_entry() {
    if std::env::var_os(REMOTE_ENV).is_some() {
        let helper = HostCommand {
            program: std::env::current_exe().unwrap(),
            args: ["host_entry", "--exact", "--nocapture", "--test-threads=1"].map(String::from).to_vec(),
            env: vec![(HOST_ENV.to_owned(), "1".to_owned())],
        };
        std::process::exit(remote::serve(helper));
    }
}

#[test]
fn host_entry() {
    if std::env::var_os(HOST_ENV).is_some() {
        std::process::exit(host::serve());
    }
}

/// The MCP server an agent on the host starts.
#[test]
fn mcp_entry() {
    if std::env::var_os(MCP_ENV).is_some() {
        std::process::exit(mcp::serve_stdio(None));
    }
}

/// Where the remote helper keeps its files, in the test's folder.
fn remote_root(dir: &Path) -> PathBuf {
    dir.join("remote-root")
}

fn open(dir: &Path) -> Core {
    let agents = dir.join("agent-homes");
    let daemon = HostCommand {
        program: std::env::current_exe().unwrap(),
        args: ["remote_entry", "--exact", "--nocapture", "--test-threads=1"].map(String::from).to_vec(),
        env: vec![
            (REMOTE_ENV.to_owned(), "1".to_owned()),
            ("TERMINALROOSTER_REMOTE_DIR".to_owned(), remote_root(dir).display().to_string()),
            ("CLAUDE_CONFIG_DIR".to_owned(), agents.join("claude").display().to_string()),
            ("CODEX_HOME".to_owned(), agents.join("codex").display().to_string()),
            ("GROK_HOME".to_owned(), agents.join("grok").display().to_string()),
            // The host's own `PATH`, which its terminals keep.
            ("PATH".to_owned(), format!("{}:{HOST_PATH}", std::env::var("PATH").unwrap_or_default())),
        ],
    };
    Core::open(Config {
        data_dir: Some(dir.join("data")),
        autosave_interval: Duration::from_millis(200),
        agent_homes: AgentHomes {
            claude: agents.join("claude"),
            codex: agents.join("codex"),
            grok: agents.join("grok"),
            antigravity: agents.join("antigravity"),
        },
        remote: remote::Transport::Command(daemon),
        ..Default::default()
    })
    .expect("open core")
}

/// Ends the terminals' helpers a test leaves behind, failed or not.
struct Helpers(PathBuf);

impl Drop for Helpers {
    fn drop(&mut self) {
        let Ok(clients) = std::fs::read_dir(remote_root(&self.0).join("clients")) else { return };
        // clients/<client>/<host>/hosts/<pane>.json
        let hosts = clients.flatten().filter_map(|client| std::fs::read_dir(client.path()).ok()).flatten().flatten();
        for host in hosts {
            let Ok(entries) = std::fs::read_dir(host.path().join("hosts")) else { continue };
            for entry in entries.flatten() {
                let Ok(info) = std::fs::read(entry.path()) else { continue };
                let pid = serde_json::from_slice::<serde_json::Value>(&info).ok().and_then(|v| v["pid"].as_u64());
                let Some(pid) = pid.map(|pid| pid.to_string()) else { continue };
                // With their programs: on Windows those don't end with them.
                #[cfg(windows)]
                let _ = std::process::Command::new("taskkill").args(["/F", "/T", "/PID", &pid]).output();
                #[cfg(unix)]
                let _ = std::process::Command::new("kill").args(["-9", &pid]).output();
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn pump(core: &mut Core) -> Vec<Event> {
    let events = core.events();
    let mut seen = Vec::new();
    while let Ok(e) = events.try_recv() {
        core.apply_event(&e);
        seen.push(e);
    }
    seen
}

fn screen_text(core: &Core, pane: PaneId) -> String {
    core.terminal(pane).map(|h| h.with_content(|c| c.text())).unwrap_or_default()
}

fn wait_for_text(core: &mut Core, pane: PaneId, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        pump(core);
        let text = screen_text(core, pane);
        if text.contains(needle) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {needle:?} on the screen:\n{text}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn wait_until(core: &mut Core, what: &str, mut done: impl FnMut(&mut Core) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(core) {
        pump(core);
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A remote project in `work`, with `sh` as its shell; its first terminal.
fn remote_project(core: &mut Core, work: &Path) -> (ProjectId, PaneId) {
    let project = match core
        .dispatch(Command::CreateProject {
            name: "remote".into(),
            working_dir: work.to_path_buf(),
            shell: Some("sh".into()),
            host: Some(HOST.into()),
        })
        .unwrap()
    {
        Outcome::Project(p) => p,
        other => panic!("{other:?}"),
    };
    let pane = *core.state().panes.keys().next().unwrap();
    (project, pane)
}

/// The home folder, as the helper finds it.
fn directories_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

/// Where `program` is on `PATH`, if it is.
fn which(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(program)).find(|p| p.is_file())
}

fn type_line(core: &Core, pane: PaneId, line: &str) {
    core.terminal(pane).unwrap().write(format!("{line}\r"));
}

#[test]
fn a_remote_project_runs_its_terminals_and_files_on_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let _helpers = Helpers(dir.path().to_path_buf());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("notes.txt"), "from the host").unwrap();
    let mut core = open(dir.path());
    let (project, pane) = remote_project(&mut core, &work);
    assert_eq!(core.state().project(project).unwrap().host.as_deref(), Some(HOST));

    type_line(&core, pane, "echo \"pane=$TERMINALROOSTER_PANE_ID\"; pwd");
    wait_for_text(&mut core, pane, &format!("pane={pane}"));
    wait_for_text(&mut core, pane, &work.display().to_string());
    assert_eq!(core.remote_status(HOST), RemoteStatus::Connected);
    let handle = core.terminal(pane).unwrap();
    assert_eq!(handle.remote().map(|h| h.name()), Some(HOST));
    assert_eq!(handle.shell_pid(), None, "its shell is not a process of this computer");

    // It has the host's `PATH`, not this computer's, with the folders
    // agents install themselves in.
    type_line(&core, pane, "case \":$PATH:\" in *:/only/on/the/host/bin:*) echo host-path-kept;; esac");
    wait_for_text(&mut core, pane, "\nhost-path-kept");
    type_line(&core, pane, "case \":$PATH:\" in */.local/bin:*) echo install-folder-there;; esac");
    wait_for_text(&mut core, pane, "\ninstall-folder-there");
    assert_eq!(core.agent_install_command(pane, AgentKind::Claude).is_some(), {
        let home = directories_home();
        !home.join(".local/bin/claude").is_file() && which("claude").is_none()
    });

    // What runs in it is seen by the host.
    type_line(&core, pane, "sleep 30");
    wait_until(&mut core, "the host to see sleep running", |core| {
        core.terminal(pane).unwrap().activity().programs.iter().any(|p| p.name == "sleep")
    });

    // Its files, through the host.
    let machine = core.project_machine(project);
    assert_eq!(machine.host(), Some(HOST));
    let listed = machine.list_dirs(vec![work.clone()]);
    let names: Vec<String> = listed[0].entries.as_ref().unwrap().iter().map(|e| e.name.clone()).collect();
    assert_eq!(names, ["notes.txt"]);
    let (meta, bytes) = machine.read_file(&work.join("notes.txt"), 1000).unwrap();
    assert_eq!((meta.len, bytes.as_slice()), (13, &b"from the host"[..]));
    machine.write_file(&work.join("new.txt"), b"written there").unwrap();
    assert_eq!(std::fs::read(work.join("new.txt")).unwrap(), b"written there");
    assert_eq!(machine.read_file(&work.join("gone.txt"), 10), Err(files::FsError::NotFound));
    assert_eq!(machine.resolve_dir(&work.join(".")).unwrap(), work);
    assert_eq!(machine.are_dirs(&[work.clone(), work.join("notes.txt")]), Some(vec![true, false]));
    machine.create_file(&work.join("sub/made.txt")).unwrap();
    assert!(work.join("sub/made.txt").is_file());

    // Its git, through the host.
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&work).args(args).output();
    if git(&["init", "-q", "-b", "main"]).is_ok_and(|o| o.status.success()) {
        let status = machine.git_status(&work).expect("a repository");
        assert_eq!(status.head, Some(git::Head::Branch("main".into())));
        assert_eq!(status.repo.machine, machine);
        let changes = status.repo.working_changes().unwrap();
        let mut untracked: Vec<&str> = changes.untracked.iter().map(|f| f.path.as_str()).collect();
        untracked.sort();
        assert_eq!(untracked, ["new.txt", "notes.txt", "sub/made.txt"]);
        status.repo.stage_paths(["notes.txt"]).unwrap();
        let who = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
        assert!(git(&[&who[..], &["commit", "-q", "-m", "first"]].concat()).unwrap().status.success());
        let log = status.repo.log(false, 10).unwrap();
        assert_eq!(log.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["first"]);
    }
}

#[test]
fn a_remote_terminal_runs_on_through_a_broken_connection() {
    let dir = tempfile::tempdir().unwrap();
    let _helpers = Helpers(dir.path().to_path_buf());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let mut core = open(dir.path());
    let (_, pane) = remote_project(&mut core, &work);
    type_line(&core, pane, "KEPT=still-here; echo set-$((40+2))");
    wait_for_text(&mut core, pane, "set-42");

    pump(&mut core);
    core.reconnect(HOST);
    // Typed while it is down, it goes out once the terminal is back (as
    // with SSH, which sends what was typed while it stalled).
    type_line(&core, pane, "echo typed-$((3+4))-meanwhile");
    // The terminal connects again by itself (a notice says so meanwhile,
    // which the screen from the host then replaces).
    let mut seen = Vec::new();
    wait_until(&mut core, "the connection to break and come back", |core| {
        seen.extend(pump(core).into_iter().filter_map(|e| match e {
            Event::Remote { status, .. } => Some(status),
            _ => None,
        }));
        seen.ends_with(&[RemoteStatus::Lost, RemoteStatus::Connecting, RemoteStatus::Connected])
    });
    wait_for_text(&mut core, pane, "typed-7-meanwhile");
    // It is the same shell, with what it had.
    type_line(&core, pane, "echo got-$KEPT");
    wait_for_text(&mut core, pane, "got-still-here");
    assert_eq!(screen_text(&core, pane).matches("set-42").count(), 1, "the screen is the host's, once");
}

#[test]
fn remote_terminals_that_keep_running_outlive_terminalrooster() {
    let dir = tempfile::tempdir().unwrap();
    let _helpers = Helpers(dir.path().to_path_buf());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let (kept, ended) = {
        let mut core = open(dir.path());
        let (_, kept) = remote_project(&mut core, &work);
        let ended = match core.dispatch(Command::SplitPane { pane: kept, axis: Axis::Vertical }).unwrap() {
            Outcome::Pane(p) => p,
            other => panic!("{other:?}"),
        };
        core.dispatch(Command::SetKeepRunning { pane: kept, on: true }).unwrap();
        type_line(&core, kept, "MINE=kept; echo before-$((1+1))");
        type_line(&core, ended, "MINE=lost; echo other-$((2+2))");
        wait_for_text(&mut core, kept, "before-2");
        wait_for_text(&mut core, ended, "other-4");
        core.shutdown();
        (kept, ended)
    };

    let mut core = open(dir.path());
    // The one that keeps running is shown as it was, and is the same shell.
    wait_for_text(&mut core, kept, "before-2");
    type_line(&core, kept, "echo again-$MINE");
    wait_for_text(&mut core, kept, "again-kept");
    // The other one ended with Terminal Rooster: a new shell.
    type_line(&core, ended, "echo now-${MINE:-unset}");
    wait_for_text(&mut core, ended, "now-unset");
}

/// What master's Files tab and Git tab ask, of a host: each runs there, and
/// comes back as it does for a folder on this computer.
#[test]
fn files_are_moved_and_git_is_run_on_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let _helpers = Helpers(dir.path().to_path_buf());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    let mut core = open(dir.path());
    let (project, pane) = remote_project(&mut core, &work);
    type_line(&core, pane, "echo ready");
    wait_for_text(&mut core, pane, "ready");
    let machine = core.project_machine(project);

    // Folders, names, moves and copies.
    machine.create_folder(&work.join("docs/deep")).unwrap();
    assert!(work.join("docs/deep").is_dir());
    assert!(machine.create_folder(&work.join("docs")).is_err(), "it is there");
    assert_eq!(machine.rename(&work.join("a.txt"), "b.txt"), Ok(work.join("b.txt")));
    assert!(machine.rename(&work.join("b.txt"), "docs").is_err(), "the name is taken");
    let (moved, errors) = machine.move_all(&[work.join("b.txt"), work.join("gone.txt")], &work.join("docs"));
    assert_eq!(moved, [(work.join("b.txt"), work.join("docs/b.txt"))]);
    assert_eq!(errors.len(), 1, "{errors:?}");
    let (copies, errors) = machine.copy_all(&[work.join("docs")], &work.join("docs/deep"));
    assert!(copies.is_empty() && errors.len() == 1, "a folder can't go inside itself: {errors:?}");
    let (copies, errors) = machine.copy_all(&[work.join("docs/b.txt")], &work);
    assert_eq!((copies, errors), (vec![work.join("b.txt")], vec![]));
    machine.delete_for_good(&work.join("docs")).unwrap();
    assert!(!work.join("docs").exists());

    // Files of this computer go there over the connection, folders too.
    let here = dir.path().join("here");
    std::fs::create_dir_all(here.join("pack/inner")).unwrap();
    std::fs::write(here.join("pack/inner/x.bin"), [0u8, 159, 255]).unwrap();
    std::fs::write(here.join("lone.txt"), "lone").unwrap();
    let (copies, errors) = machine.copy_in(&[here.join("pack"), here.join("lone.txt")], &work);
    assert_eq!((copies.len(), errors), (2, vec![]));
    assert_eq!(std::fs::read(work.join("pack/inner/x.bin")).unwrap(), [0u8, 159, 255]);
    let (copies, errors) = machine.copy_in(&[here.join("lone.txt")], &work);
    assert!(copies.is_empty() && errors[0].contains("already"), "nothing is replaced: {errors:?}");
    let (moved, errors) = machine.move_in(&[here.join("pack")], &work.join("pack"));
    assert_eq!((moved.len(), errors), (1, vec![]));
    assert!(!here.join("pack").exists() && work.join("pack/pack/inner/x.bin").is_file());
    machine.delete_for_good(&work.join("pack")).unwrap();
    machine.delete_for_good(&work.join("lone.txt")).unwrap();

    // Git, as the Git tab and the editor ask it.
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(&work).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    if std::process::Command::new("git").arg("--version").output().is_err() {
        return;
    }
    git(&["init", "-q", "-b", "main"]);
    for (key, value) in [("user.name", "t"), ("user.email", "t@t"), ("commit.gpgsign", "false")] {
        git(&["config", key, value]);
    }
    git(&["add", "b.txt"]);
    git(&["commit", "-q", "-m", "first"]);
    let first = git(&["rev-parse", "HEAD"]);
    std::fs::write(work.join("b.txt"), "one\n2\nthree\n").unwrap();
    git(&["commit", "-q", "-am", "second"]);

    let repo = machine.repo_of(&work).expect("a repository there");
    assert_eq!(repo.machine, machine);
    assert_eq!(repo.head_id(), Some(git(&["rev-parse", "HEAD"])));
    assert_eq!(repo.changed().unwrap().count().changes, 0);

    // The editor's marks: the file as committed, and where a line is now.
    let committed = repo.committed(&work.join("b.txt")).expect("the file as committed");
    assert_eq!(committed.commit, git(&["rev-parse", "HEAD"]));
    assert_eq!(repo.line_now(&git::Version::Commit(first.clone()), "b.txt", 3), Ok(3));
    let blob = git(&["rev-parse", "HEAD:b.txt"]);
    let blobs = repo.blobs(&[&blob], 1 << 20).unwrap();
    assert_eq!(blobs.get(&blob).map(Vec::as_slice), Some(&b"one\n2\nthree\n"[..]));

    // Changes: ignored, reverted, put back, stashed.
    std::fs::write(work.join("b.txt"), "one\n2\nTHREE\n").unwrap();
    let changes = repo.working_changes().unwrap();
    assert_eq!(changes.unstaged.len(), 1);
    // File by file, for the Files tab's marks; the folder is a repository's top.
    std::fs::create_dir(work.join("fresh")).unwrap();
    std::fs::write(work.join("fresh/new.txt"), "new").unwrap();
    let changed = repo.changed().unwrap();
    assert_eq!(changed.count().changes, 2);
    assert_eq!(changed.at(&work.join("b.txt")).map(|c| c.status), Some(git::FileStatus::Modified));
    assert_eq!(changed.at(&work.join("fresh")).map(|c| c.status), Some(git::FileStatus::Untracked));
    assert_eq!(changed.at(&work.join("gone.txt")), None);
    let read = machine.list_dirs(vec![work.clone(), work.join("fresh")]);
    assert_eq!((read[0].own_git, read[1].own_git), (true, false));
    std::fs::remove_dir_all(work.join("fresh")).unwrap();
    repo.ignore_change(&changes.unstaged[0]).unwrap();
    assert_eq!(repo.changed().unwrap().count(), git::Uncommitted { changes: 1, ignored: 1 });
    repo.stop_ignoring(["b.txt"]).unwrap();
    assert_eq!(repo.changed().unwrap().count().ignored, 0);
    let patch = repo.revert_hunk(&changes.unstaged[0], 0, None).unwrap();
    assert_eq!(std::fs::read_to_string(work.join("b.txt")).unwrap(), "one\n2\nthree\n");
    repo.unrevert(&patch).unwrap();
    assert_eq!(std::fs::read_to_string(work.join("b.txt")).unwrap(), "one\n2\nTHREE\n");
    repo.stash().unwrap();
    let stashes = repo.stashes().unwrap();
    assert_eq!(stashes.len(), 1);
    assert_eq!(repo.changed().unwrap().count().changes, 0);
    repo.unstash(&stashes[0].id, false).unwrap();
    assert!(repo.stashes().unwrap().is_empty());
    git(&["checkout", "-q", "--", "b.txt"]);

    // Branches: listed, marked, checked out, deleted.
    git(&["branch", "side", &first]);
    let list = repo.branch_list(None).unwrap();
    let names: Vec<&str> = list.branches.iter().map(|b| b.branch.name.as_str()).collect();
    assert!(names.contains(&"main") && names.contains(&"side"), "{names:?}");
    let marks = git::BranchMarks { keep: vec!["side".into()], ..repo.branch_marks().unwrap() };
    repo.set_branch_marks(&marks).unwrap();
    assert_eq!(repo.branch_marks().unwrap().keep, ["side"]);
    assert!(repo.branch_standing("side").is_ok());
    repo.check_out_branch("side", false).unwrap();
    assert_eq!(repo.head(), Some(git::Head::Branch("side".into())));
    repo.check_out_commit(&git(&["rev-parse", "main"]), false).unwrap();
    assert_eq!(repo.detached_from().as_deref(), Some("side"));
    assert!(repo.detached(Some("side"), 50).unwrap().is_some());
    repo.check_out_branch("main", false).unwrap();
    assert!(repo.branches_elsewhere().is_empty());
    let side = list.branches.iter().find(|b| b.branch.name == "side").unwrap();
    repo.delete_branches(&[(side.branch.clone(), side.commit.clone())]).unwrap();
    assert_eq!(git(&["branch", "--list", "side"]), "");

    // A commit is reverted there.
    repo.revert(&git(&["rev-parse", "HEAD"])).unwrap();
    assert_eq!(std::fs::read_to_string(work.join("b.txt")).unwrap(), "one\ntwo\nthree\n");
    assert!(repo.unmerged_stamp() != 0);
    assert!(repo.unmerged().is_ok());
}

/// A search of a host's folder runs there: what it finds comes as it is
/// found, the lines around a match and replacing it are asked of the host,
/// and a search that is stopped stops there too.
#[test]
fn a_folder_on_the_host_is_searched_there() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use termroost_core::search::engine::{Event, Query};
    use termroost_core::search::replace::Replacement;

    let dir = tempfile::tempdir().unwrap();
    let _helpers = Helpers(dir.path().to_path_buf());
    let work = dir.path().join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("src/a.rs"), "let total = 1;\nlet other = total + 1;\n").unwrap();
    std::fs::write(work.join("notes.md"), "The Total is here.\n").unwrap();
    let mut core = open(dir.path());
    let (project, pane) = remote_project(&mut core, &work);
    type_line(&core, pane, "echo ready");
    wait_for_text(&mut core, pane, "ready");
    let machine = core.project_machine(project);

    let search = |query: &Query| {
        let (mut files, mut done) = (Vec::new(), None);
        machine
            .search(&work, query, &AtomicBool::new(false), |event| {
                match event {
                    Event::Found(found) => files.extend(found),
                    Event::Done(summary) => done = Some(summary),
                }
                true
            })
            .unwrap();
        (files, done)
    };
    let query = Query { text: "total".into(), ..Query::default() };
    let (files, done) = search(&query);
    let found: Vec<(String, usize)> =
        files.iter().map(|f| (f.path.strip_prefix(&work).unwrap().display().to_string(), f.hits.len())).collect();
    assert_eq!(found, [("notes.md".to_owned(), 1), ("src/a.rs".to_owned(), 2)]);
    assert_eq!(done.map(|d| d.files), Some(2));
    let only_rust = Query { include: "*.rs".into(), match_case: true, ..query.clone() };
    assert_eq!(search(&only_rust).0.len(), 1);
    assert!(
        machine
            .search(
                &work,
                &Query { regex: true, text: "(".into(), ..Query::default() },
                &AtomicBool::new(false),
                |_| true
            )
            .is_err()
    );

    // The lines around a match, and replacing one, there.
    let hit = &files[1].hits[1];
    let around = machine.search_context(&files[1].path, &query, hit.line as usize, hit.column as usize, 2).unwrap();
    assert!(!around.lines.is_empty());
    let with = Replacement { text: "sum".into(), preserve_case: false };
    let ranges: Vec<_> = files[1].hits.iter().map(|h| h.range.clone()).collect();
    let kept = machine.replace_in_file(&files[1].path, &query, &with, &ranges[..1], &ranges[1..]).unwrap();
    assert_eq!(std::fs::read_to_string(work.join("src/a.rs")).unwrap(), "let sum = 1;\nlet other = total + 1;\n");
    assert_eq!(kept.len(), 1, "the other match, where it is now");
    assert!(machine.replace_in_file(&files[1].path, &query, &with, &ranges[..1], &[]).is_err(), "it changed since");

    // Stopped after the first news of it: no more comes.
    let stop = AtomicBool::new(false);
    let mut news = 0;
    machine
        .search(&work, &query, &stop, |_| {
            news += 1;
            stop.store(true, Ordering::Relaxed);
            true
        })
        .unwrap();
    assert_eq!(news, 1);
}

/// An agent on the host reaches Terminal Rooster's tools: the MCP server
/// it starts there finds the helper serving the connection through its
/// terminal's environment, and the call arrives here with its host.
#[test]
fn an_agent_on_the_host_calls_terminalroosters_tools() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command as Process, Stdio};

    let dir = tempfile::tempdir().unwrap();
    let _helpers = Helpers(dir.path().to_path_buf());
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    // The app's MCP server is on.
    let (_listener, calls) = mcp::Listener::start(&dir.path().join("app")).unwrap();
    let mut core = open(dir.path());
    let (_, pane) = remote_project(&mut core, &work);
    type_line(&core, pane, &format!("echo \"dir=${}\"", mcp::DIR_ENV));
    wait_for_text(&mut core, pane, "dir=/");
    let shell = core.terminal(pane).unwrap().remote_shell_pid();

    // Where the helper there listens, as the terminal's environment says.
    let said = screen_text(&core, pane);
    let there = said.lines().find_map(|l| l.trim().strip_prefix("dir=")).unwrap().to_owned();
    assert!(Path::new(&there).join("mcp.json").is_file(), "{there}");
    let script = remote_root(dir.path()).join("terminalrooster-mcp");
    assert!(std::fs::read_to_string(&script).unwrap().contains("mcp \"$@\""));

    let answering = std::thread::spawn(move || {
        let call = calls.recv_blocking().unwrap();
        let (tool, host, ancestors) = (call.tool.clone(), call.host.clone(), call.ancestors.clone());
        call.answer(mcp::ToolResult::ok("two sessions, said the app"));
        (tool, host, ancestors)
    });
    let mut agent = Process::new(std::env::current_exe().unwrap())
        .args(["mcp_entry", "--exact", "--nocapture", "--test-threads=1"])
        .env(MCP_ENV, "1")
        .env(mcp::DIR_ENV, &there)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = agent.stdin.take().unwrap();
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
    let call = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_sessions","arguments":{}}}"#;
    writeln!(stdin, "{init}\n{call}").unwrap();
    stdin.flush().unwrap();
    let answer = BufReader::new(agent.stdout.take().unwrap())
        .lines()
        .map_while(|line| line.ok())
        .find(|line| line.contains("\"id\":2"))
        .expect("the call is answered");
    assert!(answer.contains("two sessions, said the app"), "{answer}");
    drop(stdin);
    let _ = agent.wait();
    let (tool, host, ancestors) = answering.join().unwrap();
    assert_eq!((tool, host.as_deref()), (mcp::Tool::ListSessions, Some(HOST)));
    assert!(!ancestors.is_empty(), "the processes above the MCP server, on the host");
    assert!(shell.is_some(), "the shell's process id there is known, to tell whose agent calls");
}
