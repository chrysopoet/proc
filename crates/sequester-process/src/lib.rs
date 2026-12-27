//! The process adapter of sequester (ADR k6dh): [`System`] implements the [`Program`] port on this
//! machine. Every program is started in its own process group (a job object on Windows), so
//! an interruption or a time limit stops the group. On macOS and Linux a cancellation also
//! targets visible descendants that changed groups before the root exited. Output
//! goes to files, never to pipes, so a process left holding one cannot hold the caller.
//!
//! Its `unsafe` code is in the `platform` module, with a comment on why each block is sound.

// Every public item is documented: a product that depends on sequester reads this API in rustdoc.
#![warn(missing_docs)]

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use sequester::{
    Error, Execution, Program, Reading, Service, ServiceState, Start, Stderr, Stdout, Stopped,
    TAIL_BYTES,
};

/// How often a running program is checked against its time limit and for an interruption, and a
/// stopping one for its end.
const POLL: Duration = Duration::from_millis(5);

/// Starts programs on this machine.
#[derive(Default)]
pub struct System {
    /// Set when the user interrupts (Ctrl-C). Waits end promptly and stop what they wait for.
    interrupted: Arc<AtomicBool>,
    /// How a command's wait is paced (ADR b3wp).
    pace: Pace,
    #[cfg(target_os = "linux")]
    kill_on_parent_exit: bool,
}

/// How a command's wait is paced: the period of its other work, and whether it sleeps on the
/// child's exit (ADR b3wp).
#[derive(Clone, Copy)]
struct Pace {
    /// The timeout of each wait, and so the period of the other work.
    poll: Duration,
    /// Whether the wait wakes on the child's exit. When not, it polls, as on a system with no such
    /// wait.
    on_exit: bool,
}

impl Default for Pace {
    fn default() -> Self {
        Pace {
            poll: POLL,
            on_exit: true,
        }
    }
}

impl System {
    /// A system that stops what it waits for when `interrupted` is set, as on Ctrl-C.
    pub fn new(interrupted: Arc<AtomicBool>) -> Self {
        System {
            interrupted,
            ..Self::default()
        }
    }

    /// Ask Linux to kill each direct child when the thread that spawned it exits.
    /// Use only when that thread owns the child's entire lifetime. A program can
    /// clear the signal, and it does not propagate to grandchildren.
    #[cfg(target_os = "linux")]
    pub fn kill_on_parent_exit(mut self) -> Self {
        self.kill_on_parent_exit = true;
        self
    }

    /// For tests: the period of a command's other work, in place of 5 ms. A wait still wakes at a
    /// command's end, so the period does not delay it (ADR b3wp).
    #[doc(hidden)]
    pub fn with_poll(mut self, poll: Duration) -> Self {
        self.pace.poll = poll;
        self
    }

    /// For tests: a command's wait polls, as on a system that cannot wait on an exit (ADR b3wp).
    #[doc(hidden)]
    pub fn without_exit_wait(mut self) -> Self {
        self.pace.on_exit = false;
        self
    }
}

/// The files that hold a program's kept output.
struct Outputs {
    stdout: Option<File>,
    stderr: Option<File>,
    /// A streamed command's standard output (ADR k6dh): the named file it writes, removed when
    /// dropped, and the handle sequester reads it through, which has a position of its own.
    streamed: Option<(tempfile::NamedTempFile, File)>,
}

/// What a command is run for: a service, a command whose output is read at its end, or a command
/// whose output is handed as it is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Service,
    Command,
    Streamed,
}

/// The command for a start: no shell, empty standard input, its folder and environment, and its
/// output sent where the start says. A service's kept standard output is discarded.
fn command(start: &Start, kind: Kind) -> Result<(Command, Outputs), Error> {
    let mut command = Command::new(start.program());
    command.args(start.arguments()).stdin(Stdio::null());
    if let Some(dir) = start.working_dir() {
        command.current_dir(dir);
    }
    if start.clears_env() {
        command.env_clear();
    }
    for (key, value) in start.env_changes() {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    let file = || -> Result<(File, Stdio), Error> {
        let file = tempfile::tempfile().map_err(Error::Machine)?;
        let stdio = Stdio::from(file.try_clone().map_err(Error::Machine)?);
        Ok((file, stdio))
    };
    let mut streamed = None;
    let stdout = match (start.stdout_to(), kind) {
        (Stdout::Inherit, _) => {
            command.stdout(Stdio::inherit());
            None
        }
        (Stdout::Discard, _) => {
            command.stdout(Stdio::null());
            None
        }
        (Stdout::Keep, Kind::Service) => {
            command.stdout(Stdio::null());
            None
        }
        (Stdout::Keep, Kind::Command) => {
            let (file, stdio) = file()?;
            command.stdout(stdio);
            Some(file)
        }
        (Stdout::Keep, Kind::Streamed) => {
            // Owner-only, and removed when dropped. The reader is opened apart from the handle the
            // command writes through, so reading never moves where the command writes.
            let named = tempfile::NamedTempFile::new().map_err(Error::Machine)?;
            let reader = File::open(named.path()).map_err(Error::Machine)?;
            command.stdout(Stdio::from(
                named.as_file().try_clone().map_err(Error::Machine)?,
            ));
            streamed = Some((named, reader));
            None
        }
    };
    let stderr = match start.stderr_to() {
        Stderr::Inherit => {
            command.stderr(Stdio::inherit());
            None
        }
        Stderr::Tail => {
            let (file, stdio) = file()?;
            command.stderr(stdio);
            Some(file)
        }
        Stderr::Append(path) => {
            let file = appending(&path).map_err(Error::Machine)?;
            command.stderr(Stdio::from(file.try_clone().map_err(Error::Machine)?));
            Some(file)
        }
    };
    Ok((
        command,
        Outputs {
            stdout,
            stderr,
            streamed,
        },
    ))
}

/// The caller's file at `path`, opened to append to and to read its tail, made owner-only if it is
/// not there (ADR k6dh).
fn appending(path: &std::path::Path) -> io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Hands `stdout` what the command wrote to `reader` since the last call, up to the file's end.
fn hand(reader: &mut File, stdout: &mut dyn FnMut(&[u8])) -> io::Result<()> {
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut buffer)? {
            0 => return Ok(()),
            read => stdout(&buffer[..read]),
        }
    }
}

