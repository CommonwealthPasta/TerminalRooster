//! Starting Terminal Rooster's helper on a host over SSH, and copying it
//! there first when it isn't.
//!
//! The helper lives in `~/.terminalrooster/bin` on the host, named after
//! its version and contents, so each build gets a copy of its own (the few
//! used last are kept: computers on different versions don't copy theirs
//! over each other's every time). It is copied from this computer, which has
//! one for each system and processor (see [`candidates`]): a host gets the
//! one built for its own, whatever this computer is. For a host like this
//! computer, this program itself will do, as it can be the helper too.
//!
//! What `ssh` is given to run there is run by the user's login shell,
//! whichever it is. Two ways of asking cover them (see [`Dialect`]): through
//! `sh`, which every POSIX shell can start, and through PowerShell, which
//! both of Windows' shells can. A host is asked the first way, and the
//! second if its shell didn't take that; once it has said which system it
//! runs, only the way that fits.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::client::StderrTail;
use super::wire;
use crate::host::HostCommand;

/// The program `ssh`, unless this names another (for tests, or an `ssh`
/// that isn't on `PATH`).
pub const SSH_ENV: &str = "TERMINALROOSTER_SSH";
/// A helper to copy to hosts instead of the one found next to this program.
pub const BINARY_ENV: &str = "TERMINALROOSTER_REMOTE_BINARY";
/// The argument that makes Terminal Rooster's programs the remote helper.
pub const REMOTE_ARG: &str = "remote";
/// The helper's name on hosts, before its version.
const NAME: &str = "terminalrooster-remote";
/// How many builds of the helper a host keeps, those used last.
const KEEP_BUILDS: usize = 4;
/// How long connecting, SSH included, may take.
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(45);
/// How long it may take when SSH may ask the user something first (a key's
/// passphrase, say), which takes them a while to answer.
const ASKING_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long copying the helper may take.
const COPY_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// A process started to serve the protocol, its output read up to the
/// line that starts it.
pub(crate) struct Launch {
    pub child: Arc<Mutex<Option<Child>>>,
    pub stdout: BufReader<ChildStdout>,
    pub stdin: ChildStdin,
    pub stderr: StderrTail,
    pub watchdog: Watchdog,
}

/// What came of reading a launch's output.
enum Started {
    /// The helper started; its frames come next.
    Serving,
    /// It isn't on the host, which is this system and processor (as
    /// `uname -sm` says it, or `Windows AMD64`).
    Missing(String),
    /// The output ended first.
    Ended,
}

/// What came of asking a host to start the helper.
enum Attempt {
    Serving(Launch),
    /// It did not start: why, and what `ssh` ended with.
    Refused {
        error: String,
        code: Option<i32>,
        /// The shell there ran what it was given and failed (SSH itself
        /// worked, in time): asked in the other [`Dialect`], it may start.
        by_its_shell: bool,
    },
}

/// What `ssh` ends with when it failed itself, rather than what it ran.
const SSH_FAILED: i32 = 255;
/// What a POSIX shell ends with when it can't find the program to run.
const NOT_FOUND: i32 = 127;

impl Launch {
    fn start(mut command: Command, host: &str, timeout: Duration) -> Result<Launch, String> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        no_window(&mut command);
        let mut child = command.spawn().map_err(|e| format!("could not start {:?}: {e}", command.get_program()))?;
        let stdout = BufReader::new(child.stdout.take().expect("piped"));
        let stdin = child.stdin.take().expect("piped");
        let stderr = StderrTail::follow(host, child.stderr.take().expect("piped"));
        let child = Arc::new(Mutex::new(Some(child)));
        let watchdog = Watchdog::arm(child.clone(), timeout);
        Ok(Launch { child, stdout, stdin, stderr, watchdog })
    }

    /// Reads lines until the helper says it started, or the launch script
    /// that it isn't there. Login scripts may print anything before.
    fn started(&mut self) -> Started {
        let mut line = Vec::new();
        loop {
            line.clear();
            match self.stdout.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return Started::Ended,
                Ok(_) => {}
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            if text.starts_with(wire::MAGIC) {
                return Started::Serving;
            }
            if let Some(uname) = text.strip_prefix(wire::MISSING) {
                return Started::Missing(uname.trim().to_owned());
            }
        }
    }

    fn kill(&self) {
        end_child(&self.child);
    }

    /// The launch whose output ended without the helper starting: waits
    /// for `ssh` to end (not for long: it closed its output), and says why
    /// it didn't start.
    fn refused(self, host: &str) -> Attempt {
        let deadline = Instant::now() + Duration::from_secs(5);
        let code = loop {
            let mut child = self.child.lock().unwrap();
            match child.as_mut().map(Child::try_wait) {
                Some(Ok(Some(status))) => {
                    child.take();
                    break status.code();
                }
                Some(Ok(None)) if Instant::now() < deadline => {}
                _ => break None,
            }
            drop(child);
            std::thread::sleep(Duration::from_millis(20));
        };
        self.kill();
        let timed_out = self.watchdog.fired();
        self.watchdog.finish();
        let error = explain(host, &self.stderr.lines(), "the connection closed");
        Attempt::Refused { error, code, by_its_shell: !timed_out && code.is_some_and(|code| code != SSH_FAILED) }
    }
}

