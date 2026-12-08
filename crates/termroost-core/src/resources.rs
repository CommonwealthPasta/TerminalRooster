//! What takes up the computer, kept on disk for when it stops answering.
//!
//! Once a minute a line goes to `<data dir>/logs/resources.log`: how much
//! memory is taken, how many processes, threads and handles there are, what
//! the programs started in the terminals hold, what terminals that are
//! closed left running, and the programs that hold and use the most. More
//! often while memory runs out. A computer that ran out of something can say
//! no more than that, and after it was reset nothing is left to look at: the
//! lines are on disk by then, and the last ones tell what it was.
//!
//! How busy the computer is right now is told here too, for a front end to
//! show: see [`utilization`].

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::model::PaneId;
use crate::session::SessionMap;

/// Names this Terminal Rooster (by its data directory) to the programs in its
/// terminals, which hand it on to what they start, as they do
/// [`PANE_ENV`]: a program is known as started in a terminal of this one
/// even with everything that led to it gone.
pub(crate) const INSTANCE_ENV: &str = "TERMINALROOSTER_INSTANCE";
/// The terminal a program was started in.
pub(crate) const PANE_ENV: &str = "TERMINALROOSTER_PANE_ID";

/// The folder of the data directory the record is in, with the front ends' logs.
const LOGS_DIR: &str = "logs";
/// The record's file.
const FILE: &str = "resources.log";
/// What it held before it grew past [`MAX_SIZE`].
const OLD_FILE: &str = "resources.old.log";
/// Some two weeks of lines.
const MAX_SIZE: u64 = 4 << 20;

/// How often the totals are looked at, which costs nothing.
const LOOK: Duration = Duration::from_secs(5);
/// How often a line is written while memory runs out.
const LOW_EVERY: Duration = Duration::from_secs(15);
/// The first line comes this soon at the latest: what was left running
/// before this start is in it.
const FIRST: Duration = Duration::from_secs(30);

/// How much of the computer is taken, in all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Totals {
    /// The memory it has, and how much of that is free to use, in bytes.
    memory: u64,
    available: u64,
    /// How much memory programs may ask for in all (with the page file), and
    /// how much they did.
    commit_limit: u64,
    committed: u64,
    /// The system's own memory that stays in memory, and that may be paged
    /// out (Windows; 0 elsewhere).
    kernel_nonpaged: u64,
    kernel_paged: u64,
    /// 0 where they are not counted.
    processes: u32,
    threads: u32,
    handles: u32,
}

impl Totals {
    #[cfg(windows)]
    fn read(_sys: &mut System) -> Option<Totals> {
        use windows_sys::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};
        // SAFETY: all zeros is a valid value of this plain C struct.
        let mut info: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
        let size = u32::try_from(std::mem::size_of::<PERFORMANCE_INFORMATION>()).ok()?;
        // SAFETY: `info` is the struct to fill in, `size` its size.
        if unsafe { K32GetPerformanceInfo(&raw mut info, size) } == 0 {
            return None;
        }
        // Counted in pages.
        let bytes = |pages: usize| (pages as u64).saturating_mul(info.PageSize as u64);
        Some(Totals {
            memory: bytes(info.PhysicalTotal),
            available: bytes(info.PhysicalAvailable),
            commit_limit: bytes(info.CommitLimit),
            committed: bytes(info.CommitTotal),
            kernel_nonpaged: bytes(info.KernelNonpaged),
            kernel_paged: bytes(info.KernelPaged),
            processes: info.ProcessCount,
            threads: info.ThreadCount,
            handles: info.HandleCount,
        })
    }

    #[cfg(not(windows))]
    fn read(sys: &mut System) -> Option<Totals> {
        sys.refresh_memory();
        Some(Totals {
            memory: sys.total_memory(),
            available: sys.available_memory(),
            commit_limit: sys.total_memory() + sys.total_swap(),
            committed: sys.used_memory() + sys.used_swap(),
            ..Totals::default()
        })
    }

    /// Whether memory runs out: nearly none of it is free to use, or programs
    /// asked for nearly all they may. The computer slows to a halt soon after.
    pub(crate) fn low(&self) -> bool {
        self.available < self.memory / 20 || self.commit_limit.saturating_sub(self.committed) < self.commit_limit / 10
    }
}