/// The whole of a file a program wrote.
fn whole(file: &mut File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The last [`TAIL_BYTES`] at most of a file a program writes.
fn tail_of(file: &mut File) -> io::Result<Vec<u8>> {
    let length = file.metadata()?.len();
    let from = length.saturating_sub(TAIL_BYTES as u64);
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(from))?;
    file.take(TAIL_BYTES as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Where a streamed command's standard output is handed (ADR k6dh).
type Sink<'a> = &'a mut dyn FnMut(&[u8]);

/// Outcome for a caller passing the remaining budget of a larger plan.
/// A missing execution means the command was never dispatched.
#[derive(Debug)]
pub enum PlanOutcome {
    /// The process ended. Inspect its code even when stdout is empty.
    Exited(Execution),
    /// The host flag stopped dispatch or interrupted a running command.
    Cancelled(Option<Execution>),
    /// The remaining budget expired before dispatch or during execution.
    Deadline(Option<Execution>),
}

impl System {
    /// Run one authorized command using the host flag supplied to [System::new].
    /// Setup spends the budget too. Cancellation wins a tie before dispatch.
    /// After dispatch the usual wait checks exit first, then cancellation and
    /// time at each poll. Reaping and cleanup can extend beyond the deadline.
    /// Stopped executions retain resource readings but discard standard output.
    pub fn execute_plan(&self, start: &Start, remaining: Duration) -> Result<PlanOutcome, Error> {
        let began = Instant::now();
        if self.interrupted.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(PlanOutcome::Cancelled(None));
        }
        if remaining.is_zero() {
            return Ok(PlanOutcome::Deadline(None));
        }
        self.supervise(start, Some(remaining), None, Some(began))
    }

    /// Runs a command to its end. With `stdout`, its output is handed as it is written (ADR k6dh):
    /// at each poll of the wait, and once more after the command has ended.
    fn run(
        &self,
        start: &Start,
        limit: Option<Duration>,
        stdout: Option<Sink<'_>>,
    ) -> Result<Execution, Error> {
        match self.supervise(start, limit, stdout, None)? {
            PlanOutcome::Exited(run) | PlanOutcome::Deadline(Some(run)) => Ok(run),
            PlanOutcome::Cancelled(_) => Err(Error::Interrupted),
            PlanOutcome::Deadline(None) => unreachable!("only a plan checks before dispatch"),
        }
    }

    fn supervise(
        &self,
        start: &Start,
        limit: Option<Duration>,
        stdout: Option<Sink<'_>>,
        plan: Option<Instant>,
    ) -> Result<PlanOutcome, Error> {
        let kind = match stdout {
            Some(_) => Kind::Streamed,
            None => Kind::Command,
        };
        let (mut command, mut outputs) = command(start, kind)?;
        let began = Instant::now();
        let limit = if let (Some(since), Some(budget)) = (plan, limit) {
            if self.interrupted.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(PlanOutcome::Cancelled(None));
            }
            let left = budget.saturating_sub(began.duration_since(since));
            if left.is_zero() {
                return Ok(PlanOutcome::Deadline(None));
            }
            Some(left)
        } else {
            limit
        };
        #[cfg(target_os = "linux")]
        if self.kill_on_parent_exit {
            platform::bind_to_parent(&mut command);
        }
        let (mut child, group) = platform::spawn(&mut command).map_err(Error::not_started)?;
        let root = child.id();
        // The largest footprint of the command's process tree at a sample (ADR k6dh).
        let mut tree_peak: Option<u64> = None;
        // A read that fails stops the handing; its error is returned once the command has ended.
        let mut handed: io::Result<()> = Ok(());
        let mut reading = outputs
            .streamed
            .as_mut()
            .map(|(_, reader)| reader)
            .zip(stdout);
        let mut each_poll = || {
            if let (Some((reader, stdout)), Ok(())) = (&mut reading, &handed) {
                handed = hand(reader, *stdout);
            }
            if let Some(sum) = platform::tree_footprint(root) {
                tree_peak = Some(tree_peak.map_or(sum, |peak| peak.max(sum)));
            }
        };
        let waited = platform::wait(
            &mut child,
            &group,
            began,
            limit,
            &self.interrupted,
            self.pace,
            &mut each_poll,
        );
        // Whatever the command left running ends with it, whatever happened to the wait.
        group.kill();
        // What the command wrote after the last poll.
        each_poll();
        handed.map_err(Error::Machine)?;
        let waited = waited.map_err(Error::Machine)?;
        if waited.interrupted && plan.is_none() {
            return Err(Error::Interrupted);
        }
        let stopped = waited.timed_out || waited.interrupted;
        let stdout = match (&mut outputs.stdout, stopped) {
            (Some(file), false) => whole(file).map_err(Error::Machine)?,
            _ => Vec::new(),
        };
        let stderr_tail = match &mut outputs.stderr {
            Some(file) => tail_of(file).map_err(Error::Machine)?,
            None => Vec::new(),
        };
        let execution = Execution {
            stdout,
            stderr_tail,
            code: if stopped { None } else { waited.status.code() },
            elapsed: waited.elapsed,
            timed_out: waited.timed_out,
            peak_memory: waited.peak_memory,
            tree_peak_footprint: tree_peak,
        };
        Ok(if waited.interrupted {
            PlanOutcome::Cancelled(Some(execution))
        } else if waited.timed_out {
            PlanOutcome::Deadline(Some(execution))
        } else {
            PlanOutcome::Exited(execution)
        })
    }
}

impl Program for System {
    fn execute(&self, start: &Start, limit: Option<Duration>) -> Result<Execution, Error> {
        self.run(start, limit, None)
    }

