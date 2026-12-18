//! TerminalRooster's side of a helper: starting one, connecting to it, and
//! sending it the user's input.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use super::proto::{self, ConnInfo, FrameReader, Hello, Paused, Refusal, Spec, Welcome};
use crate::session::GridSize;
use crate::session::key_question::Said;

/// How long a new helper gets to start its program and listen.
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a helper gets to answer a client's hello.
const WELCOME_TIMEOUT: Duration = Duration::from_secs(5);

/// How to start a helper process: TerminalRooster's own executable with a
/// `host` argument, say. The helper reads its [`Spec`] from standard input.
#[derive(Clone, Debug)]
pub struct HostCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Starts a helper that runs `spec` and returns how to reach it, once it
/// listens. The helper is not a child that ends with this process: it runs
/// on when TerminalRooster quits. Blocks until it is ready.
pub(crate) fn start(cmd: &HostCommand, spec: &Spec, cwd: &Path) -> io::Result<ConnInfo> {
    // Not started in the terminal's folder: the helper would keep it from
    // being deleted after the terminal moved on.
    let (mut stdin, stdout) = spawn_detached(cmd, cwd)?;
    let input = serde_json::to_vec(spec)?;
    stdin.write_all(&input)?;
    drop(stdin);

    // Waits for its "ready" line on another thread, so a stuck helper
    // can't hold this one forever.
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        // Lines before it are someone else's (a test harness's, say).
        let ready = BufReader::new(stdout).lines().any(|line| line.is_ok_and(|l| l.trim() == "ready"));
        let _ = tx.send(ready);
    });
    let ready = rx.recv_timeout(START_TIMEOUT);
    match ready {
        Ok(true) => {}
        Ok(false) => return Err(io::Error::other("the helper ended as it started (see its log)")),
        Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "the helper didn't start")),
    }
    proto::read_conn(&spec.conn_file).ok_or_else(|| io::Error::other("the helper didn't say where it listens"))
}

/// What a new helper reads its [`Spec`] from, and what it says it is ready on.
type HelperPipes = (Box<dyn Write + Send>, Box<dyn io::Read + Send>);

/// Starts the helper in `cwd`, on its own: no console, out of
/// TerminalRooster's Ctrl+C group, and out of any job that ends its
/// processes with it (when allowed to leave). It gets nothing of this
/// process's but the pipes made for it (see [`detached`]).
#[cfg(windows)]
fn spawn_detached(cmd: &HostCommand, cwd: &Path) -> io::Result<HelperPipes> {
    let (stdin, stdout) = detached::spawn(cmd, cwd)?;
    Ok((Box::new(stdin), Box::new(stdout)))
}