/// Ends a process and waits for it, so it doesn't linger as a zombie.
pub(crate) fn end_child(child: &Mutex<Option<Child>>) {
    if let Some(mut child) = child.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Kills a process that takes too long, unless [`Watchdog::finish`]ed first.
pub(crate) struct Watchdog {
    done: Arc<AtomicBool>,
    /// It killed the process.
    fired: Arc<AtomicBool>,
}

impl Watchdog {
    fn arm(child: Arc<Mutex<Option<Child>>>, timeout: Duration) -> Watchdog {
        let done = Arc::new(AtomicBool::new(false));
        let fired = Arc::new(AtomicBool::new(false));
        let (watching, firing) = (done.clone(), fired.clone());
        let _ = std::thread::Builder::new().name("remote-watchdog".into()).spawn(move || {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                if watching.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if !watching.load(Ordering::Acquire)
                && let Some(child) = child.lock().unwrap().as_mut()
            {
                tracing::warn!("a remote connection took too long to start");
                firing.store(true, Ordering::Release);
                let _ = child.kill();
            }
        });
        Watchdog { done, fired }
    }

    pub fn finish(&self) {
        self.done.store(true, Ordering::Release);
    }

    /// Whether it killed the process for taking too long.
    fn fired(&self) -> bool {
        self.fired.load(Ordering::Acquire)
    }
}

/// Starts a command that serves the protocol itself (see [`super::Transport::Command`]).
pub(crate) fn launch_command(cmd: &HostCommand, host: &str) -> Result<Launch, String> {
    let mut command = Command::new(&cmd.program);
    command.args(&cmd.args).envs(cmd.env.iter().map(|(k, v)| (k, v)));
    let mut launch = Launch::start(command, host, LAUNCH_TIMEOUT)?;
    match launch.started() {
        Started::Serving => Ok(launch),
        _ => {
            launch.kill();
            Err(explain(host, &launch.stderr.lines(), "the helper did not start"))
        }
    }
}

/// Starts the helper on `host` over SSH, copying it there first if it
/// isn't. `copying` is called before copying. `ask`: SSH may ask the user
/// what it needs to log in (see [`crate::askpass`]), where questions are
/// shown; otherwise it fails rather than ask. `windows`: whether the host
/// runs Windows, when it said so before.
pub(crate) fn launch(host: &str, ask: bool, windows: Option<bool>, copying: impl FnOnce()) -> Result<Launch, String> {
    check_host(host)?;
    let ask = ask && crate::askpass::enabled();
    let timeout = if ask { ASKING_TIMEOUT } else { LAUNCH_TIMEOUT };
    // Copying the helper there takes three connections, and finding out
    // that a host runs Windows one more: a key's passphrase is asked for
    // once, not by each.
    let _reuse = ask.then(crate::askpass::reuse_answers);
    let mut copying = Some(copying);
    let mut attempt = |dialect| launch_in(dialect, host, ask, timeout, &mut copying);
    // The way that fits what the host said it runs; not known yet, the way
    // most hosts take.
    let way = if windows == Some(true) { Dialect::PowerShell } else { Dialect::Sh };
    let first = match attempt(way)? {
        Attempt::Serving(launch) => return Ok(launch),
        Attempt::Refused { error, by_its_shell: true, .. } => error,
        // SSH itself failed, as it would again.
        Attempt::Refused { error, .. } => return Err(error),
    };
    let other = way.other();
    tracing::info!(host, said = %first, ?other, "the host's shell did not start the helper; asking the other way");
    match attempt(other)? {
        Attempt::Serving(launch) => Ok(launch),
        // The host said what it runs, and the way that fits it failed: that
        // is why. (The other way was worth the try: a host of this name may
        // run another system by now.)
        Attempt::Refused { .. } if windows.is_some() => Err(first),
        // No PowerShell there either: it isn't Windows, and what was said
        // first is why. (csh says so without the code other shells end with.)
        Attempt::Refused { code: Some(NOT_FOUND), .. } => Err(first),
        Attempt::Refused { error, .. } if error.to_lowercase().contains("command not found") => Err(first),
        Attempt::Refused { error, .. } => Err(error),
    }
}

/// Asks `host` in `dialect` to start the helper, copying it there first if
/// it isn't.
fn launch_in(
    dialect: Dialect,
    host: &str,
    ask: bool,
    timeout: Duration,
    copying: &mut Option<impl FnOnce()>,
) -> Result<Attempt, String> {
    let all = local_binaries();
    let binaries: Vec<&Binary> = all.iter().filter(|b| dialect.can_start(b)).collect();
    // With no helper here for the hosts asked this way, one a host has on
    // its `PATH` is started right away.
    let on_path = !binaries.iter().any(|b| dialect.is_for(b));
    let mut launch = Launch::start(ssh(host, &dialect.launch_command(&binaries, on_path), ask), host, timeout)?;
    let system = match launch.started() {
        Started::Serving => return Ok(Attempt::Serving(launch)),
        Started::Missing(system) => system,
        Started::Ended => return Ok(launch.refused(host)),
    };
    launch.kill();
    let Some(binary) = all.iter().find(|b| b.runs_on(&system)) else {
        // None here for what the host turned out to be: one on its `PATH`.
        if !on_path {
            let mut launch = Launch::start(ssh(host, &dialect.launch_command(&[], true), ask), host, timeout)?;
            if let Started::Serving = launch.started() {
                return Ok(Attempt::Serving(launch));
            }
            launch.kill();
        }
        return Err(if all.is_empty() {
            format!(
                "Terminal Rooster's helper isn't on {host}, and there is none here to copy there. Install \
                 terminalrooster-remote there (on PATH)."
            )
        } else {
            format!(
                "{host} is {system}, and this Terminal Rooster came without a helper for it. If you built it \
                 yourself, run cargo xtask remote and start it again; or put a terminalrooster-remote built for \
                 {system} on PATH there."
            )
        });
    };
    if let Some(copying) = copying.take() {
        copying();
    }
    copy(dialect, host, binary, ask)?;
    let mut launch = Launch::start(ssh(host, &dialect.launch_command(&[binary], false), ask), host, timeout)?;
    match launch.started() {
        Started::Serving => Ok(Attempt::Serving(launch)),
        _ => {
            launch.kill();
            Err(explain(host, &launch.stderr.lines(), "the helper copied there did not start"))
        }
    }
}

/// How a host's login shell is asked to start the helper, or to take a
/// copy of it. Whichever shell it is runs what `ssh` is given, so that is a
/// single command every shell of its kind takes the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialect {
    /// `exec sh -c '…'`, for the POSIX shells: those of Linux and macOS,
    /// and one set as the login shell of a Windows host (Git Bash).
    Sh,
    /// `powershell -EncodedCommand …`, for Windows' own shells, cmd and
    /// PowerShell: nothing in it is theirs to read differently. Programs it
    /// starts get the connection's bytes as they are.
    PowerShell,
}