    fn execute_streaming(
        &self,
        start: &Start,
        limit: Option<Duration>,
        stdout: &mut dyn FnMut(&[u8]),
    ) -> Result<Execution, Error> {
        self.run(start, limit, Some(stdout))
    }

    fn start(&self, start: &Start) -> Result<Box<dyn Service>, Error> {
        let (mut command, outputs) = command(start, Kind::Service)?;
        #[cfg(target_os = "linux")]
        let account = platform::account::Account::prepare(&mut command);
        #[cfg(target_os = "linux")]
        if self.kill_on_parent_exit {
            platform::bind_to_parent(&mut command);
        }
        let (child, group) = platform::spawn(&mut command).map_err(Error::not_started)?;
        Ok(Box::new(Running {
            #[cfg(target_os = "linux")]
            account,
            #[cfg(target_os = "linux")]
            charge: None,
            child,
            group,
            grace: start.grace_time(),
            stderr: outputs.stderr,
            ended: None,
            stopped: None,
        }))
    }
}

/// A service started by [`System`]. Its first process is reaped by [`platform::try_reap`] and
/// [`platform::reap`], which read its peak memory and footprint as they do; never through `Child`.
struct Running {
    #[cfg(target_os = "linux")]
    account: Option<platform::account::Account>,
    #[cfg(target_os = "linux")]
    charge: Option<u64>,
    child: Child,
    group: platform::Group,
    grace: Duration,
    stderr: Option<File>,
    /// How its first process ended, once it has been reaped.
    ended: Option<Ended>,
    /// Once it has been stopped: what it used, or `None` when that could not be read.
    stopped: Option<Option<Stopped>>,
}

/// How a process ended: its status, its peak memory in bytes, and, on macOS and when it was asked
/// for, its lifetime peak physical footprint in bytes.
#[derive(Clone, Copy)]
struct Ended {
    status: ExitStatus,
    peak_memory: Option<u64>,
    peak_footprint: Option<u64>,
}

/// Whether the footprint of a process is read when it ends: a service's is, a command's is not,
/// because a command's [`Execution`] has no footprint.
const FOOTPRINT: bool = true;

impl Service for Running {
    #[cfg(target_os = "linux")]
    fn cgroup_peak(&self) -> Option<u64> {
        self.charge
    }

    fn pid(&mut self) -> Option<u32> {
        match self.state() {
            Ok(ServiceState::Running) => Some(self.child.id()),
            _ => None,
        }
    }

    fn state(&mut self) -> Result<ServiceState, Error> {
        if self.ended.is_none() {
            self.ended = platform::try_reap(&mut self.child, FOOTPRINT).map_err(Error::Machine)?;
        }
        Ok(match &self.ended {
            Some(ended) => ServiceState::Exited(ended.status.code()),
            None => ServiceState::Running,
        })
    }

    fn memory(&mut self) -> Result<Option<Reading>, Error> {
        if self.state()? != ServiceState::Running {
            return Ok(None);
        }
        platform::memory_now(&self.child).map_err(Error::Machine)
    }

    fn tail(&mut self) -> Result<Vec<u8>, Error> {
        match &mut self.stderr {
            Some(file) => tail_of(file).map_err(Error::Machine),
            None => Ok(Vec::new()),
        }
    }

    /// Asks the group to end. When its first process has ended, or after the grace time, whatever
    /// remains is killed, and the first process is reaped for its peak memory.
    fn stop(&mut self) -> Result<Stopped, Error> {
        match self.stopped {
            Some(Some(stopped)) => Ok(stopped),
            Some(None) => Err(Error::Machine(io::Error::other(
                "the memory of the service could not be read when it was stopped",
            ))),
            None => {
                let result = self.end();
                #[cfg(target_os = "linux")]
                if let Some(account) = self.account.take() {
                    self.charge = account.peak();
                }
                // Whatever happened, the service is not stopped twice.
                self.stopped = Some(result.as_ref().ok().copied());
                result.map_err(Error::Machine)
            }
        }
    }
}

impl Running {
    fn end(&mut self) -> io::Result<Stopped> {
        // Read before the stop signal, while the group's processes still run (ADR k6dh).
        let group = platform::group_peaks(&self.group);
        if self.ended.is_none() {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let detached = platform::detached::Detached::below(self.child.id() as libc::pid_t);
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            detached.terminate();
            self.group.terminate();
            let deadline = Instant::now() + self.grace;
            while self.ended.is_none() && Instant::now() < deadline {
                match platform::try_reap(&mut self.child, FOOTPRINT) {
                    Ok(Some(ended)) => self.ended = Some(ended),
                    Ok(None) => thread::sleep(POLL),
                    Err(error) => {
                        self.group.kill();
                        return Err(error);
                    }
                }
            }
        }
        self.group.kill();
        let ended = match self.ended {
            Some(ended) => ended,
            None => {
                let ended = platform::reap(&mut self.child, FOOTPRINT)?;
                self.ended = Some(ended);
                ended
            }
        };
        Ok(Stopped {
            peak_memory: ended.peak_memory,
            peak_footprint: ended.peak_footprint,
            group_peak_memory: group.as_ref().and_then(|group| group.memory),
            group_peak_footprint: group.as_ref().and_then(|group| group.footprint),
            group_unread: group.map_or(0, |group| group.unread),
        })
    }
}

/// The lifetime peaks of the processes of a group, summed: resident memory on Linux and Windows,
/// the physical footprint on macOS. `None` for a figure the system does not keep.
#[derive(Debug, Default, PartialEq, Eq)]
struct GroupPeaks {
    memory: Option<u64>,
    footprint: Option<u64>,
    /// Processes listed but not read: they ended or refused in between.
    unread: u32,
}

impl GroupPeaks {
    /// Adds one process's reading: its peak in bytes, or `None` when it could not be read.
    fn add(&mut self, peak: Option<u64>, footprint: bool) {
        let sum = if footprint {
            &mut self.footprint
        } else {
            &mut self.memory
        };
        match peak {
            Some(bytes) => *sum = Some(sum.unwrap_or(0).saturating_add(bytes)),
            None => self.unread += 1,
        }
    }