/// Starts the helper in `cwd`, on its own: out of TerminalRooster's
/// process group, so signals to it pass by.
#[cfg(unix)]
fn spawn_detached(cmd: &HostCommand, cwd: &Path) -> io::Result<HelperPipes> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut command = Command::new(&cmd.program);
    command
        .args(&cmd.args)
        .envs(cmd.env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = command.spawn()?;
    let stdin = child.stdin.take().ok_or_else(|| io::Error::other("no stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?;
    // Reaps it when it ends, so it doesn't linger as a zombie meanwhile.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok((Box::new(stdin), Box::new(stdout)))
}

/// Starting a helper on Windows.
///
/// A process started the usual way there inherits every handle of its
/// parent that may be inherited, not just the three it is given as its
/// standard streams: among them the parent's own. A helper outlives what
/// started it, and would hold those open for as long as its terminal runs.
/// The remote helper's are the SSH connection's, which then never looks
/// closed to the other end; a test's are the pipe its output goes down.
/// So a helper is started with a list of the handles it gets, which the
/// standard library has no way to give yet.
#[cfg(windows)]
mod detached {
    use std::ffi::{OsStr, OsString};
    use std::io::{self, PipeReader, PipeWriter};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::path::Path;

    use windows_sys::Win32::Foundation::{
        CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_ACCESS_DENIED, HANDLE,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute,
    };

    use super::HostCommand;

    /// Starts `cmd` in `cwd`; returns what it reads as its standard input,
    /// and its standard output. Its errors go nowhere.
    pub(super) fn spawn(cmd: &HostCommand, cwd: &Path) -> io::Result<(PipeWriter, PipeReader)> {
        let (their_stdin, our_stdin) = io::pipe()?;
        let (our_stdout, their_stdout) = io::pipe()?;
        let nowhere = std::fs::OpenOptions::new().write(true).open("NUL")?;
        // Copies the helper may inherit, kept no longer than starting it
        // takes. A program another thread starts in that moment the usual
        // way may get them too (nothing here can make it wait): it then
        // holds the helper's pipes for as long as it runs, so a helper that
        // ends as it starts is only noticed when the wait for it runs out.
        let theirs = [inheritable(&their_stdin)?, inheritable(&their_stdout)?, inheritable(&nowhere)?];
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        match create(cmd, cwd, &theirs, flags | CREATE_BREAKAWAY_FROM_JOB) {
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                tracing::warn!(
                    "may not leave the job TerminalRooster runs in; the terminal ends if that job ends its processes"
                );
                create(cmd, cwd, &theirs, flags)?;
            }
            started => started?,
        }
        Ok((our_stdin, our_stdout))
    }

    /// A copy of `handle` that a new process may inherit.
    fn inheritable(handle: &impl AsRawHandle) -> io::Result<OwnedHandle> {
        let mut copy: HANDLE = std::ptr::null_mut();
        // SAFETY: `handle` is open while it is borrowed; the copy is a new
        // handle of this process, owned from here on.
        unsafe {
            let me = GetCurrentProcess();
            if DuplicateHandle(me, handle.as_raw_handle() as HANDLE, me, &mut copy, 0, 1, DUPLICATE_SAME_ACCESS) == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedHandle::from_raw_handle(copy as RawHandle))
        }
    }

    /// Starts the process, with `stdio` as its standard input, output and
    /// error, and no other handle of this process.
    fn create(cmd: &HostCommand, cwd: &Path, stdio: &[OwnedHandle; 3], flags: u32) -> io::Result<()> {
        let program = wide(cmd.program.as_os_str());
        let mut line = command_line(cmd.program.as_os_str(), &cmd.args);
        let environment = environment(&cmd.env);
        let cwd = wide(cwd.as_os_str());
        let handles: [HANDLE; 3] = [0, 1, 2].map(|i: usize| stdio[i].as_raw_handle() as HANDLE);

        // The list's memory, which Windows lays out: asked for its size first.
        let mut size = 0;
        // SAFETY: asks for the size only; the call fails and says it.
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        let mut memory = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list: LPPROC_THREAD_ATTRIBUTE_LIST = memory.as_mut_ptr().cast();
        // SAFETY: `memory` is as large as asked for (aligned as pointers
        // are), and lives until the list is deleted below.
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `list` was initialised for one attribute; `handles` is
        // what this attribute takes, and outlives the list.
        let listed = unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(&handles),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        let started = if listed == 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: all zeros is a valid value of these plain C structs.
            let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = handles[0];
            startup.StartupInfo.hStdOutput = handles[1];
            startup.StartupInfo.hStdError = handles[2];
            startup.lpAttributeList = list;
            // SAFETY: as above.
            let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: the strings end with a zero and live through the
            // call, `line` may be written to, the environment is a block of
            // UTF-16 as the flag says, and `startup` is the extended
            // structure the flag says it is.
            let created = unsafe {
                CreateProcessW(
                    program.as_ptr(),
                    line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    flags | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                    environment.as_ptr().cast(),
                    cwd.as_ptr(),
                    &startup.StartupInfo,
                    &mut process,
                )
            };
            if created == 0 {
                Err(io::Error::last_os_error())
            } else {
                // SAFETY: both are handles of the new process, this
                // process's to close. The helper runs on by itself.
                unsafe {
                    CloseHandle(process.hThread);
                    CloseHandle(process.hProcess);
                }
                Ok(())
            }
        };
        // SAFETY: `list` was initialised above.
        unsafe { DeleteProcThreadAttributeList(list) };
        started
    }

    /// `text` in UTF-16, ending with a zero.
    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    /// The program and its arguments as one command line, quoted the way
    /// programs (the C runtime, and Rust's) take it apart again.
    fn command_line(program: &OsStr, args: &[String]) -> Vec<u16> {
        let mut line: Vec<u16> = Vec::new();
        // A path holds no quotes.
        line.push(u16::from(b'"'));
        line.extend(program.encode_wide());
        line.push(u16::from(b'"'));
        for arg in args {
            line.push(u16::from(b' '));
            quote(arg, &mut line);
        }
        line.push(0);
        line
    }

    /// Adds `arg` to a command line as one argument.
    fn quote(arg: &str, line: &mut Vec<u16>) {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            line.extend(arg.encode_utf16());
            return;
        }
        line.push(u16::from(b'"'));
        // Backslashes count only before a quote: there, each is doubled.
        let mut backslashes = 0;
        for unit in arg.encode_utf16() {
            if unit == u16::from(b'\\') {
                backslashes += 1;
            } else {
                if unit == u16::from(b'"') {
                    line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes + 1));
                }
                backslashes = 0;
            }
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(u16::from(b'\\'), backslashes));
        line.push(u16::from(b'"'));
    }

    /// This process's environment with `changes` made to it, as the block
    /// Windows takes: `name=value` each ending with a zero, and one more.
    fn environment(changes: &[(String, String)]) -> Vec<u16> {
        let mut vars: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        for (name, value) in changes {
            // Names are the same whatever their case.
            vars.retain(|(have, _)| !have.to_string_lossy().eq_ignore_ascii_case(name));
            vars.push((name.into(), value.into()));
        }
        let mut block: Vec<u16> = Vec::new();
        for (name, value) in vars {
            block.extend(name.encode_wide());
            block.push(u16::from(b'='));
            block.extend(value.encode_wide());
            block.push(0);
        }
        // An empty one still ends with two zeros.
        if block.is_empty() {
            block.push(0);
        }
        block.push(0);
        block
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn line(args: &[&str]) -> String {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            let line = command_line(OsStr::new(r"C:\Program Files\x.exe"), &args);
            assert_eq!(line.last(), Some(&0));
            String::from_utf16(&line[..line.len() - 1]).unwrap()
        }

        #[test]
        fn arguments_are_quoted_as_programs_read_them() {
            assert_eq!(line(&["host"]), r#""C:\Program Files\x.exe" host"#);
            assert_eq!(line(&["a b", ""]), r#""C:\Program Files\x.exe" "a b" """#);
            assert_eq!(line(&[r"C:\dir\", r"C:\a dir\"]), r#""C:\Program Files\x.exe" C:\dir\ "C:\a dir\\""#);
            assert_eq!(line(&[r#"say "hi""#, r#"a\"b"#]), r#""C:\Program Files\x.exe" "say \"hi\"" "a\\\"b""#);
        }

        #[test]
        fn the_environment_is_this_ones_with_the_changes() {
            let block = environment(&[("TERMROOST_DETACHED_TEST".into(), "yes".into()), ("path".into(), "X".into())]);
            assert_eq!(block[block.len() - 2..], [0, 0]);
            let vars: Vec<String> =
                block[..block.len() - 2].split(|unit| *unit == 0).map(String::from_utf16_lossy).collect();
            assert!(vars.contains(&"TERMROOST_DETACHED_TEST=yes".to_owned()));
            let paths: Vec<&String> = vars.iter().filter(|var| var.to_ascii_lowercase().starts_with("path=")).collect();
            assert_eq!(paths, [&"path=X".to_owned()], "a name is the same whatever its case");
        }
    }
}

/// What a terminal reads its helper's frames from: a connection to it, or
/// a channel to one on a remote host (see [`crate::remote`]).
pub(crate) trait Duplex: io::Read + Send {
    /// As [`TcpStream::set_read_timeout`]: a read that waits longer fails
    /// with `WouldBlock` or `TimedOut`.
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
}

impl Duplex for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }
}

/// What a terminal writes its frames to; see [`Duplex`].
pub(crate) trait LinkWriter: Write + Send {
    /// Ends the connection, both ways.
    fn close(&mut self);
}

impl LinkWriter for TcpStream {
    fn close(&mut self) {
        let _ = self.shutdown(Shutdown::Both);
    }
}

/// A connection to a helper, attached.
pub(crate) struct Connection {
    /// `None` while another client shows the terminal: this one waits
    /// (a `WELCOME` comes when its turn does).
    pub welcome: Option<Welcome>,
    /// How far the shell last said it is with asking for an API key.
    pub key: Option<Said>,
    pub reader: FrameReader<Box<dyn Duplex>>,
    pub writer: Box<dyn LinkWriter>,
}

pub(crate) enum Connected {
    Attached(Connection),
    Refused(Refusal),
}

/// Connects to a helper and attaches, at `size`. `steal` and `stay`: see
/// [`Hello`].
pub(crate) fn connect(info: &ConnInfo, steal: bool, stay: bool, size: GridSize) -> io::Result<Connected> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, info.port));
    let stream = TcpStream::connect_timeout(&addr, WELCOME_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(WELCOME_TIMEOUT))?;
    let mut writer = stream.try_clone()?;
    let hello = Hello { token: info.token.clone(), version: proto::VERSION, steal, stay, size };
    proto::write_json(&mut writer, proto::HELLO, &hello)?;
    answer(Box::new(stream), Box::new(writer))
}

/// Reads the helper's answer to a hello sent on `reader`'s connection
/// (here, or by the remote helper for a channel), within the time a
/// helper gets to answer, which `reader` must be set to already.
pub(crate) fn answer(reader: Box<dyn Duplex>, writer: Box<dyn LinkWriter>) -> io::Result<Connected> {
    let mut reader = FrameReader::new(reader);
    let (welcome, key) = match reader.next()? {
        Some(f) if f.kind == proto::WELCOME => {
            let welcome: Welcome = proto::parse(&f.payload)?;
            let key = welcome.key;
            (Some(welcome), key)
        }
        // (Empty from helpers of older versions.)
        Some(f) if f.kind == proto::PAUSED => (None, proto::parse::<Paused>(&f.payload).unwrap_or_default().key),
        Some(f) if f.kind == proto::REFUSED => return Ok(Connected::Refused(proto::parse(&f.payload)?)),
        _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "not a terminal helper")),
    };
    reader.get_ref().set_read_timeout(None)?;
    Ok(Connected::Attached(Connection { welcome, key, reader, writer }))
}