/// How busy a computer is, for a front end to show: this one (see
/// [`utilization`]), or the one a project is on (see
/// [`crate::Machine::utilization`]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Utilization {
    /// How much its processors worked since it was last looked at, all of
    /// them taken together, in percent (0 to 100).
    pub cpu: f32,
    /// How many processors it has.
    pub processors: u32,
    /// Its memory, and how much of that is in use, in bytes.
    pub memory: u64,
    pub memory_used: u64,
}

impl Utilization {
    /// How much of its memory is in use, in percent (0 to 100).
    pub fn memory_percent(&self) -> f32 {
        if self.memory == 0 {
            return 0.0;
        }
        (self.memory_used as f64 * 100.0 / self.memory as f64) as f32
    }
}

/// What the processors did between two looks takes at least this long to tell.
const SHORTEST_LOOK: Duration = Duration::from_millis(250);

/// Looks at how busy this computer is.
struct Sampler {
    sys: System,
    /// The last look, and when it was.
    last: Option<(Instant, Utilization)>,
    /// The time the processors had spent idle, and in all, at the last look.
    #[cfg(windows)]
    times: Option<(u64, u64)>,
    /// The processors were looked at before.
    #[cfg(not(windows))]
    looked: bool,
}

impl Sampler {
    fn new() -> Option<Sampler> {
        Some(Sampler {
            sys: System::new().ok()?,
            last: None,
            #[cfg(windows)]
            times: None,
            #[cfg(not(windows))]
            looked: false,
        })
    }

    /// How much the processors worked since this was last called, in
    /// percent; `None` the first time, with nothing to compare with.
    #[cfg(windows)]
    fn processors(&mut self) -> Option<f32> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetSystemTimes;
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut idle, mut kernel, mut user) = (zero, zero, zero);
        // SAFETY: the three are structs for the call to fill in.
        if unsafe { GetSystemTimes(&raw mut idle, &raw mut kernel, &raw mut user) } == 0 {
            return None;
        }
        let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        // The system's own time counts the idle time in.
        let now = (ticks(idle), ticks(kernel) + ticks(user));
        let before = self.times.replace(now)?;
        let all = now.1.checked_sub(before.1).filter(|all| *all > 0)?;
        let idle = now.0.saturating_sub(before.0).min(all);
        Some((all - idle) as f32 * 100.0 / all as f32)
    }

    #[cfg(not(windows))]
    fn processors(&mut self) -> Option<f32> {
        self.sys.refresh_cpu_usage();
        std::mem::replace(&mut self.looked, true).then(|| self.sys.global_cpu_usage())
    }

    fn look(&mut self) -> Option<Utilization> {
        // Right after another look, the same: so short a time tells
        // nothing of the processors.
        if let Some((at, last)) = self.last
            && at.elapsed() < SHORTEST_LOOK
        {
            return Some(last);
        }
        let cpu = match self.processors() {
            Some(cpu) => cpu,
            // The first look: what they do in the moment from now.
            None => {
                std::thread::sleep(SHORTEST_LOOK);
                self.processors()?
            }
        };
        let totals = Totals::read(&mut self.sys)?;
        let usage = Utilization {
            cpu: cpu.clamp(0.0, 100.0),
            processors: std::thread::available_parallelism().map_or(1, |n| u32::try_from(n.get()).unwrap_or(u32::MAX)),
            memory: totals.memory,
            memory_used: totals.memory.saturating_sub(totals.available),
        };
        self.last = Some((Instant::now(), usage));
        Some(usage)
    }
}

/// How busy this computer is: what its processors did since this was last
/// asked (by anyone in this process), and its memory. The first time takes
/// a moment, in which it looks twice. `None` when the system doesn't say.
pub fn utilization() -> Option<Utilization> {
    static SAMPLER: Mutex<Option<Sampler>> = Mutex::new(None);
    let mut sampler = SAMPLER.lock().unwrap_or_else(PoisonError::into_inner);
    if sampler.is_none() {
        *sampler = Sampler::new();
    }
    sampler.as_mut()?.look()
}

/// A running program, as far as the record tells of it.
#[derive(Clone, Debug, PartialEq)]
struct Proc {
    /// Its program's file name (`node.exe`).
    name: String,
    /// The memory it holds for itself, in bytes.
    memory: u64,
    /// How much of one processor it used since it was last looked at, in percent.
    cpu: f32,
    /// The terminal of this Terminal Rooster it was started in, if any.
    pane: Option<PaneId>,
}

