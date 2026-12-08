//! Passwords and passphrases git asks for, answered in the app.
//!
//! git (for HTTPS logins) and ssh (for key passphrases, passwords and new
//! host keys) run without a terminal, so they ask an "askpass" program
//! instead. Once a front end calls [`enable`], `GIT_ASKPASS` and
//! `SSH_ASKPASS` point at the app's own executable, which [`run_helper`]
//! turns into a small client: it hands the question to the app over a
//! loopback connection (with a token only git's environment knows), the app
//! shows it (see [`Prompt`]), and the answer goes back to git or ssh on the
//! helper's standard output.
//!
//! Only git commands that run off the UI thread may ask (see
//! `git::let_ask`): a question asked while the UI thread waits for git
//! could never be shown. The others fail instead of asking, as before.
//!
//! The `ssh` that connects to a remote host asks the same way (see
//! [`crate::remote`]), and so does git on that host: its helper there is the
//! app for git's questions, and passes each on over the connection to be
//! shown here (see [`ask_here`]).
//!
//! A question whose asker ended meanwhile (git was stopped for taking too
//! long, say) is withdrawn: see [`Prompt::withdrawn`].

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::host::proto::{new_token, token_matches};

/// Where the helper finds the app (`127.0.0.1:<port>`).
const ADDR_ENV: &str = "TERMINALROOSTER_ASKPASS";
const TOKEN_ENV: &str = "TERMINALROOSTER_ASKPASS_TOKEN";
/// Longer requests are taken for garbage.
const MAX_REQUEST: u64 = 64 << 10;

struct Broker {
    helper: PathBuf,
    addr: SocketAddr,
    token: String,
    /// Where questions go to be shown.
    prompts: async_channel::Sender<Prompt>,
    ids: AtomicU64,
}

/// How often a question waiting for its answer looks whether its asker is
/// still there.
const ASKER_POLL: Duration = Duration::from_millis(250);

static BROKER: OnceLock<Broker> = OnceLock::new();

/// A question from git or ssh, waiting for an answer. Answer it with
/// [`Prompt::answer`] or [`Prompt::cancel`]; one dropped unanswered (every
/// copy of it) counts as cancelled.
#[derive(Clone, Debug)]
pub struct Prompt {
    /// Tells prompts apart (they come one after another).
    pub id: u64,
    /// The question as git or ssh put it; may span lines (a new host key).
    pub text: String,
    pub kind: PromptKind,
    /// The process that asks (ssh, or git), to tell a question asked again
    /// from the same one asked by another; 0 when not known.
    pub asker: u32,
    /// The remote host it was asked on; `None`: on this computer.
    pub origin: Option<String>,
    reply: async_channel::Sender<Option<String>>,
    gone: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptKind {
    /// A password or passphrase: not shown as it is typed.
    Secret,
    /// Shown as typed: a user name.
    Text,
    /// Yes or no: connecting to a host whose key is new, or allowing a key's use.
    YesNo,
}

impl Prompt {
    /// Sends `answer` back (for [`PromptKind::YesNo`], any answer means yes).
    pub fn answer(&self, answer: String) {
        let answer = if self.kind == PromptKind::YesNo { "yes".to_owned() } else { answer };
        let _ = self.reply.try_send(Some(answer));
    }

    /// Answers no, or doesn't answer: git or ssh stop asking and fail.
    pub fn cancel(&self) {
        let _ = self.reply.try_send(None);
    }

    /// Whether what asked is gone, so that no answer can reach it: the
    /// question is to be taken down.
    pub fn withdrawn(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }

    /// Whether ssh asks before connecting to a host whose key it doesn't know.
    pub fn is_new_host(&self) -> bool {
        self.kind == PromptKind::YesNo && self.text.contains("authenticity of host")
    }

    /// A short title for the question.
    pub fn title(&self) -> &'static str {
        let text = self.text.to_ascii_lowercase();
        match self.kind {
            PromptKind::YesNo if self.is_new_host() => "Connect to a new host?",
            PromptKind::YesNo => "Allow?",
            PromptKind::Text => "Git needs a user name",
            PromptKind::Secret if text.contains("passphrase") => "SSH key passphrase",
            // `me@host's password: `, as ssh asks.
            PromptKind::Secret if text.contains("'s password") => "SSH password",
            PromptKind::Secret => "Git needs a password",
        }
    }
}