impl Dialect {
    fn other(self) -> Dialect {
        match self {
            Dialect::Sh => Dialect::PowerShell,
            Dialect::PowerShell => Dialect::Sh,
        }
    }

    /// Whether a host asked this way may run `binary`. A POSIX shell may be
    /// one on Windows.
    fn can_start(self, binary: &Binary) -> bool {
        self == Dialect::Sh || binary.os == "windows"
    }

    /// Whether `binary` is for the system whose own shells are asked this
    /// way: Windows for PowerShell, any other for `sh`.
    fn is_for(self, binary: &Binary) -> bool {
        (self == Dialect::PowerShell) == (binary.os == "windows")
    }

    /// What the host runs: the helper copied from one of `binaries`, if it
    /// is there (it is touched, so it counts as used, see [`copy`]); else,
    /// with `on_path`, a `terminalrooster-remote` on its `PATH`. Otherwise
    /// it says what the host is.
    fn launch_command(self, binaries: &[&Binary], on_path: bool) -> String {
        match self {
            Dialect::Sh => launch_script(binaries, on_path),
            Dialect::PowerShell => powershell(&powershell_launch(binaries, on_path)),
        }
    }

    /// What the host runs to take a copy of the helper from its standard
    /// input: `size` bytes, to be named `name`.
    fn copy_command(self, name: &str, size: u64) -> String {
        match self {
            Dialect::Sh => {
                let keep = KEEP_BUILDS + 1;
                format!(
                    r#"exec sh -c 'set -e; d="$HOME/.terminalrooster/bin"; mkdir -p "$d"; t="$d/.upload-$$"; trap "rm -f \"$t\"" EXIT; cat > "$t"; [ "$(wc -c < "$t" | tr -d " ")" = "{size}" ]; chmod 755 "$t"; mv -f "$t" "$d/{name}"; for f in $(ls -t "$d"/{NAME}-* | tail -n +{keep}); do rm -f "$f"; done'"#
                )
            }
            Dialect::PowerShell => powershell(&powershell_copy(name, size)),
        }
    }
}

/// `script` as a command that has PowerShell run it, whichever shell runs
/// the command: for what `ssh` is given to run on a host with Windows,
/// whose login shell is cmd or PowerShell. The script goes as base64 (of
/// UTF-16, as PowerShell takes it), so neither finds anything in it to
/// quote or expand. Windows comes with `powershell`. `for_a_person`: it
/// starts a program someone works in, in a terminal.
pub fn powershell_command(script: &str, for_a_person: bool) -> String {
    use base64::Engine;
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    let nobody_there = if for_a_person { "" } else { " -NonInteractive" };
    format!("powershell -NoProfile{nobody_there} -EncodedCommand {encoded}")
}

fn powershell(script: &str) -> String {
    powershell_command(script, false)
}

/// `text` as PowerShell writes a string that holds it, for a script given
/// to [`powershell_command`]: a path, or a name, that is someone else's to
/// choose. It goes as base64, which PowerShell reads nothing into: quotes
/// would not do, as PowerShell ends a quoted string at typographic quotes
/// (`’`) as well.
pub fn powershell_string(text: &str) -> String {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    format!("[Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{encoded}'))")
}