    /// No process read yet: the figure the system keeps is zero, the other is absent.
    fn empty(footprint: bool) -> GroupPeaks {
        if footprint {
            GroupPeaks {
                footprint: Some(0),
                ..GroupPeaks::default()
            }
        } else {
            GroupPeaks {
                memory: Some(0),
                ..GroupPeaks::default()
            }
        }
    }
}

impl Drop for Running {
    /// Stops the service, unless [`Service::stop`] already has.
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// How a command's wait ended: its status, how long it ran, its peak memory in bytes, and why it was
/// stopped, if it was. The time is read as the wait wakes, before the child is reaped (ADR b3wp).
struct Waited {
    status: ExitStatus,
    elapsed: Duration,
    peak_memory: Option<u64>,
    timed_out: bool,
    interrupted: bool,
}

/// Process groups, waiting, and memory, for each system, for a command and a service alike.
/// Unix: a process group, and `wait4`, which returns the child's own resource use when it is reaped.
/// Windows: a job object that ends its processes when it closes, and the peak working set read from
/// the process handle after the process exits. Both memory figures are the largest resident memory
/// of the process. macOS also: a service's lifetime peak physical footprint, read with `waitid`
/// (`WNOWAIT`) and `proc_pid_rusage` after it has ended and before `wait4` reaps it.
#[cfg(unix)]
mod platform {
    #[cfg(target_os = "linux")]
    pub(super) mod account;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) mod detached;