/// The terminal `environ` (a process's, `NAME=value` each) says the process
/// was started in, if it is one of `instance`'s.
fn pane_of(environ: &[OsString], instance: &str) -> Option<PaneId> {
    let value = |name: &str| {
        environ.iter().find_map(|v| {
            let (key, value) = v.to_str()?.split_once('=')?;
            // Windows takes names in any case, and some shells change it.
            key.eq_ignore_ascii_case(name).then_some(value)
        })
    };
    if value(INSTANCE_ENV)? != instance {
        return None;
    }
    value(PANE_ENV)?.parse().ok().map(PaneId)
}

/// The processor time each process had used when it was last looked at, in
/// milliseconds, and when that was.
#[derive(Default)]
struct Used {
    /// By a process's id and when it started (an id goes to another process in time).
    by_process: HashMap<(u32, u64), u64>,
    at: Option<(Instant, std::time::SystemTime)>,
}

/// The processes that run now. Their handles are let go of right away:
/// kept until the next look, as a list that is only refreshed keeps them,
/// they would hold every process that ended meanwhile in the system's
/// memory, hundreds a minute during a build.
fn processes(instance: &str, used: &mut Used) -> Vec<Proc> {
    let Ok(mut sys) = System::new() else { return Vec::new() };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks().with_memory().with_cpu().with_environ(UpdateKind::Always),
    );
    let now = (Instant::now(), std::time::SystemTime::now());
    let since = used.at.map(|(at, _)| now.0.duration_since(at).as_secs_f32().max(0.001));
    let before =
        used.at.and_then(|(_, at)| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(u64::MAX, |d| d.as_secs());
    let mut by_process = HashMap::new();
    let procs = sys
        .processes()
        .values()
        .map(|p| {
            let key = (p.pid().as_u32(), p.start_time());
            let time = p.accumulated_cpu_time();
            by_process.insert(key, time);
            // One that started since has used all of its time since.
            let was = used.by_process.get(&key).copied().or((p.start_time() >= before).then_some(0));
            let cpu = match (was, since) {
                (Some(was), Some(since)) => time.saturating_sub(was) as f32 / 10.0 / since,
                _ => 0.0,
            };
            Proc {
                name: p.name().to_string_lossy().into_owned(),
                // What it holds for itself; elsewhere, what of it is in memory.
                memory: if cfg!(windows) { p.virtual_memory() } else { p.memory() },
                cpu,
                pane: pane_of(p.environ(), instance),
            }
        })
        .collect();
    *used = Used { by_process, at: Some(now) };
    procs
}

/// Programs of one name, taken together.
struct Group<'a> {
    name: &'a str,
    count: usize,
    memory: u64,
    cpu: f32,
}

fn groups<'a>(procs: impl IntoIterator<Item = &'a Proc>) -> Vec<Group<'a>> {
    let mut groups: Vec<Group<'a>> = Vec::new();
    for p in procs {
        match groups.iter_mut().find(|g| g.name.eq_ignore_ascii_case(&p.name)) {
            Some(g) => {
                g.count += 1;
                g.memory += p.memory;
                g.cpu += p.cpu;
            }
            None => groups.push(Group { name: &p.name, count: 1, memory: p.memory, cpu: p.cpu }),
        }
    }
    groups
}

/// Bytes as gigabytes with one decimal (`3.4 GB`).
fn gb(bytes: u64) -> String {
    let tenth = (1 << 30) / 10;
    let tenths = bytes.saturating_add(tenth / 2) / tenth;
    format!("{}.{} GB", tenths / 10, tenths % 10)
}

/// `node.exe ×3 1.2 GB`, the count left out for one.
fn held(g: &Group<'_>) -> String {
    if g.count == 1 {
        format!("{} {}", g.name, gb(g.memory))
    } else {
        format!("{} ×{} {}", g.name, g.count, gb(g.memory))
    }
}