/// Asks the helper of `info` to end its program, without attaching.
pub(crate) fn end(info: &ConnInfo) -> io::Result<()> {
    let size = GridSize::default();
    match connect(info, true, false, size)? {
        Connected::Attached(mut c) => {
            proto::write_frame(&mut c.writer, proto::END, &[])?;
            c.writer.close();
            Ok(())
        }
        Connected::Refused(r) => Err(io::Error::other(format!("refused: {r:?}"))),
    }
}

enum LinkMsg {
    Frame(u8, Vec<u8>),
    /// Disconnect (the helper runs on).
    Detach,
    /// The connection broke: give the queue back for the next one.
    Interrupt,
}

/// Sends to a helper. What is sent before the connection is made waits for
/// it; what is sent after it broke is dropped.
#[derive(Clone)]
pub(crate) struct HostLink {
    tx: Sender<LinkMsg>,
    /// Set once the connection is left on purpose: its end is no news.
    detached: Arc<AtomicBool>,
}

impl HostLink {
    /// A link, and what its writer takes the messages from once connected.
    pub fn new() -> (HostLink, LinkQueue) {
        let (tx, rx) = mpsc::channel();
        (HostLink { tx, detached: Arc::new(AtomicBool::new(false)) }, LinkQueue { rx, held: Vec::new() })
    }