    use std::io;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, ExitStatus};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use sequester::Reading;

    use super::{Ended, GroupPeaks, Pace, Waited};

    /// Reaps the child if it has ended, with its own resource use, without waiting. With
    /// `footprint`, its peak footprint is read first, on macOS.
    pub fn try_reap(child: &mut Child, footprint: bool) -> io::Result<Option<Ended>> {
        wait4(child, libc::WNOHANG, footprint)
    }

    /// Waits until the child has ended, and reaps it with its own resource use. With `footprint`,
    /// its peak footprint is read first, on macOS.
    pub fn reap(child: &mut Child, footprint: bool) -> io::Result<Ended> {
        loop {
            match wait4(child, 0, footprint) {
                Ok(Some(ended)) => return Ok(ended),
                Ok(None) => continue,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn pid(child: &Child) -> io::Result<libc::pid_t> {
        libc::pid_t::try_from(child.id()).map_err(|_| io::Error::other("a process id out of range"))
    }

    fn wait4(child: &Child, options: libc::c_int, footprint: bool) -> io::Result<Option<Ended>> {
        let pid = pid(child)?;
        #[cfg(target_os = "macos")]
        let peak_footprint = if footprint {
            match footprint_at_end(pid, options)? {
                Some(bytes) => Some(bytes),
                // It has not ended.
                None => return Ok(None),
            }
        } else {
            None
        };
        // Other Unix systems keep no lifetime peak footprint.
        #[cfg(not(target_os = "macos"))]
        let peak_footprint = {
            let _ = footprint;
            None
        };
        let mut status: libc::c_int = 0;
        // SAFETY: `pid` is our own child, reaped only here; `status` and `usage` are valid for
        // writes for the duration of the call.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        let reaped = unsafe { libc::wait4(pid, &mut status, options, &mut usage) };
        if reaped == pid {
            Ok(Some(Ended {
                status: ExitStatus::from_raw(status),
                peak_memory: Some(peak_bytes(&usage)),
                peak_footprint,
            }))
        } else if reaped == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(None)
        }
    }

    /// Waits until the child `pid` has ended (or, with `WNOHANG` in `options`, sees whether it has),
    /// without reaping it, and reads the lifetime peak of its physical footprint, which the kernel
    /// keeps on macOS only, while it is a zombie. `None` when it has not ended. The caller reaps it.
    #[cfg(target_os = "macos")]
    fn footprint_at_end(pid: libc::pid_t, options: libc::c_int) -> io::Result<Option<u64>> {
        let id =
            libc::id_t::try_from(pid).map_err(|_| io::Error::other("a process id out of range"))?;
        // SAFETY: `info` is valid for writes for the call. WNOWAIT leaves the child to be reaped by
        // `wait4`, so its process id stays ours while it is read below.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOWAIT | (options & libc::WNOHANG);
        if unsafe { libc::waitid(libc::P_PID, id, &mut info, flags) } == -1 {
            return Err(io::Error::last_os_error());
        }
        if info.si_pid != pid {
            return Ok(None);
        }
        Ok(Some(rusage(pid)?.ri_lifetime_max_phys_footprint))
    }

    /// The kernel's resource use of our child `pid`, which is running, or ended and not yet reaped.
    #[cfg(target_os = "macos")]
    fn rusage(pid: libc::pid_t) -> io::Result<libc::rusage_info_v4> {
        // SAFETY: `usage` is a `rusage_info_v4`, the struct the flavor RUSAGE_INFO_V4 writes, valid
        // for writes for the call; `pid` is our child, not yet reaped, so its id is still ours.
        let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        let read = unsafe {
            libc::proc_pid_rusage(
                pid,
                libc::RUSAGE_INFO_V4,
                (&mut usage as *mut libc::rusage_info_v4).cast::<libc::rusage_info_t>(),
            )
        };
        if read != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(usage)
    }

    /// The most processes one sample walks, so a sample has a bound however many there are (ADR k6dh).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    const TREE_LIMIT: usize = 4096;

    /// The physical footprint now of `root` and of every process below it by parent id, summed
    /// (ADR k6dh). `None` when `root` cannot be read; a descendant that cannot be read is left out.
    #[cfg(target_os = "macos")]
    pub fn tree_footprint(root: u32) -> Option<u64> {
        let root = libc::pid_t::try_from(root).ok()?;
        let mut sum = rusage(root).ok()?.ri_phys_footprint;
        let mut queue = children_of(root);
        let mut next = 0;
        while next < queue.len() && next < TREE_LIMIT {
            let pid = queue[next];
            next += 1;
            if let Ok(usage) = rusage(pid) {
                sum = sum.saturating_add(usage.ri_phys_footprint);
            }
            queue.extend(children_of(pid));
        }
        Some(sum)
    }

    /// The ids of the processes whose parent is `pid` now. A list that cannot be read is empty.
    #[cfg(target_os = "macos")]
    fn children_of(pid: libc::pid_t) -> Vec<libc::pid_t> {
        let mut capacity = 16usize;
        loop {
            let mut pids = vec![0 as libc::pid_t; capacity];
            let Ok(bytes) = libc::c_int::try_from(capacity * std::mem::size_of::<libc::pid_t>())
            else {
                return Vec::new();
            };
            // SAFETY: `pids` is valid for writes of `bytes` bytes for the call, which writes at
            // most that many. Like `proc_listpgrppids`, it returns the number of ids, not of bytes
            // (checked on macOS 27.2.1, ADR k6dh).
            let written = unsafe { libc::proc_listchildpids(pid, pids.as_mut_ptr().cast(), bytes) };
            let Ok(written) = usize::try_from(written) else {
                return Vec::new();
            };
            // A full buffer may have cut the list short: ask again with a larger one, up to the bound.
            if written < capacity || capacity >= TREE_LIMIT {
                pids.truncate(written.min(capacity));
                pids.retain(|&child| child > 0);
                return pids;
            }
            capacity *= 4;
        }
    }

    /// Other systems have no tree footprint: the group figures of ADR k6dh are what they keep.
    #[cfg(not(target_os = "macos"))]
    pub fn tree_footprint(_root: u32) -> Option<u64> {
        None
    }

    /// The memory of a running child now: on macOS its resident size and physical footprint.
    #[cfg(target_os = "macos")]
    pub fn memory_now(child: &Child) -> io::Result<Option<Reading>> {
        let usage = rusage(pid(child)?)?;
        Ok(Some(Reading {
            resident: usage.ri_resident_size,
            footprint: Some(usage.ri_phys_footprint),
        }))
    }

    /// The memory of a running child now: on Linux its resident size, from `/proc`. `None` when the
    /// process is gone, or has ended and has no memory left.
    #[cfg(target_os = "linux")]
    pub fn memory_now(child: &Child) -> io::Result<Option<Reading>> {
        let status = match std::fs::read_to_string(format!("/proc/{}/status", child.id())) {
            Ok(status) => status,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(resident_from_status(&status).map(|resident| Reading {
            resident,
            footprint: None,
        }))
    }

    /// The `VmRSS` line of a `/proc/<pid>/status` file, in bytes.
    #[cfg(any(target_os = "linux", test))]
    pub fn resident_from_status(status: &str) -> Option<u64> {
        kib_line(status, "VmRSS:")
    }

    /// A line of a `/proc/<pid>/status` file in kibibytes, such as `VmHWM:`, in bytes.
    #[cfg(any(target_os = "linux", test))]
    pub fn kib_line(status: &str, key: &str) -> Option<u64> {
        let line = status.lines().find(|line| line.starts_with(key))?;
        let kib: u64 = line
            .trim_start_matches(key)
            .trim()
            .trim_end_matches("kB")
            .trim()
            .parse()
            .ok()?;
        Some(kib * 1024)
    }

    /// Other Unix systems are not supported, and have no reading.
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn memory_now(_child: &Child) -> io::Result<Option<Reading>> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    /// The process group of a started program. Its id is the id of its first process.
    pub struct Group(libc::pid_t);

    /// The lifetime peaks of the processes of the group now, or `None` when it cannot be listed:
    /// on macOS their physical footprints.
    #[cfg(target_os = "macos")]
    pub fn group_peaks(group: &Group) -> Option<GroupPeaks> {
        let mut peaks = GroupPeaks::empty(true);
        for pid in group_members(group.0)? {
            peaks.add(
                rusage(pid)
                    .ok()
                    .map(|usage| usage.ri_lifetime_max_phys_footprint),
                true,
            );
        }
        Some(peaks)
    }

    /// The processes of the group `pgid`, from the kernel's list.
    #[cfg(target_os = "macos")]
    fn group_members(pgid: libc::pid_t) -> Option<Vec<libc::pid_t>> {
        let mut capacity = 64usize;
        loop {
            let mut pids = vec![0 as libc::pid_t; capacity];
            let bytes =
                libc::c_int::try_from(capacity * std::mem::size_of::<libc::pid_t>()).ok()?;
            // SAFETY: `pids` is valid for writes of `bytes` bytes for the call, which writes at
            // most that many. Unlike `proc_listpids`, it returns the number of ids, not of bytes
            // (checked 2026-12-05).
            let written = unsafe { libc::proc_listpgrppids(pgid, pids.as_mut_ptr().cast(), bytes) };
            let written = usize::try_from(written).ok()?;
            // A full buffer may have cut the list short: ask again with a larger one.
            if written < capacity {
                pids.truncate(written);
                pids.retain(|&pid| pid > 0);
                return Some(pids);
            }
            capacity *= 4;
            if capacity > 1 << 20 {
                return None;
            }
        }
    }

    /// The lifetime peaks of the processes of the group now, or `None` when it cannot be listed:
    /// on Linux the sum of their `VmHWM`.
    #[cfg(target_os = "linux")]
    pub fn group_peaks(group: &Group) -> Option<GroupPeaks> {
        let mut peaks = GroupPeaks::empty(false);
        for entry in std::fs::read_dir("/proc").ok()? {
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            // A process that ended since the listing is not a member, and not unread.
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            if group_of_stat(&stat) != Some(group.0) {
                continue;
            }
            let peak = std::fs::read_to_string(format!("/proc/{pid}/status"))
                .ok()
                .and_then(|status| kib_line(&status, "VmHWM:"));
            peaks.add(peak, false);
        }
        Some(peaks)
    }

    /// Other Unix systems are not supported, and have no reading.
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn group_peaks(_group: &Group) -> Option<GroupPeaks> {
        None
    }

    /// The process group of a `/proc/<pid>/stat` line: the fifth field, the third after the name,
    /// which is in parentheses and may hold spaces and parentheses itself.
    #[cfg(any(target_os = "linux", test))]
    pub fn group_of_stat(stat: &str) -> Option<libc::pid_t> {
        let after_name = &stat[stat.rfind(')')? + 1..];
        after_name.split_whitespace().nth(2)?.parse().ok()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn bind_to_parent(command: &mut Command) {
        let parent = std::process::id();
        // SAFETY: the child performs Linux system calls with scalar arguments only.
        // No allocation or locks between fork and exec. Check after arming since
        // Linux does not send the signal retroactively if the parent already died.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
    }

    pub fn spawn(command: &mut Command) -> io::Result<(Child, Group)> {
        command.process_group(0);
        let child = command.spawn()?;
        let pid = pid(&child)?;
        Ok((child, Group(pid)))
    }

    impl Group {
        // Only before reaping. After the wait the root PID may belong to a stranger.
        fn cancel(&self) {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            drop(detached::Detached::below(self.0));
            self.kill();
        }

        /// Asks every process of the group to end.
        pub fn terminate(&self) {
            self.signal(libc::SIGTERM);
        }

        /// Ends every process of the group at once. A group with no process left is not an error.
        pub fn kill(&self) {
            self.signal(libc::SIGKILL);
        }

        fn signal(&self, signal: libc::c_int) {
            // SAFETY: kill(2) with a negative id signals the process group of that id, which this
            // program created in `spawn`. An ended group returns ESRCH, which is ignored. The id
            // could only be reused by a new group after every process of ours has ended and the
            // first one was reaped, a window of microseconds in which a stray signal needs a new
            // group with exactly this id.
            unsafe {
                libc::kill(-self.0, signal);
            }
        }
    }

    /// A wait for a child's exit (ADR b3wp): it wakes as soon as the child ends, or after its
    /// timeout. Where the system has no such wait, or a test turns it off, it only sleeps for the
    /// timeout, and the caller polls.
    pub struct ExitWait(Inner);

    enum Inner {
        /// No wait on the exit: sleep.
        Sleep,
        /// The child had ended already when the wait was set up (macOS reports it so).
        #[cfg(target_os = "macos")]
        Ended,
        /// A descriptor that becomes ready when the child ends: a kqueue with `NOTE_EXIT` on macOS,
        /// a pidfd on Linux.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Ready(std::os::fd::OwnedFd),
    }

    impl ExitWait {
        /// Sets up the wait for `child`. When it cannot be, the wait sleeps.
        pub fn new(child: &Child, on_exit: bool) -> ExitWait {
            if !on_exit {
                return ExitWait(Inner::Sleep);
            }
            ExitWait(watch(child).unwrap_or(Inner::Sleep))
        }

        /// Waits for the child to end, for at most `timeout`. Whether it ended is for the caller
        /// to see: a wake for another reason, such as a signal, is not an error.
        pub fn wait(&mut self, timeout: Duration) -> io::Result<()> {
            match &self.0 {
                Inner::Sleep => thread::sleep(timeout),
                #[cfg(target_os = "macos")]
                Inner::Ended => {}
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                Inner::Ready(fd) => ready(fd, timeout)?,
            }
            Ok(())
        }
    }

    #[cfg(target_os = "macos")]
    fn watch(child: &Child) -> Option<Inner> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let pid = pid(child).ok()?;
        // SAFETY: `kqueue` returns a new descriptor or -1; the descriptor is owned from here, and
        // closed once, when `OwnedFd` drops. `change` is valid for the call, which reads one.
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return None;
        }
        let queue = unsafe { OwnedFd::from_raw_fd(queue) };
        unsafe {
            libc::fcntl(queue.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        }
        let change = libc::kevent {
            ident: usize::try_from(pid).ok()?,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        let set = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if set == 0 {
            return Some(Inner::Ready(queue));
        }
        // The child has ended already, and is not yet reaped: there is nothing to wait for.
        if io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return Some(Inner::Ended);
        }
        None
    }

    #[cfg(target_os = "macos")]
    fn ready(queue: &std::os::fd::OwnedFd, timeout: Duration) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let timeout = libc::timespec {
            tv_sec: libc::time_t::try_from(timeout.as_secs()).unwrap_or(libc::time_t::MAX),
            tv_nsec: libc::c_long::from(timeout.subsec_nanos()),
        };
        // SAFETY: `event` is valid for one write for the call, and `timeout` for a read.
        let mut event: libc::kevent = unsafe { std::mem::zeroed() };
        let got = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                std::ptr::null(),
                0,
                &mut event,
                1,
                &timeout,
            )
        };
        interrupted_is_a_wake(got)
    }

    #[cfg(target_os = "linux")]
    fn watch(child: &Child) -> Option<Inner> {
        use std::os::fd::FromRawFd;
        let pid = pid(child).ok()?;
        // SAFETY: `pidfd_open` returns a new descriptor or -1 (`ENOSYS` before Linux 5.3), which
        // is close-on-exec; the descriptor is owned from here, and closed once, when `OwnedFd` drops.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        let fd = libc::c_int::try_from(fd).ok().filter(|fd| *fd >= 0)?;
        Some(Inner::Ready(unsafe {
            std::os::fd::OwnedFd::from_raw_fd(fd)
        }))
    }

    #[cfg(target_os = "linux")]
    fn ready(pidfd: &std::os::fd::OwnedFd, timeout: Duration) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let mut wanted = libc::pollfd {
            fd: pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Rounded up, so a short timeout does not become a busy loop.
        let millis = libc::c_int::try_from(timeout.as_nanos().div_ceil(1_000_000))
            .unwrap_or(libc::c_int::MAX);
        // SAFETY: `wanted` is valid for reads and writes for the call, which uses one.
        let got = unsafe { libc::poll(&mut wanted, 1, millis) };
        interrupted_is_a_wake(got)
    }

    /// A wait cut short by a signal wakes the caller, which looks again; any other failure is one.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn interrupted_is_a_wake(got: libc::c_int) -> io::Result<()> {
        if got >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::Interrupted {
            Ok(())
        } else {
            Err(error)
        }
    }

    /// Other Unix systems have no wait on an exit: they sleep.
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn watch(_child: &Child) -> Option<Inner> {
        None
    }

    pub fn wait(
        child: &mut Child,
        group: &Group,
        start: Instant,
        limit: Option<Duration>,
        interrupted: &AtomicBool,
        pace: Pace,
        each_poll: &mut dyn FnMut(),
    ) -> io::Result<Waited> {
        let (mut timed_out, mut was_interrupted) = (false, false);
        let mut exit = ExitWait::new(child, pace.on_exit);
        loop {
            each_poll();
            exit.wait(pace.poll)?;
            // Read as the wait wakes, before the child is reaped and its memory read.
            let elapsed = start.elapsed();
            if let Some(ended) = try_reap(child, false)? {
                return Ok(Waited {
                    status: ended.status,
                    elapsed,
                    peak_memory: ended.peak_memory,
                    timed_out,
                    interrupted: was_interrupted,
                });
            }
            if !timed_out && !was_interrupted {
                if interrupted.load(Ordering::SeqCst) {
                    group.cancel();
                    was_interrupted = true;
                } else if limit.is_some_and(|limit| start.elapsed() >= limit) {
                    group.cancel();
                    timed_out = true;
                }
            }
        }
    }

    /// `ru_maxrss` is in bytes on macOS and in kibibytes elsewhere.
    fn peak_bytes(usage: &libc::rusage) -> u64 {
        let maxrss = u64::try_from(usage.ru_maxrss).unwrap_or(0);
        if cfg!(target_os = "macos") {
            maxrss
        } else {
            maxrss * 1024
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{group_of_stat, kib_line, resident_from_status};

        #[test]
        fn the_resident_size_is_read_from_a_status_file_in_bytes() {
            let status = "Name:\tsleep\nVmPeak:\t  8000 kB\nVmRSS:\t    1234 kB\nThreads:\t1\n";
            assert_eq!(resident_from_status(status), Some(1234 * 1024));
            assert_eq!(resident_from_status("Name:\tzombie\nState:\tZ\n"), None);
        }

        #[test]
        fn the_peak_resident_size_is_read_from_a_status_file_in_bytes() {
            let status = "Name:\tsh\nVmHWM:\t   41000 kB\nVmRSS:\t    1234 kB\n";
            assert_eq!(kib_line(status, "VmHWM:"), Some(41000 * 1024));
            assert_eq!(kib_line("Name:\tzombie\n", "VmHWM:"), None);
        }

        #[test]
        fn the_group_is_read_from_a_stat_line_whatever_the_name_holds() {
            assert_eq!(group_of_stat("42 (sh) S 1 4242 4242 0 -1"), Some(4242));
            assert_eq!(group_of_stat("42 (a) b (c) S 7 99 99 0"), Some(99));
            assert_eq!(group_of_stat("42 (sh"), None);
            assert_eq!(group_of_stat("42 (sh) S 1"), None);
        }
    }
}