/// The record's line for what runs now. `running`: the terminals that run.
fn line(totals: &Totals, procs: &[Proc], running: &HashSet<PaneId>) -> String {
    let mut out = format!(
        "memory {} of {}, asked for {} of {}",
        gb(totals.memory.saturating_sub(totals.available)),
        gb(totals.memory),
        gb(totals.committed),
        gb(totals.commit_limit),
    );
    if totals.kernel_nonpaged + totals.kernel_paged > 0 {
        out += &format!(", system {} + {}", gb(totals.kernel_nonpaged), gb(totals.kernel_paged));
    }
    let processes = if totals.processes > 0 { totals.processes as usize } else { procs.len() };
    out += &format!(", {processes} processes");
    if totals.threads > 0 {
        out += &format!(", {} threads, {} handles", totals.threads, totals.handles);
    }
    if totals.low() {
        out += " | MEMORY RUNS OUT";
    }

    let sum = |procs: &[&Proc]| procs.iter().map(|p| p.memory).sum::<u64>();
    let (mine, left): (Vec<&Proc>, Vec<&Proc>) =
        procs.iter().filter(|p| p.pane.is_some()).partition(|p| p.pane.is_some_and(|pane| running.contains(&pane)));
    out += &format!(" | in terminals: {} programs {}", mine.len(), gb(sum(&mine)));
    if !left.is_empty() {
        let mut by_name = groups(left.iter().copied());
        by_name.sort_by_key(|g| std::cmp::Reverse(g.memory));
        let names: Vec<String> = by_name.iter().take(8).map(held).collect();
        out +=
            &format!(" | left by closed terminals: {} programs {} ({})", left.len(), gb(sum(&left)), names.join(", "));
    }

    let mut by_name = groups(procs);
    by_name.sort_by_key(|g| std::cmp::Reverse(g.memory));
    let most: Vec<String> = by_name.iter().take(10).map(held).collect();
    out += &format!(" | most memory: {}", most.join(", "));
    by_name.retain(|g| g.cpu >= 25.0);
    by_name.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    if !by_name.is_empty() {
        let one = |g: &Group<'_>| {
            let cpu = g.cpu.round();
            if g.count == 1 { format!("{} {cpu}%", g.name) } else { format!("{} ×{} {cpu}%", g.name, g.count) }
        };
        out += &format!(
            " | busiest (100% is one processor): {}",
            by_name.iter().take(6).map(one).collect::<Vec<_>>().join(", ")
        );
    }
    out
}

/// The record's file in `dir`, opened when there is a line to write.
struct Record {
    dir: PathBuf,
    file: Option<std::fs::File>,
    /// Said once that it can't be written.
    failed: bool,
}

impl Record {
    fn new(dir: &Path) -> Record {
        Record { dir: dir.to_path_buf(), file: None, failed: false }
    }

    fn write(&mut self, line: &str) {
        let at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        if let Err(e) = self.append(&format!("{at} {line}\n")) {
            self.file = None;
            if !std::mem::replace(&mut self.failed, true) {
                tracing::warn!(error = %e, "can't keep a record of what takes up the computer");
            }
        }
    }

    fn append(&mut self, line: &str) -> std::io::Result<()> {
        let file = match &mut self.file {
            Some(file) => file,
            none => {
                std::fs::create_dir_all(&self.dir)?;
                none.insert(std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join(FILE))?)
            }
        };
        file.write_all(line.as_bytes())?;
        // On disk now: the computer may not get to it later.
        file.sync_data()?;
        if file.metadata()?.len() > MAX_SIZE {
            // Starts over; what was there is kept once.
            self.file = None;
            std::fs::rename(self.dir.join(FILE), self.dir.join(OLD_FILE))?;
        }
        Ok(())
    }
}

/// What the record needs of the core.
pub(crate) struct Watch {
    pub sessions: SessionMap,
    pub data_dir: PathBuf,
    /// See [`INSTANCE_ENV`].
    pub instance: String,
}

impl Watch {
    /// The terminals that run: shown by this process, or kept running by a
    /// helper it has not shown yet.
    fn running(&self) -> HashSet<PaneId> {
        let mut running: HashSet<PaneId> =
            self.sessions.lock().unwrap().values().filter(|h| h.is_running()).map(|h| h.pane()).collect();
        if let Ok(helpers) = std::fs::read_dir(crate::host::proto::hosts_dir(&self.data_dir)) {
            let pane = |name: OsString| name.to_str()?.strip_suffix(".json")?.parse().ok().map(PaneId);
            running.extend(helpers.flatten().filter_map(|e| pane(e.file_name())));
        }
        running
    }

