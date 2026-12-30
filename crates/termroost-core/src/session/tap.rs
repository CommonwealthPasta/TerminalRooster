//! A PTY wrapper that lets the core see the program's output on its way to
//! alacritty's parser, which ignores the sequences notifications rely on
//! (see [`super::osc`]).

use std::io::{self, Read};
use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
#[cfg(windows)]
use std::time::{Duration, Instant};

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite, Pty};
use polling::{Event as PollEvent, PollMode, Poller};

use super::osc::{OscScanner, Signal};
use super::terminal::Shared;

pub(crate) struct TapPty {
    inner: Pty,
    scanner: OscScanner,
    signals: Vec<Signal>,
    shared: Arc<Shared>,
    /// The terminal's run of the program in it.
    run: u64,
    #[cfg(windows)]
    exit: ExitHold,
    /// Declared after `inner`, so it drops once the PTY is closed.
    end: EndShell,
}

impl TapPty {
    pub fn new(inner: Pty, shared: Arc<Shared>, run: u64) -> Self {
        shared.ptys.fetch_add(1, Ordering::AcqRel);
        let end = EndShell {
            ptys: shared.ptys.clone(),
            #[cfg(windows)]
            shell: shell_process(&inner),
        };
        Self {
            inner,
            scanner: OscScanner::default(),
            signals: Vec::new(),
            shared,
            run,
            #[cfg(windows)]
            exit: ExitHold::default(),
            end,
        }
    }

    /// The shell's process id.
    pub fn shell_pid(&self) -> u32 {
        #[cfg(windows)]
        {
            self.inner.child_watcher().pid().map_or(0, |p| p.get())
        }
        #[cfg(not(windows))]
        {
            self.inner.child().id()
        }
    }
}

/// How long the shell's exit waits for its last output to stop coming.
#[cfg(windows)]
const EXIT_QUIET: Duration = Duration::from_millis(150);
/// How long it waits at most.
#[cfg(windows)]
const EXIT_HOLD_MAX: Duration = Duration::from_secs(2);
/// How often the event loop looks at it again meanwhile.
#[cfg(windows)]
const EXIT_WAKE: Duration = Duration::from_millis(25);

/// The shell's exit, held back until its last output came. On Windows that
/// output goes through the console's host and a pipe, and the exit, which
/// comes another way, can overtake it. alacritty reads once more on the exit
/// and stops: what came after was lost, such as the error of a program that
/// failed at once.
#[cfg(windows)]
#[derive(Default)]
struct ExitHold {
    /// The event loop's poller, and the event that has it look at the exit.
    wake: Option<(Arc<Poller>, PollEvent)>,
    held: Option<(ChildEvent, Instant)>,
    last_output: Option<Instant>,
    /// Set once the exit is let through: the waking stops.
    done: Arc<AtomicBool>,
}

#[cfg(windows)]
impl ExitHold {
    fn next(&mut self, pty: &mut Pty) -> Option<ChildEvent> {
        if self.held.is_none() {
            let exited = pty.next_child_event()?;
            if !self.wake_meanwhile() {
                return Some(exited);
            }
            self.held = Some((exited, Instant::now()));
        }
        let since = self.held.as_ref()?.1.elapsed();
        let quiet = self.last_output.is_none_or(|t| t.elapsed() >= EXIT_QUIET);
        if (quiet && since >= EXIT_QUIET) || since >= EXIT_HOLD_MAX {
            self.done.store(true, Ordering::Release);
            return self.held.take().map(|(exited, _)| exited);
        }
        None
    }

    /// Wakes the event loop through `poll`: returns the event that has it
    /// look at the shell's exit.
    fn wake_with(&mut self, poll: &Arc<Poller>, interest: PollEvent) -> PollEvent {
        let mut exited = interest;
        exited.key = alacritty_terminal::tty::PTY_CHILD_EVENT_TOKEN;
        self.wake = Some((poll.clone(), exited));
        exited
    }

    /// Has the event loop look at the exit again every so often, until it is
    /// let through. Returns false if it can't.
    fn wake_meanwhile(&self) -> bool {
        use polling::os::iocp::{CompletionPacket, PollerIocpExt};
        let Some((poller, event)) = self.wake.clone() else { return false };
        let done = self.done.clone();
        let wake = move || {
            let until = Instant::now() + EXIT_HOLD_MAX + EXIT_WAKE;
            while !done.load(Ordering::Acquire) && Instant::now() < until {
                std::thread::sleep(EXIT_WAKE);
                let _ = poller.post(CompletionPacket::new(event));
            }
        };
        std::thread::Builder::new().name("exit-hold".into()).spawn(wake).is_ok()
    }
}