/// [`Dialect::launch_command`] in PowerShell. Without cmdlets of modules
/// PowerShell would load first: it says so on standard error, as XML. So
/// it would say that a helper can't be started (and end as if all went
/// well): the script says why itself, in a line.
fn powershell_launch(binaries: &[&Binary], on_path: bool) -> String {
    let names: Vec<String> = binaries.iter().map(|b| format!("'{}'", b.name)).collect();
    let names = if names.is_empty() { "@()".to_owned() } else { names.join(", ") };
    let fallback = match on_path {
        true => format!(
            "$c = Get-Command {NAME} -CommandType Application -ErrorAction SilentlyContinue; \
             if ($c) {{ serve @($c)[0].Path }}; "
        ),
        false => String::new(),
    };
    format!(
        "$ProgressPreference = 'SilentlyContinue'; \
         function serve($b) {{ try {{ & $b {REMOTE_ARG}; exit $LASTEXITCODE }} catch {{ \
         $e = $_.Exception; if ($e.InnerException) {{ $e = $e.InnerException }}; \
         [Console]::Error.WriteLine($e.Message.Split([char]10)[0]); exit 1 }} }}; \
         $d = [IO.Path]::Combine($env:USERPROFILE, '.terminalrooster', 'bin'); \
         foreach ($n in {names}) {{ $b = [IO.Path]::Combine($d, $n); if ([IO.File]::Exists($b)) {{ \
         try {{ [IO.File]::SetLastWriteTimeUtc($b, [DateTime]::UtcNow) }} catch {{}}; \
         serve $b }} }}; \
         {fallback}[Console]::Out.WriteLine(''); \
         [Console]::Out.WriteLine('{} Windows ' + $env:PROCESSOR_ARCHITECTURE)",
        wire::MISSING
    )
}

/// [`Dialect::copy_command`] in PowerShell: what the `sh` one does.
fn powershell_copy(name: &str, size: u64) -> String {
    format!(
        "$ProgressPreference = 'SilentlyContinue'; $t = $null; try {{ \
         $d = [IO.Path]::Combine($env:USERPROFILE, '.terminalrooster', 'bin'); \
         [void][IO.Directory]::CreateDirectory($d); \
         $t = [IO.Path]::Combine($d, '.upload-' + $PID); \
         $o = [IO.File]::Create($t); \
         try {{ [Console]::OpenStandardInput().CopyTo($o); $l = $o.Length }} finally {{ $o.Close() }}; \
         if ($l -ne {size}) {{ throw 'not all of the helper arrived' }}; \
         $f = [IO.Path]::Combine($d, '{name}'); \
         if ([IO.File]::Exists($f)) {{ [IO.File]::Delete($f) }}; \
         [IO.File]::Move($t, $f); \
         $a = [string[]][IO.Directory]::GetFiles($d, '{NAME}-*'); \
         $k = [long[]]@(foreach ($x in $a) {{ [IO.File]::GetLastWriteTimeUtc($x).Ticks }}); \
         [Array]::Sort($k, $a); \
         for ($i = 0; $i -lt $a.Length - {KEEP_BUILDS}; $i++) {{ try {{ [IO.File]::Delete($a[$i]) }} catch {{}} }} \
         }} catch {{ \
         if ($t -and [IO.File]::Exists($t)) {{ try {{ [IO.File]::Delete($t) }} catch {{}} }}; \
         [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}"
    )
}

/// Copies the helper to the host, whole or not at all (its size is checked
/// before it gets its name), and deletes builds there not used for longest
/// (see [`KEEP_BUILDS`]; the launch script touches the one it starts).
fn copy(dialect: Dialect, host: &str, binary: &Binary, ask: bool) -> Result<(), String> {
    let name = &binary.name;
    let mut file =
        std::fs::File::open(&binary.path).map_err(|e| format!("can't read {}: {e}", binary.path.display()))?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    let script = dialect.copy_command(name, size);
    tracing::info!(host, binary = %binary.path.display(), name, "copying the remote helper");
    let mut launch = Launch::start(ssh(host, &script, ask), host, COPY_TIMEOUT)?;
    let sent = std::io::copy(&mut file, &mut launch.stdin).and_then(|_| launch.stdin.flush());
    drop(launch.stdin);
    let status = launch.child.lock().unwrap().take().map(|mut c| c.wait());
    launch.watchdog.finish();
    match (sent, status) {
        (Ok(()), Some(Ok(s))) if s.success() => Ok(()),
        _ => Err(explain(host, &launch.stderr.lines(), "copying Terminal Rooster's helper there failed")),
    }
}

/// `ssh` running `script` on `host`, with what SSH needs to carry binary
/// data and to notice a dead connection. `ask`: what it needs to log in (a
/// key's passphrase, a password, a yes to a host's new key) it asks the
/// user, in the app; otherwise it never asks, and fails instead.
fn ssh(host: &str, script: &str, ask: bool) -> Command {
    let program = std::env::var_os(SSH_ENV).filter(|p| !p.is_empty()).unwrap_or_else(|| "ssh".into());
    let mut command = Command::new(program);
    command.args(["-T", "-e", "none"]);
    if ask {
        crate::askpass::let_ask(&mut command);
    } else {
        command.args(["-o", "BatchMode=yes"]);
    }
    command.args([
        "-o",
        "ConnectTimeout=20",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=4",
        "--",
        host,
        script,
    ]);
    command
}