    pub fn input(&self, bytes: Vec<u8>) {
        let _ = self.tx.send(LinkMsg::Frame(proto::INPUT, bytes));
    }

    pub fn resize(&self, size: GridSize) {
        if let Ok(json) = serde_json::to_vec(&size) {
            let _ = self.tx.send(LinkMsg::Frame(proto::RESIZE, json));
        }
    }

    /// Shows the terminal here again, in place of the client showing it now.
    pub fn take(&self) {
        let _ = self.tx.send(LinkMsg::Frame(proto::TAKE, Vec::new()));
    }

    /// Ends the program, and with it the helper.
    pub fn end(&self) {
        self.detached.store(true, Ordering::Release);
        let _ = self.tx.send(LinkMsg::Frame(proto::END, Vec::new()));
        let _ = self.tx.send(LinkMsg::Detach);
    }

    /// Leaves the helper running without this client.
    pub fn detach(&self) {
        self.detached.store(true, Ordering::Release);
        let _ = self.tx.send(LinkMsg::Detach);
    }

    pub fn is_detached(&self) -> bool {
        self.detached.load(Ordering::Acquire)
    }

    /// Stops the writer, which gives its queue back (see [`LinkQueue::run`]).
    pub fn interrupt(&self) {
        let _ = self.tx.send(LinkMsg::Interrupt);
    }
}