/// What a question is, from its text and the hint ssh gives in
/// `SSH_ASKPASS_PROMPT`.
fn kind_of(text: &str, hint: Option<&str>) -> PromptKind {
    let t = text.trim();
    if hint == Some("confirm") || t.contains("(yes/no") {
        PromptKind::YesNo
    } else if t.starts_with("Username") {
        PromptKind::Text
    } else {
        // Anything else may be a secret: don't show it as typed.
        PromptKind::Secret
    }
}

/// Lets git commands ask for passwords through this app: `helper` is the
/// executable git and ssh start to ask (one that calls [`run_helper`] before
/// anything else). Returns where the questions arrive. Without a call, or
/// once the receiver is dropped, git fails when it would have to ask.
pub fn enable(helper: PathBuf) -> io::Result<async_channel::Receiver<Prompt>> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let addr = listener.local_addr()?;
    let token = new_token();
    let (tx, rx) = async_channel::unbounded();
    let broker = Broker { helper, addr, token: token.clone(), prompts: tx, ids: AtomicU64::new(1) };
    if BROKER.set(broker).is_err() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "asking for passwords is already set up"));
    }
    std::thread::Builder::new().name("askpass".into()).spawn(move || serve(listener, token))?;
    tracing::debug!(%addr, "git and ssh ask for passwords here");
    Ok(rx)
}

/// Secrets given while answers are reused (see [`reuse_answers`]): by
/// question, the answer and the process that got it last.
struct Reused {
    /// How many [`Reuse`]s are held.
    held: usize,
    answers: std::collections::BTreeMap<String, (String, u32)>,
}

static REUSED: std::sync::Mutex<Reused> =
    std::sync::Mutex::new(Reused { held: 0, answers: std::collections::BTreeMap::new() });

fn reused() -> std::sync::MutexGuard<'static, Reused> {
    REUSED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// While held, a secret the user gave is given again to another process
/// that asks the very same question: see [`reuse_answers`].
pub(crate) struct Reuse(());

impl Drop for Reuse {
    fn drop(&mut self) {
        let mut reused = reused();
        reused.held -= 1;
        if reused.held == 0 {
            reused.answers.clear();
        }
    }
}

/// Until the returned guard is dropped, a passphrase or password the user
/// typed answers the same question from other processes too, unseen:
/// connecting to a host can take several `ssh`s one after another, each
/// asking for the same key's passphrase. A process that asks again was
/// given a wrong one, and the user is asked. The secrets are forgotten
/// with the last guard.
pub(crate) fn reuse_answers() -> Reuse {
    reused().held += 1;
    Reuse(())
}

/// The answer to `text` given to another process than `asker` while
/// answers are reused, which `asker` now gets too.
fn reused_answer(text: &str, kind: PromptKind, asker: u32) -> Option<String> {
    let mut reused = reused();
    if reused.held == 0 || kind != PromptKind::Secret || asker == 0 {
        return None;
    }
    let (answer, last) = reused.answers.get_mut(text)?;
    if *last == asker {
        return None;
    }
    *last = asker;
    Some(answer.clone())
}

/// Keeps a secret the user gave `asker`, while answers are reused.
fn keep_answer(text: &str, kind: PromptKind, asker: u32, answer: &str) {
    let mut reused = reused();
    if reused.held > 0 && kind == PromptKind::Secret {
        reused.answers.insert(text.to_owned(), (answer.to_owned(), asker));
    }
}

/// Whether questions can be asked here (see [`enable`]).
pub(crate) fn enabled() -> bool {
    BROKER.get().is_some_and(|b| b.prompts.receiver_count() > 0)
}

/// A question shown here that was asked elsewhere (see [`ask_here`]).
pub(crate) struct Asked {
    /// The answer, once given; `None`: cancelled.
    pub answer: async_channel::Receiver<Option<String>>,
    /// Set to take the question down, when what asked is gone.
    pub gone: Arc<AtomicBool>,
}

/// Shows a question that was asked on remote host `origin`, as one asked
/// here is. `None` when nothing shows questions here.
pub(crate) fn ask_here(text: String, kind: PromptKind, asker: u32, origin: &str) -> Option<Asked> {
    let b = BROKER.get().filter(|b| b.prompts.receiver_count() > 0)?;
    let (reply, answer) = async_channel::bounded(1);
    let gone = Arc::new(AtomicBool::new(false));
    let id = b.ids.fetch_add(1, Ordering::Relaxed);
    let prompt = Prompt { id, text, kind, asker, origin: Some(origin.to_owned()), reply, gone: gone.clone() };
    b.prompts.send_blocking(prompt).ok()?;
    Some(Asked { answer, gone })
}