/// [`Dialect::launch_command`] for `sh`. Run by the user's login shell,
/// whichever it is, so all of it goes to `sh`.
///
/// A host not yet known to run Windows is asked this way too, and cmd
/// there reads the line its own way before it fails on it: a `>` in it
/// names a file cmd then writes (`2>/dev/null` made a `\dev\null`), an `&`
/// or a `|` more for it to run. So the script holds none of these.
fn launch_script(binaries: &[&Binary], on_path: bool) -> String {
    let names: Vec<&str> = binaries.iter().map(|b| b.name.as_str()).collect();
    let fallback = match on_path {
        true => {
            // (`command -v` prints where the program is, or nothing.)
            let start = format!(r#"case "$(command -v {NAME})" in ?*) exec {NAME} {REMOTE_ARG};; esac"#);
            // With a helper for Windows here, a Windows host (whose POSIX
            // shell names its own layer) gets that one copied, rather than
            // start whichever it has on its `PATH`.
            if binaries.iter().any(|b| b.os == "windows") {
                format!(r#"case "$(uname -s)" in MINGW*) ;; MSYS*) ;; CYGWIN*) ;; *) {start};; esac; "#)
            } else {
                format!("{start}; ")
            }
        }
        false => String::new(),
    };
    let names = if names.is_empty() { NAME.to_owned() } else { names.join(" ") };
    format!(
        r#"exec sh -c 'for n in {names}; do b="$HOME/.terminalrooster/bin/$n"; if [ -x "$b" ]; then if touch "$b"; then :; fi; exec "$b" {REMOTE_ARG}; fi; done; {fallback}echo; echo "{} $(uname -sm)"'"#,
        wire::MISSING
    )
}

/// Refuses a host name `ssh` would take for an option, or that holds spaces.
pub fn check_host(host: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err("The host is empty.".into());
    }
    if host.starts_with('-') || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("{host:?} is not a host name ssh can take."));
    }
    Ok(())
}

/// Why connecting failed, from what SSH (or the helper) said last.
pub(crate) fn explain(host: &str, stderr: &[String], otherwise: &str) -> String {
    let said: Vec<&str> = stderr.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if said.iter().any(|l| l.contains("GLIBC")) {
        return format!(
            "Terminal Rooster's helper can't run on {host}: it was built for a newer Linux. Build a static one \
             (cargo xtask remote) or install a release build."
        );
    }
    if said.iter().any(|l| l.contains("Host key verification failed")) {
        // Where questions are shown, SSH asks about it when the user tries again.
        return if crate::askpass::enabled() {
            format!(
                "{host}'s host key isn't known yet, and wasn't accepted. Try again and accept it, or connect once \
                 with ssh {host} in a terminal."
            )
        } else {
            format!("{host}'s host key isn't known yet. Connect once with ssh {host} in a terminal to accept it.")
        };
    }
    match said.last() {
        Some(last) => format!("Could not connect to {host}: {last}"),
        None => format!("Could not connect to {host}: {otherwise}."),
    }
}

/// A helper to copy to hosts.
pub(crate) struct Binary {
    pub path: PathBuf,
    /// Its name on hosts: the version and a hash of its contents.
    pub name: String,
    /// The system and processor it is for (`linux`, `x86_64`).
    os: String,
    arch: String,
}

impl Binary {
    fn new(path: PathBuf, os: &str, arch: &str) -> Option<Binary> {
        use std::hash::Hasher;
        let bytes = std::fs::read(&path).ok()?;
        let mut h = std::hash::DefaultHasher::new();
        h.write(&bytes);
        // Windows starts a program by its extension.
        let exe = if os == "windows" { ".exe" } else { "" };
        let name = format!("{NAME}-{}-{:016x}{exe}", env!("CARGO_PKG_VERSION"), h.finish());
        Some(Binary { path, name, os: os.to_owned(), arch: arch.to_owned() })
    }

    /// Whether a host that says it is `system` can run it: what `uname -sm`
    /// prints there (`Linux x86_64`), or `Windows` and its processor as
    /// Windows names it (`Windows AMD64`).
    fn runs_on(&self, system: &str) -> bool {
        let mut parts = system.split_whitespace();
        let os = parts.next().unwrap_or("").to_lowercase();
        let os = match os.as_str() {
            "darwin" => "macos",
            // A POSIX shell on Windows names its own layer, with Windows'
            // version: `MINGW64_NT-10.0-26100` (Git Bash), `MSYS_NT-…`.
            layer if ["mingw", "msys", "cygwin"].iter().any(|l| layer.starts_with(l)) => "windows",
            other => other,
        };
        let arch = parts.next().unwrap_or("").to_lowercase();
        let arch = match arch.as_str() {
            "arm64" => "aarch64",
            "amd64" => "x86_64",
            other => other,
        };
        os == self.os && arch == self.arch
    }
}