/// The messages of a [`HostLink`], for its writer thread.
pub(crate) struct LinkQueue {
    rx: Receiver<LinkMsg>,
    /// Frames kept from a connection that broke, sent first on the next.
    held: Vec<(u8, Vec<u8>)>,
}

impl LinkQueue {
    /// Sends the link's messages over `writer` until it detaches, the link
    /// is dropped, the connection breaks or the link is interrupted. Run it
    /// on a thread of its own. Gives the queue back unless the link is done
    /// with: for another connection, once a broken one is made again.
    pub fn run(mut self, mut writer: Box<dyn LinkWriter>) -> Option<LinkQueue> {
        let held = std::mem::take(&mut self.held);
        let mut held = held.into_iter();
        while let Some((kind, payload)) = held.next() {
            if let Err(e) = proto::write_frame(&mut writer, kind, &payload) {
                tracing::debug!(error = %e, "helper connection broke");
                self.held = std::iter::once((kind, payload)).chain(held).collect();
                writer.close();
                return Some(self);
            }
        }
        let back = loop {
            match self.rx.recv() {
                Ok(LinkMsg::Frame(kind, payload)) => {
                    if let Err(e) = proto::write_frame(&mut writer, kind, &payload) {
                        tracing::debug!(error = %e, "helper connection broke");
                        // Kept for the next connection, if one is made.
                        self.held.push((kind, payload));
                        break true;
                    }
                }
                Ok(LinkMsg::Interrupt) => break true,
                Ok(LinkMsg::Detach) | Err(_) => break false,
            }
        };
        writer.close();
        back.then_some(self)
    }

    /// Readies the queue for another connection after one broke: what was
    /// typed meanwhile goes out on it (as SSH sends what was typed while it
    /// stalled), unless `drop_typed` (it would go to another program than
    /// it was typed for); interruptions of the broken one are dropped.
    /// Returns whether the link is still wanted: `false` once it detached or
    /// ended.
    pub fn recover(&mut self, drop_typed: bool) -> bool {
        if drop_typed {
            self.held.clear();
        }
        loop {
            match self.rx.try_recv() {
                Ok(LinkMsg::Frame(..)) if drop_typed => {}
                Ok(LinkMsg::Frame(kind, payload)) => self.held.push((kind, payload)),
                Ok(LinkMsg::Interrupt) => {}
                Ok(LinkMsg::Detach) | Err(mpsc::TryRecvError::Disconnected) => return false,
                Err(mpsc::TryRecvError::Empty) => return true,
            }
        }
    }
}