    /// Keeps the record, a line every `every`, until `stop` is sent to or
    /// dropped. `None` if it can't (or `every` is zero: no record).
    pub fn spawn(self, stop: mpsc::Receiver<()>, every: Duration) -> Option<JoinHandle<()>> {
        if every.is_zero() {
            return None;
        }
        let mut sys = System::new().ok()?;
        let keep = move || {
            let mut record = Record::new(&self.data_dir.join(LOGS_DIR));
            let mut next = Instant::now() + every.min(FIRST);
            let mut low = false;
            let mut used = Used::default();
            while let Err(mpsc::RecvTimeoutError::Timeout) = stop.recv_timeout(LOOK.min(every)) {
                let Some(totals) = Totals::read(&mut sys) else { continue };
                let now_low = totals.low();
                if now_low == low && Instant::now() < next {
                    continue;
                }
                let line = line(&totals, &processes(&self.instance, &mut used), &self.running());
                record.write(&line);
                if now_low && !low {
                    tracing::warn!("memory runs out: {line}");
                }
                low = now_low;
                next = Instant::now() + if low { LOW_EVERY.min(every) } else { every };
            }
        };
        std::thread::Builder::new()
            .name("terminalrooster-resources".into())
            .spawn(keep)
            .map_err(|e| tracing::warn!(error = %e, "can't keep a record of what takes up the computer"))
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn proc(name: &str, memory: u64, cpu: f32, pane: Option<i64>) -> Proc {
        Proc { name: name.into(), memory, cpu, pane: pane.map(PaneId) }
    }

    #[test]
    fn a_program_knows_its_terminal_by_its_environment() {
        let environ = |vars: &[&str]| vars.iter().map(OsString::from).collect::<Vec<_>>();
        let ours = environ(&["PATH=/bin", "TERMINALROOSTER_INSTANCE=abc", "TERMINALROOSTER_PANE_ID=208"]);
        assert_eq!(pane_of(&ours, "abc"), Some(PaneId(208)));
        assert_eq!(pane_of(&ours, "xyz"), None, "another Terminal Rooster's (a test's)");
        let folded = environ(&["terminalrooster_instance=abc", "Terminalrooster_Pane_Id=7"]);
        assert_eq!(pane_of(&folded, "abc"), Some(PaneId(7)), "names in any case");
        assert_eq!(pane_of(&environ(&["TERMINALROOSTER_PANE_ID=208"]), "abc"), None, "started before this was kept");
        assert_eq!(pane_of(&environ(&[]), "abc"), None);
    }

    #[test]
    fn a_line_tells_what_takes_up_the_computer() {
        let totals = Totals {
            memory: 64 * GB,
            available: 44 * GB,
            commit_limit: 114 * GB,
            committed: 31 * GB,
            kernel_nonpaged: GB,
            kernel_paged: GB / 2,
            processes: 312,
            threads: 5800,
            handles: 140_000,
        };
        let procs = [
            proc("rust-analyzer.exe", 3 * GB + GB / 2, 0.0, Some(208)),
            proc("claude.exe", GB / 2, 3.0, Some(208)),
            proc("rustc.exe", GB, 96.0, Some(208)),
            proc("rustc.exe", GB, 99.0, Some(208)),
            proc("java.exe", 4 * GB, 0.0, Some(361)),
            proc("Java.exe", 2 * GB, 0.0, Some(361)),
            proc("firefox.exe", GB, 30.0, None),
        ];
        let running = HashSet::from([PaneId(208)]);
        assert_eq!(
            line(&totals, &procs, &running),
            "memory 20.0 GB of 64.0 GB, asked for 31.0 GB of 114.0 GB, system 1.0 GB + 0.5 GB, 312 processes, \
             5800 threads, 140000 handles | in terminals: 4 programs 6.0 GB | left by closed terminals: 2 programs \
             6.0 GB (java.exe ×2 6.0 GB) | most memory: java.exe ×2 6.0 GB, rust-analyzer.exe 3.5 GB, rustc.exe ×2 \
             2.0 GB, firefox.exe 1.0 GB, claude.exe 0.5 GB | busiest (100% is one processor): rustc.exe ×2 195%, \
             firefox.exe 30%"
        );
    }

    #[test]
    fn memory_runs_out_when_little_is_free_or_most_is_asked_for() {
        let totals = Totals { memory: 64 * GB, available: 30 * GB, commit_limit: 114 * GB, ..Totals::default() };
        assert!(!Totals { committed: 60 * GB, ..totals }.low());
        assert!(Totals { committed: 104 * GB, ..totals }.low(), "nearly all that may be asked for");
        assert!(Totals { available: 3 * GB, committed: 60 * GB, ..totals }.low(), "nearly none free");
        let line = line(&Totals { committed: 104 * GB, ..totals }, &[], &HashSet::new());
        assert!(line.contains("| MEMORY RUNS OUT |"), "{line}");
    }

    /// A process's use of the processors is what it used between two looks,
    /// with nothing of the process kept open in between.
    #[test]
    fn a_busy_process_is_told_by_the_time_it_used_since_the_last_look() {
        let _alone = measuring();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spinning = stop.clone();
        let spin = std::thread::spawn(move || {
            while !spinning.load(std::sync::atomic::Ordering::Relaxed) {
                std::hint::spin_loop();
            }
        });
        let me = std::env::current_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        let mine = |procs: &[Proc]| procs.iter().filter(|p| p.name == me).map(|p| p.cpu).fold(0.0, f32::max);
        let mut used = Used::default();
        let first = processes("none", &mut used);
        assert!(first.len() > 5 && first.iter().any(|p| p.memory > 0), "the computer's processes, with what they hold");
        assert_eq!(mine(&first), 0.0, "nothing to tell from one look");
        std::thread::sleep(Duration::from_millis(700));
        let second = processes("none", &mut used);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        spin.join().unwrap();
        let cpu = mine(&second);
        // One thread spinning: about one processor, less on a busy computer.
        assert!((20.0..400.0).contains(&cpu), "this process used {cpu}% of a processor");
    }

    /// The tests that keep processors busy to measure them run one at a
    /// time: each would be in the other's numbers.
    fn measuring() -> std::sync::MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        ONE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How busy this computer is: its memory, and what the processors do
    /// between two looks.
    #[test]
    fn this_computers_use_is_told() {
        let _alone = measuring();
        let sane = |busy: &Utilization| {
            assert!(busy.memory > 0 && busy.memory_used > 0 && busy.memory_used <= busy.memory, "{busy:?}");
            assert!(busy.processors >= 1 && (0.0..=100.0).contains(&busy.cpu), "{busy:?}");
            assert!((0.0..=100.0).contains(&busy.memory_percent()), "{busy:?}");
        };
        let mut sampler = Sampler::new().expect("the system says");
        let first = sampler.look().expect("a first look");
        sane(&first);
        assert_eq!(sampler.look(), Some(first), "right after it, the same");

        // Half of the processors kept busy for a while: it shows.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spinning: Vec<_> = (0..first.processors.div_ceil(2))
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                })
            })
            .collect();
        std::thread::sleep(Duration::from_millis(700));
        let busy = sampler.look().expect("a later look");
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for thread in spinning {
            thread.join().unwrap();
        }
        sane(&busy);
        assert!(busy.cpu > 25.0, "half of the processors spinning: {busy:?}");
        // Asked as the front ends ask.
        sane(&utilization().expect("the system says"));
        assert_eq!(Utilization { memory: 0, memory_used: 0, ..busy }.memory_percent(), 0.0);
    }

    #[test]
    fn the_record_is_kept_on_disk_and_starts_over_when_it_is_long() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        let mut record = Record::new(&logs);
        assert!(!logs.exists(), "nothing until there is a line");
        record.write("one");
        record.write("two");
        let text = std::fs::read_to_string(logs.join(FILE)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with(" one") && lines[1].ends_with(" two"), "{text}");
        assert_eq!(lines[0].len(), "2026-12-08 08:00:00 one".len(), "each with when it was");

        let long = "x".repeat(1 << 20);
        for _ in 0..8 {
            if logs.join(OLD_FILE).exists() {
                break;
            }
            record.write(&long);
        }
        record.write("after");
        let old = std::fs::metadata(logs.join(OLD_FILE)).unwrap().len();
        assert!(old > MAX_SIZE, "what was there is kept once: {old}");
        let text = std::fs::read_to_string(logs.join(FILE)).unwrap();
        assert!(text.ends_with(" after\n") && text.len() < 100, "and the file starts over");
    }
}