/// The helpers this computer has to copy to hosts, one per system and
/// processor, found once (see [`candidates`]): those that come with it for
/// every system, and for a host like this computer also
/// `terminalrooster-remote` next to this program, or this program itself.
pub(crate) fn local_binaries() -> &'static [Binary] {
    static FOUND: OnceLock<Vec<Binary>> = OnceLock::new();
    FOUND.get_or_init(|| {
        let found = find_binaries();
        for b in &found {
            tracing::info!(binary = %b.path.display(), name = %b.name, os = %b.os, arch = %b.arch, "remote helper to copy");
        }
        if found.is_empty() {
            tracing::info!("no remote helper to copy to hosts");
        }
        found
    })
}

fn find_binaries() -> Vec<Binary> {
    if let Some(path) = std::env::var_os(BINARY_ENV).filter(|p| !p.is_empty()) {
        return Binary::new(PathBuf::from(path), std::env::consts::OS, std::env::consts::ARCH).into_iter().collect();
    }
    let Some(exe) = std::env::current_exe().ok() else { return Vec::new() };
    let mut found: Vec<Binary> = Vec::new();
    for (path, os, arch) in candidates(&exe) {
        // The first for each system and processor.
        if path.is_file() && !found.iter().any(|b| b.os == os && b.arch == arch) {
            found.extend(Binary::new(path, os, arch));
        }
    }
    found
}

/// Where a helper to copy may be, for the program `exe`, with the system
/// and processor each is for; the first there is for a system and processor
/// is the one used.
///
/// One for another system is named after it,
/// `terminalrooster-remote-<system>-<processor>` (`.exe` for Windows): next
/// to the program (the Windows installer), in `../lib/terminalrooster` (the
/// Linux packages), or in `helpers` in a build's target folder, where `cargo
/// xtask remote` gathers them. Or it is where cargo puts what it builds for
/// that target.
fn candidates(exe: &Path) -> Vec<(PathBuf, &'static str, &'static str)> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let Some(dir) = exe.parent() else { return Vec::new() };
    let mut candidates = Vec::new();
    let beside = dir.join(format!("{NAME}{}", std::env::consts::EXE_SUFFIX));
    // On Windows and macOS the helper next to this program is this build's:
    // it comes before one left in a target's folder. (For Linux a static
    // build comes first wherever it is: it runs on any Linux.)
    let beside_first = cfg!(any(windows, target_os = "macos"));
    if beside_first {
        candidates.push((beside.clone(), os, arch));
    }
    // Each system, how its programs end, and its Rust targets, less the processor.
    let systems: [(&str, &str, &[&str]); 3] = [
        ("linux", "", &["unknown-linux-musl"]),
        ("windows", ".exe", &["pc-windows-msvc", "pc-windows-gnu", "pc-windows-gnullvm"]),
        ("macos", "", &["apple-darwin"]),
    ];
    for other_arch in ["x86_64", "aarch64"] {
        for (other_os, suffix, targets) in systems {
            let file = format!("{NAME}-{other_os}-{other_arch}{suffix}");
            candidates.push((dir.join(&file), other_os, other_arch));
            candidates.push((dir.join("../lib/terminalrooster").join(&file), other_os, other_arch));
            let Some(target) = dir.parent() else { continue };
            for rust_target in targets {
                for profile in ["release", "debug"] {
                    let folder = target.join(format!("{other_arch}-{rust_target}")).join(profile);
                    candidates.push((folder.join(format!("{NAME}{suffix}")), other_os, other_arch));
                }
            }
            candidates.push((target.join("helpers").join(&file), other_os, other_arch));
        }
    }
    if !beside_first {
        candidates.push((beside, os, arch));
    }
    // Not on Windows, where the app is built without a console: only the
    // helper's own program is copied from there.
    if cfg!(unix) {
        candidates.push((exe.to_owned(), os, arch));
    }
    candidates
}