/// Makes `cmd` (git, or ssh) ask through the app, if [`enable`] was called.
pub(crate) fn let_ask(cmd: &mut Command) {
    let Some(b) = BROKER.get() else { return };
    cmd.env("GIT_ASKPASS", &b.helper)
        .env("SSH_ASKPASS", &b.helper)
        // Even with a terminal (the app started from one), where nobody
        // would see the question.
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env(ADDR_ENV, b.addr.to_string())
        .env(TOKEN_ENV, &b.token);
}

fn serve(listener: TcpListener, token: String) {
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let token = token.clone();
        std::thread::spawn(move || {
            if let Err(e) = handle(conn, &token) {
                tracing::debug!(error = %e, "askpass connection failed");
            }
        });
    }
}

#[derive(Serialize, Deserialize)]
struct Request {
    token: String,
    prompt: String,
    /// `SSH_ASKPASS_PROMPT`, when ssh set it.
    hint: Option<String>,
    /// The process that started the helper: what asks.
    #[serde(default)]
    asker: u32,
}

#[derive(Serialize, Deserialize)]
struct Reply {
    answer: Option<String>,
}

/// One question: hands it to the front end, waits for the answer and sends
/// it back. Connections without the token get nothing.
fn handle(conn: TcpStream, token: &str) -> io::Result<()> {
    let Some(b) = BROKER.get() else { return Ok(()) };
    let prompts = &b.prompts;
    conn.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut line = String::new();
    BufReader::new((&conn).take(MAX_REQUEST)).read_line(&mut line)?;
    let req: Request = serde_json::from_str(&line)?;
    if !token_matches(&req.token, token) {
        tracing::warn!("askpass request with a wrong token");
        return Ok(());
    }
    let kind = kind_of(&req.prompt, req.hint.as_deref());
    tracing::info!(?kind, "git asks: {}", req.prompt.trim());
    let answer = if prompts.receiver_count() == 0 {
        // No front end shows questions (it quit).
        None
    } else if let Some(given) = reused_answer(&req.prompt, kind, req.asker) {
        tracing::info!("answered as the same question was a moment ago");
        Some(given)
    } else {
        let (reply, answered) = async_channel::bounded(1);
        let gone = Arc::new(AtomicBool::new(false));
        let id = b.ids.fetch_add(1, Ordering::Relaxed);
        let text = req.prompt.clone();
        let prompt = Prompt { id, text: req.prompt, kind, asker: req.asker, origin: None, reply, gone: gone.clone() };
        let answer = match prompts.send_blocking(prompt) {
            Ok(()) => wait_for_answer(&conn, &answered, &gone),
            Err(_) => None,
        };
        if let Some(answer) = &answer {
            keep_answer(&text, kind, req.asker, answer);
        }
        answer
    };
    tracing::info!(answered = answer.is_some(), "askpass done");
    let mut out = serde_json::to_vec(&Reply { answer })?;
    out.push(b'\n');
    (&conn).write_all(&out)
}

/// Waits for a question's answer, or until the helper that asked it is
/// gone (it ends with what started it): the question is withdrawn then.
/// Every copy of the prompt dropped unanswered ends the wait too.
fn wait_for_answer(
    conn: &TcpStream,
    answered: &async_channel::Receiver<Option<String>>,
    gone: &AtomicBool,
) -> Option<String> {
    let _ = conn.set_nonblocking(true);
    let answer = loop {
        match answered.try_recv() {
            Ok(answer) => break answer,
            Err(async_channel::TryRecvError::Closed) => break None,
            Err(async_channel::TryRecvError::Empty) => {}
        }
        // The helper says nothing more: an end of its connection is its end.
        let mut byte = [0u8; 1];
        match conn.peek(&mut byte) {
            Ok(0) => {
                gone.store(true, Ordering::Release);
                break None;
            }
            Err(e) if e.kind() != io::ErrorKind::WouldBlock && e.kind() != io::ErrorKind::Interrupted => {
                gone.store(true, Ordering::Release);
                break None;
            }
            _ => {}
        }
        std::thread::sleep(ASKER_POLL);
    };
    let _ = conn.set_nonblocking(false);
    answer
}

/// Ends this helper when what started it is gone (ssh was stopped, say), so
/// its question doesn't wait for an answer that goes nowhere.
fn end_with_parent() {
    #[cfg(unix)]
    {
        let parent = std::os::unix::process::parent_id();
        let _ = std::thread::Builder::new().name("parent-watch".into()).spawn(move || {
            loop {
                std::thread::sleep(ASKER_POLL);
                if std::os::unix::process::parent_id() != parent {
                    std::process::exit(1);
                }
            }
        });
    }
}