#[cfg(windows)]
mod platform {
    /// Windows keeps no tree footprint (ADR k6dh).
    pub fn tree_footprint(_root: u32) -> Option<u64> {
        None
    }

    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use sequester::Reading;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    use super::{Ended, GroupPeaks, Pace, Waited};

    /// The largest number of processes of a job that are read at a stop.
    const MAX_MEMBERS: usize = 4096;

    /// The lifetime peaks of the processes of the job now, or `None` when it cannot be listed:
    /// the sum of their peak working sets.
    pub fn group_peaks(group: &Group) -> Option<GroupPeaks> {
        // The list is a header of two counts followed by the ids, each the size of a `usize`.
        let mut buffer = vec![0usize; 2 + MAX_MEMBERS];
        let bytes = u32::try_from(buffer.len() * std::mem::size_of::<usize>()).ok()?;
        // SAFETY: the job handle is open; `buffer` is valid for writes of `bytes` bytes, and is
        // aligned for the list's header and ids.
        let listed = unsafe {
            QueryInformationJobObject(
                group.0,
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast::<c_void>(),
                bytes,
                std::ptr::null_mut(),
            )
        };
        if listed == 0 {
            return None;
        }
        // SAFETY: the call wrote a JOBOBJECT_BASIC_PROCESS_ID_LIST at the start of `buffer`.
        let list = unsafe { &*(buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()) };
        let count = (list.NumberOfProcessIdsInList as usize).min(MAX_MEMBERS);
        let mut peaks = GroupPeaks::empty(false);
        for &pid in &buffer[2..2 + count] {
            peaks.add(peak_working_set(pid), false);
        }
        Some(peaks)
    }