/// Keeps a console program from opening a window of its own on Windows.
fn no_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Where the remote helper keeps its files on its host: `~/.terminalrooster`,
/// unless `TERMINALROOSTER_REMOTE_DIR` says otherwise.
pub(crate) fn remote_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("TERMINALROOSTER_REMOTE_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    let home = directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()).unwrap_or_default();
    home.join(".terminalrooster")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_that_look_like_options_are_refused() {
        assert!(check_host("droplet").is_ok());
        assert!(check_host("me@10.0.0.2").is_ok());
        assert!(check_host("ssh://me@example.com:2222").is_ok());
        assert!(check_host("-oProxyCommand=x").is_err());
        assert!(check_host("a b").is_err());
        assert!(check_host("").is_err());
    }

    #[test]
    fn binaries_match_hosts() {
        let b = Binary { path: "x".into(), name: "n".into(), os: "linux".into(), arch: "x86_64".into() };
        assert!(b.runs_on("Linux x86_64"));
        assert!(b.runs_on("Linux amd64"));
        assert!(!b.runs_on("Linux aarch64"));
        assert!(!b.runs_on("Darwin arm64"));
        let mac = Binary { path: "x".into(), name: "n".into(), os: "macos".into(), arch: "aarch64".into() };
        assert!(mac.runs_on("Darwin arm64"));
        // Windows, as its own shells and as a POSIX shell there say it.
        let win = Binary { path: "x".into(), name: "n.exe".into(), os: "windows".into(), arch: "x86_64".into() };
        assert!(win.runs_on("Windows AMD64"));
        assert!(win.runs_on("MINGW64_NT-10.0-26100 x86_64"));
        assert!(win.runs_on("MSYS_NT-10.0-19045 x86_64"));
        assert!(!win.runs_on("Windows ARM64"));
        assert!(!win.runs_on("Linux x86_64") && !b.runs_on("Windows AMD64"));
    }

    /// Lays out empty helpers under a folder, and says which of them the
    /// program there would copy to each kind of host.
    fn chosen(exe: &str, files: &[&str]) -> std::collections::BTreeMap<String, String> {
        let dir = tempfile::tempdir().unwrap();
        for file in files.iter().chain([&exe]) {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, file).unwrap();
        }
        let mut chosen = std::collections::BTreeMap::new();
        for (path, os, arch) in candidates(&dir.path().join(exe)) {
            if let Ok(file) = std::fs::read_to_string(path) {
                chosen.entry(format!("{os} {arch}")).or_insert(file);
            }
        }
        chosen
    }

    #[test]
    fn a_helper_for_every_system_is_found() {
        let named = [
            ("linux x86_64", "terminalrooster-remote-linux-x86_64"),
            ("linux aarch64", "terminalrooster-remote-linux-aarch64"),
            ("macos x86_64", "terminalrooster-remote-macos-x86_64"),
            ("macos aarch64", "terminalrooster-remote-macos-aarch64"),
            ("windows x86_64", "terminalrooster-remote-windows-x86_64.exe"),
            ("windows aarch64", "terminalrooster-remote-windows-aarch64.exe"),
        ];
        // Next to the app, where the Linux packages have them, and where
        // `cargo xtask remote` puts them.
        for (exe, folder) in [
            ("app/terminalrooster", "app"),
            ("usr/bin/terminalrooster", "usr/lib/terminalrooster"),
            ("target/release/terminalrooster", "target/helpers"),
            ("target/debug/terminalrooster", "target/helpers"),
        ] {
            let files: Vec<String> = named.iter().map(|(_, file)| format!("{folder}/{file}")).collect();
            let chosen = chosen(exe, &files.iter().map(String::as_str).collect::<Vec<_>>());
            for ((system, _), file) in named.iter().zip(&files) {
                assert_eq!(chosen.get(*system), Some(file), "{exe}: {system}");
            }
            assert_eq!(chosen.len(), named.len(), "{chosen:?}");
        }
    }

    #[test]
    fn what_cargo_built_for_a_target_is_found() {
        for (system, built) in [
            ("linux aarch64", "target/aarch64-unknown-linux-musl/release/terminalrooster-remote"),
            ("macos x86_64", "target/x86_64-apple-darwin/release/terminalrooster-remote"),
            ("windows x86_64", "target/x86_64-pc-windows-msvc/release/terminalrooster-remote.exe"),
            ("windows x86_64", "target/x86_64-pc-windows-gnu/release/terminalrooster-remote.exe"),
            ("windows aarch64", "target/aarch64-pc-windows-gnullvm/release/terminalrooster-remote.exe"),
        ] {
            let chosen = chosen("target/release/terminalrooster", &[built]);
            assert_eq!(chosen.get(system).map(String::as_str), Some(built));
        }
    }

    #[test]
    fn a_host_like_this_computer_gets_this_builds_helper() {
        let like_this = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
        let suffix = std::env::consts::EXE_SUFFIX;
        let beside = format!("target/release/terminalrooster-remote{suffix}");
        let gathered = format!("target/helpers/terminalrooster-remote-{}{suffix}", like_this.replace(' ', "-"));
        let both = chosen("target/release/terminalrooster", &[&beside, &gathered]);
        // On Linux the static one, which runs on any other.
        let expected = if cfg!(target_os = "linux") { &gathered } else { &beside };
        assert_eq!(both.get(&like_this), Some(expected));
        // With none at all, the app itself, where it can be one.
        let alone = chosen("target/release/terminalrooster", &[]);
        assert_eq!(alone.contains_key(&like_this), cfg!(unix), "{alone:?}");
        assert!(alone.len() <= 1, "{alone:?}");
    }

    #[test]
    fn a_helper_for_windows_is_named_as_a_program_there() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("helper");
        std::fs::write(&file, "the helper").unwrap();
        let linux = Binary::new(file.clone(), "linux", "x86_64").unwrap();
        let windows = Binary::new(file, "windows", "x86_64").unwrap();
        assert!(linux.name.starts_with("terminalrooster-remote-") && !linux.name.ends_with(".exe"), "{}", linux.name);
        assert_eq!(windows.name, format!("{}.exe", linux.name));
        // A POSIX shell may be one on Windows; PowerShell is only there.
        assert!(Dialect::Sh.can_start(&linux) && Dialect::Sh.can_start(&windows));
        assert!(Dialect::PowerShell.can_start(&windows) && !Dialect::PowerShell.can_start(&linux));
        // Whose own shells are asked which way: with no helper here for
        // those, a host's own on its PATH is started.
        assert!(Dialect::Sh.is_for(&linux) && !Dialect::Sh.is_for(&windows));
        assert!(Dialect::PowerShell.is_for(&windows) && !Dialect::PowerShell.is_for(&linux));
    }

    #[test]
    fn the_launch_script_has_no_single_quotes_inside() {
        let b = |n: &str| Binary { path: "x".into(), name: n.into(), os: "".into(), arch: "".into() };
        let (one, other) = (b("terminalrooster-remote-1-2"), b("terminalrooster-remote-1-3"));
        let two = [&one, &other];
        let win = Binary { path: "x".into(), name: "w.exe".into(), os: "windows".into(), arch: "x86_64".into() };
        let scripts = [
            launch_script(&two, false),
            launch_script(&two, true),
            launch_script(&[], true),
            launch_script(&[&win], true),
        ];
        for script in &scripts {
            let inner = script.strip_prefix("exec sh -c '").and_then(|s| s.strip_suffix('\'')).unwrap();
            assert!(!inner.contains('\''), "{script}");
            // Nothing cmd would act on, should it be the one to read it.
            assert!(!script.contains(['<', '>', '|', '&', '%', '^']), "{script}");
        }
        assert!(launch_script(&[], true).contains("command -v terminalrooster-remote"));
        assert!(!launch_script(&two, false).contains("command -v"));
        assert!(launch_script(&two, false).contains("for n in terminalrooster-remote-1-2 terminalrooster-remote-1-3;"));
        // The helpers copied from here first, then the host's own.
        let both = launch_script(&two, true);
        assert!(both.find("for n in terminalrooster-remote-1-2").unwrap() < both.find("command -v").unwrap());
        assert_eq!(
            launch_script(&[], true),
            r#"exec sh -c 'for n in terminalrooster-remote; do b="$HOME/.terminalrooster/bin/$n"; if [ -x "$b" ]; then if touch "$b"; then :; fi; exec "$b" remote; fi; done; case "$(command -v terminalrooster-remote)" in ?*) exec terminalrooster-remote remote;; esac; echo; echo "TERMINALROOSTER-MISSING $(uname -sm)"'"#
        );
        // With a helper for Windows here, a Windows host's own is passed
        // by: it gets this one.
        assert!(!both.contains("MINGW"), "{both}");
        assert!(scripts[3].contains(r#"case "$(uname -s)" in MINGW*) ;; MSYS*) ;; CYGWIN*) ;; *) case "$(command -v"#));
    }

    /// What [`powershell`] made of a script, read back.
    fn decoded(command: &str) -> String {
        use base64::Engine;
        let encoded = command.strip_prefix("powershell -NoProfile -NonInteractive -EncodedCommand ").expect(command);
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        let units: Vec<u16> = bytes.chunks(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn what_windows_is_asked_holds_nothing_for_a_shell_to_read() {
        let b = |n: &str| Binary { path: "x".into(), name: n.into(), os: "windows".into(), arch: "x86_64".into() };
        let (one, other) = (b("terminalrooster-remote-1-2.exe"), b("terminalrooster-remote-1-3.exe"));
        let commands = [
            Dialect::PowerShell.launch_command(&[&one, &other], false),
            Dialect::PowerShell.launch_command(&[], true),
            Dialect::PowerShell.copy_command(&one.name, 1234),
        ];
        // Whichever shell runs it, cmd or PowerShell, takes it as words.
        for command in &commands {
            let plain = |c: char| c.is_ascii_alphanumeric() || " -+/=".contains(c);
            assert!(command.chars().all(plain), "{command}");
        }
        let launch = decoded(&commands[0]);
        assert!(launch.contains("foreach ($n in 'terminalrooster-remote-1-2.exe', 'terminalrooster-remote-1-3.exe')"));
        assert!(launch.contains("& $b remote; exit $LASTEXITCODE") && !launch.contains("Get-Command"), "{launch}");
        // Why a helper could not be started is said in a line, and it fails.
        assert!(launch.contains("catch { $e = $_.Exception;") && launch.contains("exit 1 }"), "{launch}");
        assert!(
            launch.ends_with(
                "[Console]::Out.WriteLine('TERMINALROOSTER-MISSING Windows ' + $env:PROCESSOR_ARCHITECTURE)"
            )
        );
        // Without a helper here to copy, one on the host's PATH is started.
        let on_path = decoded(&commands[1]);
        assert!(on_path.contains("foreach ($n in @())"), "{on_path}");
        assert!(on_path.contains("Get-Command terminalrooster-remote -CommandType Application"), "{on_path}");
        let copy = decoded(&commands[2]);
        assert!(copy.contains("if ($l -ne 1234)") && copy.contains("'terminalrooster-remote-1-2.exe'"), "{copy}");
        assert!(copy.contains("GetFiles($d, 'terminalrooster-remote-*')"), "{copy}");
    }

    #[test]
    fn errors_say_what_ssh_said() {
        let said = vec!["".into(), "me@droplet: Permission denied (publickey).".into()];
        assert_eq!(
            explain("droplet", &said, "x"),
            "Could not connect to droplet: me@droplet: Permission denied (publickey)."
        );
        assert!(
            explain("d", &["/lib64/libc.so.6: version `GLIBC_2.40' not found".into()], "x").contains("newer Linux")
        );
        assert_eq!(explain("d", &[], "it closed"), "Could not connect to d: it closed.");
    }
}