/// The process that started this one, as [`Prompt::asker`].
fn parent_pid() -> u32 {
    #[cfg(unix)]
    {
        std::os::unix::process::parent_id()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// When git or ssh started this process to ask something (see [`enable`]):
/// asks the app, prints the answer for them, and returns the exit code.
/// `None` for an ordinary start.
pub fn run_helper() -> Option<i32> {
    let addr = std::env::var(ADDR_ENV).ok()?;
    let token = std::env::var(TOKEN_ENV).ok()?;
    // git and ssh pass the question as the only argument.
    let prompt = std::env::args().nth(1).unwrap_or_default();
    let hint = std::env::var("SSH_ASKPASS_PROMPT").ok().filter(|h| !h.is_empty());
    // ssh shows a note (touch a security key) and ends the helper itself; it
    // takes no answer.
    if hint.as_deref() == Some("none") {
        return Some(0);
    }
    end_with_parent();
    Some(match ask(&addr, &token, &prompt, hint) {
        Ok(Some(answer)) => {
            let mut out = io::stdout().lock();
            match writeln!(out, "{answer}").and_then(|()| out.flush()) {
                Ok(()) => 0,
                Err(_) => 1,
            }
        }
        // Cancelled: git and ssh take a failing helper for no answer.
        Ok(None) => 1,
        Err(e) => {
            eprintln!("terminalrooster: could not ask for the password: {e}");
            1
        }
    })
}

/// Asks the app at `addr` and waits for the answer (`None`: cancelled).
fn ask(addr: &str, token: &str, prompt: &str, hint: Option<String>) -> io::Result<Option<String>> {
    let addr: SocketAddr = addr.parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad address"))?;
    let conn = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    let request = Request { token: token.to_owned(), prompt: prompt.to_owned(), hint, asker: parent_pid() };
    let mut req = serde_json::to_vec(&request)?;
    req.push(b'\n');
    (&conn).write_all(&req)?;
    // The person may take a while to answer: no timeout.
    let mut line = String::new();
    BufReader::new((&conn).take(MAX_REQUEST)).read_line(&mut line)?;
    if line.is_empty() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the app closed the connection"));
    }
    Ok(serde_json::from_str::<Reply>(&line)?.answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(kind_of("Username for 'https://github.com': ", None), PromptKind::Text);
        assert_eq!(kind_of("Password for 'https://me@github.com': ", None), PromptKind::Secret);
        assert_eq!(kind_of("Enter passphrase for key '/home/me/.ssh/id_ed25519': ", None), PromptKind::Secret);
        assert_eq!(kind_of("me@example.com's password: ", None), PromptKind::Secret);
        let host = "The authenticity of host 'example.com (1.2.3.4)' can't be established.\n\
                    ED25519 key fingerprint is SHA256:abc.\n\
                    Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        assert_eq!(kind_of(host, None), PromptKind::YesNo);
        assert_eq!(kind_of("Allow use of key id_ed25519?", Some("confirm")), PromptKind::YesNo);
        assert_eq!(kind_of("Something else: ", None), PromptKind::Secret);
    }

    /// The front end's side of a broker (one per process, as in the app).
    fn broker() -> (&'static Broker, async_channel::Receiver<Prompt>) {
        static PROMPTS: OnceLock<async_channel::Receiver<Prompt>> = OnceLock::new();
        let rx = PROMPTS.get_or_init(|| enable(PathBuf::from("/nonexistent/helper")).unwrap()).clone();
        (BROKER.get().unwrap(), rx)
    }

    /// The tests share the broker, and a question goes to whichever of them
    /// waits for one: those that take questions run one at a time.
    fn alone() -> std::sync::MutexGuard<'static, ()> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn questions_reach_the_front_end_and_answers_come_back() {
        let _alone = alone();
        let (b, prompts) = broker();
        let (addr, token) = (b.addr.to_string(), b.token.clone());
        let asking = {
            let (addr, token) = (addr.clone(), token.clone());
            std::thread::spawn(move || ask(&addr, &token, "Password for 'https://me@example.com': ", None))
        };
        let p = prompts.recv_blocking().unwrap();
        assert_eq!((p.kind, p.title()), (PromptKind::Secret, "Git needs a password"));
        assert!(p.text.starts_with("Password for"));
        p.answer("hunter2 with spaces".into());
        assert_eq!(asking.join().unwrap().unwrap().as_deref(), Some("hunter2 with spaces"));

        // Cancelled, and dropped unanswered: no answer.
        let asking = {
            let (addr, token) = (addr.clone(), token.clone());
            std::thread::spawn(move || ask(&addr, &token, "Enter passphrase for key 'k': ", None))
        };
        prompts.recv_blocking().unwrap().cancel();
        assert_eq!(asking.join().unwrap().unwrap(), None);
        let asking = std::thread::spawn(move || ask(&addr, &token, "Username for 'https://x': ", None));
        drop(prompts.recv_blocking().unwrap());
        assert_eq!(asking.join().unwrap().unwrap(), None);
    }

    #[test]
    fn a_question_whose_asker_is_gone_is_withdrawn() {
        let _alone = alone();
        let (b, prompts) = broker();
        // A helper that asks, and ends before it is answered.
        let conn = TcpStream::connect(b.addr).unwrap();
        let text = "Enter passphrase for key 'gone': ";
        let request = Request { token: b.token.clone(), prompt: text.into(), hint: None, asker: 4242 };
        let mut line = serde_json::to_vec(&request).unwrap();
        line.push(b'\n');
        (&conn).write_all(&line).unwrap();
        let p = loop {
            let p = prompts.recv_blocking().unwrap();
            if p.text == text {
                break p;
            }
        };
        assert_eq!((p.asker, p.origin.as_deref(), p.withdrawn()), (4242, None, false));
        drop(conn);
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while !p.withdrawn() {
            assert!(std::time::Instant::now() < until, "still up");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_question_asked_on_a_host_is_shown_here() {
        let _alone = alone();
        let (_, prompts) = broker();
        let text = "Password for 'https://me@host.example': ";
        let asked = ask_here(text.into(), PromptKind::Secret, 7, "droplet").expect("questions are shown");
        let p = loop {
            let p = prompts.recv_blocking().unwrap();
            if p.text == text {
                break p;
            }
        };
        assert_eq!((p.origin.as_deref(), p.asker), (Some("droplet"), 7));
        p.answer("secret".into());
        assert_eq!(asked.answer.recv_blocking().unwrap().as_deref(), Some("secret"));
        assert!(enabled());
    }

    #[test]
    fn a_secret_is_asked_for_once_while_answers_are_reused() {
        let _alone = alone();
        let (b, prompts) = broker();
        let text = "Enter passphrase for key 'shared': ";
        let ask_as = |asker: u32| {
            let (addr, token) = (b.addr, b.token.clone());
            std::thread::spawn(move || {
                let conn = TcpStream::connect(addr).unwrap();
                let request = Request { token, prompt: text.into(), hint: None, asker };
                let mut line = serde_json::to_vec(&request).unwrap();
                line.push(b'\n');
                (&conn).write_all(&line).unwrap();
                let mut reply = String::new();
                BufReader::new(&conn).read_line(&mut reply).unwrap();
                serde_json::from_str::<Reply>(&reply).unwrap().answer
            })
        };
        let reuse = reuse_answers();
        let first = ask_as(11);
        prompts.recv_blocking().unwrap().answer("open sesame".into());
        assert_eq!(first.join().unwrap().as_deref(), Some("open sesame"));
        // Another process gets it unasked; one that asks again didn't get in with it.
        assert_eq!(ask_as(12).join().unwrap().as_deref(), Some("open sesame"));
        let again = ask_as(12);
        prompts.recv_blocking().unwrap().answer("the right one".into());
        assert_eq!(again.join().unwrap().as_deref(), Some("the right one"));
        assert_eq!(ask_as(13).join().unwrap().as_deref(), Some("the right one"));
        // Forgotten once nothing reuses them.
        drop(reuse);
        let later = ask_as(14);
        prompts.recv_blocking().unwrap().cancel();
        assert_eq!(later.join().unwrap(), None);
    }

    #[test]
    fn a_wrong_token_gets_nothing() {
        let (b, _prompts) = broker();
        assert!(ask(&b.addr.to_string(), "not-the-token", "Password: ", None).is_err());
    }

    #[test]
    fn git_commands_get_the_helper() {
        let (b, _prompts) = broker();
        let mut cmd = Command::new("git");
        let_ask(&mut cmd);
        let env: std::collections::HashMap<_, _> =
            cmd.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_owned()))).collect();
        assert_eq!(env["GIT_ASKPASS"].as_deref(), Some(b.helper.as_os_str()));
        assert_eq!(env["SSH_ASKPASS"].as_deref(), Some(b.helper.as_os_str()));
        assert_eq!(env["SSH_ASKPASS_REQUIRE"].as_deref(), Some(std::ffi::OsStr::new("force")));
        assert_eq!(env[TOKEN_ENV].as_deref(), Some(std::ffi::OsStr::new(&b.token)));
    }
}