    /// The peak working set of a process by its id, or `None` when it cannot be opened or read.
    fn peak_working_set(pid: usize) -> Option<u64> {
        let pid = u32::try_from(pid).ok()?;
        // SAFETY: no handle is inherited; the returned handle is checked, and closed below.
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        let size = u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS>()).unwrap_or(0);
        counters.cb = size;
        // SAFETY: the handle is open; the counters struct is written by the call, and its size is
        // passed. The handle is closed once, after the call.
        let ok = unsafe { GetProcessMemoryInfo(handle, &mut counters, size) };
        unsafe {
            CloseHandle(handle);
        }
        (ok != 0).then_some(counters.PeakWorkingSetSize as u64)
    }

    /// Reaps the child if it has ended, with its peak working set, without waiting. Windows keeps
    /// no lifetime peak footprint, so none is read.
    pub fn try_reap(child: &mut Child, _footprint: bool) -> io::Result<Option<Ended>> {
        match child.try_wait()? {
            Some(status) => Ok(Some(Ended {
                status,
                peak_memory: peak_after_end(child),
                peak_footprint: None,
            })),
            None => Ok(None),
        }
    }

    /// Waits until the child has ended, with its peak working set.
    pub fn reap(child: &mut Child, _footprint: bool) -> io::Result<Ended> {
        let status = child.wait()?;
        Ok(Ended {
            status,
            peak_memory: peak_after_end(child),
            peak_footprint: None,
        })
    }

    /// The memory of a running child now: its working set.
    pub fn memory_now(child: &Child) -> io::Result<Option<Reading>> {
        Ok(Some(Reading {
            resident: counters(child)?.WorkingSetSize as u64,
            footprint: None,
        }))
    }

    /// A job object that holds a started program and everything it starts. Closing it ends them.
    pub struct Group(HANDLE);

    pub fn spawn(command: &mut Command) -> io::Result<(Child, Group)> {
        let group = Group::new()?;
        let mut child = command.spawn()?;
        // SAFETY: both handles are open and ours; the child's stays open while `child` lives.
        let assigned = unsafe { AssignProcessToJobObject(group.0, child.as_raw_handle()) };
        if assigned == 0 {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            return Err(error);
        }
        Ok((child, group))
    }

    impl Group {
        fn new() -> io::Result<Group> {
            // SAFETY: no attributes and no name; the returned handle is checked before use.
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let group = Group(job);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                .unwrap_or(0);
            // SAFETY: `info` is a valid struct of the class and size given, for the call.
            let set = unsafe {
                SetInformationJobObject(
                    group.0,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                    size,
                )
            };
            if set == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(group)
        }

        /// Windows has no gentle request for a process to end; the job is ended at once.
        pub fn terminate(&self) {
            self.kill();
        }

        pub fn kill(&self) {
            // SAFETY: the job handle is open. Ending a job with no process left is harmless.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            // SAFETY: the handle is open and closed once; the job kills what remains on close.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    /// A wait for a child's exit (ADR b3wp): it wakes as soon as the child ends, or after its
    /// timeout. A test can turn it off, and the wait then only sleeps for the timeout.
    pub struct ExitWait {
        on_exit: bool,
        handle: HANDLE,
    }

    impl ExitWait {
        /// Sets up the wait for `child`.
        pub fn new(child: &Child, on_exit: bool) -> ExitWait {
            ExitWait {
                on_exit,
                handle: child.as_raw_handle(),
            }
        }

        /// Waits for the child to end, for at most `timeout`. Whether it ended is for the caller
        /// to see.
        pub fn wait(&mut self, timeout: Duration) -> io::Result<()> {
            if !self.on_exit {
                thread::sleep(timeout);
                return Ok(());
            }
            // Rounded up, so a short timeout does not become a busy loop.
            let millis = u32::try_from(timeout.as_nanos().div_ceil(1_000_000)).unwrap_or(u32::MAX);
            // SAFETY: the handle belongs to our child, and stays open while `child` lives, which
            // outlives this wait.
            let waited = unsafe { WaitForSingleObject(self.handle, millis) };
            if waited == WAIT_FAILED {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }

    pub fn wait(
        child: &mut Child,
        group: &Group,
        start: Instant,
        limit: Option<Duration>,
        interrupted: &AtomicBool,
        pace: Pace,
        each_poll: &mut dyn FnMut(),
    ) -> io::Result<Waited> {
        let (mut timed_out, mut was_interrupted) = (false, false);
        let mut exit = ExitWait::new(child, pace.on_exit);
        loop {
            each_poll();
            exit.wait(pace.poll)?;
            // Read as the wait wakes, before the child is reaped and its memory read.
            let elapsed = start.elapsed();
            if let Some(ended) = try_reap(child, false)? {
                return Ok(Waited {
                    status: ended.status,
                    elapsed,
                    peak_memory: ended.peak_memory,
                    timed_out,
                    interrupted: was_interrupted,
                });
            }
            if !timed_out && !was_interrupted {
                if interrupted.load(Ordering::SeqCst) {
                    group.kill();
                    was_interrupted = true;
                } else if limit.is_some_and(|limit| start.elapsed() >= limit) {
                    group.kill();
                    timed_out = true;
                }
            }
        }
    }

    /// The peak working set of a child that has ended, or `None` when the system no longer gives
    /// it. Windows keeps the counters while the handle is open; Wine loses them once it has reaped
    /// the process, and then refuses them or gives zero, which is no figure (ADR k6dh).
    fn peak_after_end(child: &Child) -> Option<u64> {
        counters(child)
            .ok()
            .map(|counters| counters.PeakWorkingSetSize as u64)
            .filter(|&peak| peak > 0)
    }

    /// The memory counters of the process.
    fn counters(child: &Child) -> io::Result<PROCESS_MEMORY_COUNTERS> {
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        let size = u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS>()).unwrap_or(0);
        counters.cb = size;
        // SAFETY: the handle belongs to our child and stays open while `child` lives; the counters
        // struct is written by the call, and its size is passed.
        let ok = unsafe { GetProcessMemoryInfo(child.as_raw_handle(), &mut counters, size) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(counters)
    }
}

#[cfg(test)]
mod tests {
    use super::GroupPeaks;

    #[test]
    fn a_group_sums_the_peaks_it_read_and_counts_the_ones_it_could_not() {
        let mut peaks = GroupPeaks::empty(false);
        peaks.add(Some(10), false);
        peaks.add(None, false);
        peaks.add(Some(5), false);
        assert_eq!(
            peaks,
            GroupPeaks {
                memory: Some(15),
                footprint: None,
                unread: 1
            }
        );
    }

    #[test]
    fn an_empty_group_has_zero_for_the_figure_the_system_keeps_and_none_for_the_other() {
        let footprint = GroupPeaks::empty(true);
        assert_eq!((footprint.memory, footprint.footprint), (None, Some(0)));
        let memory = GroupPeaks::empty(false);
        assert_eq!((memory.memory, memory.footprint), (Some(0), None));
    }
}