/// How long a shell gets to exit once its console is closed, before it is
/// ended.
#[cfg(windows)]
const SHELL_EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Ends the shell once its PTY is closed, if closing did not. On Windows a
/// console closed right after it started does not end its shell, which then
/// runs on without a window. Counts the PTY in [`Shared::ptys`] until done.
struct EndShell {
    ptys: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(windows)]
    shell: Option<Shell>,
}

impl EndShell {
    /// Whether the shell has exited already.
    #[cfg(windows)]
    fn shell_exited(&self) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: an open process handle; a zero wait only looks.
        self.shell
            .as_ref()
            .is_some_and(|s| unsafe { WaitForSingleObject(s.process.as_raw_handle(), 0) } == WAIT_OBJECT_0)
    }
}

/// A terminal's shell process.
#[cfg(windows)]
struct Shell {
    pid: u32,
    /// Keeps `pid` from going to another process meanwhile.
    process: std::os::windows::io::OwnedHandle,
    /// The shell's own, with everything it started (see `detect::own_job`).
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl Drop for EndShell {
    fn drop(&mut self) {
        let ptys = self.ptys.clone();
        #[cfg(windows)]
        if let Some(Shell { pid, process, job }) = self.shell.take() {
            let end = move || {
                if crate::detect::end_unless_exited(pid, &process, job.as_ref(), SHELL_EXIT_GRACE) {
                    tracing::info!(pid, "ended a shell that outlived its terminal");
                }
                ptys.fetch_sub(1, Ordering::AcqRel);
            };
            if let Err(e) = std::thread::Builder::new().name("end-shell".into()).spawn(end) {
                tracing::warn!(error = %e, "could not watch a closed terminal's shell");
                self.ptys.fetch_sub(1, Ordering::AcqRel);
            }
            return;
        }
        ptys.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The PTY's shell, if it started, put in a job of its own.
#[cfg(windows)]
fn shell_process(pty: &Pty) -> Option<Shell> {
    use std::os::windows::io::{BorrowedHandle, RawHandle};
    let watcher = pty.child_watcher();
    let pid = watcher.pid()?.get();
    // SAFETY: the handle is valid while the PTY is; the copy outlives it.
    let process = unsafe { BorrowedHandle::borrow_raw(watcher.raw_handle() as RawHandle) };
    let process = process.try_clone_to_owned().ok()?;
    let job = crate::detect::own_job(&process);
    if job.is_none() {
        tracing::debug!(pid, "the shell has no job of its own; ending it lists the processes below it");
    }
    Some(Shell { pid, process, job })
}

impl Read for TapPty {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.reader().read(buf)?;
        if n > 0 {
            #[cfg(windows)]
            {
                self.exit.last_output = Some(Instant::now());
            }
            self.shared.on_output(&buf[..n]);
            self.scanner.feed(&buf[..n], &mut self.signals);
            for signal in self.signals.drain(..) {
                self.shared.on_signal(signal);
            }
        }
        Ok(n)
    }
}

impl EventedReadWrite for TapPty {
    type Reader = TapPty;
    type Writer = <Pty as EventedReadWrite>::Writer;

    unsafe fn register(&mut self, poll: &Arc<Poller>, interest: PollEvent, mode: PollMode) -> io::Result<()> {
        // SAFETY: forwarded unchanged; the caller upholds the contract.
        unsafe { self.inner.register(poll, interest, mode) }?;
        #[cfg(windows)]
        {
            use polling::os::iocp::{CompletionPacket, PollerIocpExt};
            let exited = self.exit.wake_with(poll, interest);
            // alacritty's watcher wakes the event loop for the shell's exit
            // only once this registered it: an exit before then (a program
            // that ends at once, on a busy computer) went unseen, and the
            // terminal ran on.
            if self.end.shell_exited() {
                poll.post(CompletionPacket::new(exited))?;
            }
        }
        Ok(())
    }

    fn reregister(&mut self, poll: &Arc<Poller>, interest: PollEvent, mode: PollMode) -> io::Result<()> {
        #[cfg(windows)]
        self.exit.wake_with(poll, interest);
        self.inner.reregister(poll, interest, mode)
    }

    fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
        self.inner.deregister(poll)
    }

    fn reader(&mut self) -> &mut TapPty {
        self
    }

    fn writer(&mut self) -> &mut Self::Writer {
        self.inner.writer()
    }
}

impl EventedPty for TapPty {
    fn next_child_event(&mut self) -> Option<ChildEvent> {
        #[cfg(windows)]
        let event = self.exit.next(&mut self.inner);
        #[cfg(not(windows))]
        let event = self.inner.next_child_event();
        if let Some(ChildEvent::Exited(status)) = &event {
            self.shared.exiting(self.run, status.and_then(|s| s.code()));
        }
        event
    }
}

impl OnResize for TapPty {
    fn on_resize(&mut self, size: WindowSize) {
        self.inner.on_resize(size);
    }
}
