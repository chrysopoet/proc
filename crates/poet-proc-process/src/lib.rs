//! The process adapter of poet-proc (ADR execution-and-measurement): [`System`] implements the
//! [`Program`] port on this machine. Every program is started in its own process group (a job
//! object on Windows), so an interruption or a time limit stops the group. On macOS and Linux a
//! cancellation also targets visible descendants that changed groups before the root exited. Output
//! goes to files, never to pipes, so a process left holding one cannot hold the caller.
//!
//! Its `unsafe` code is in the `platform` module, with a comment on why each block is sound.

// Every public item is documented: a product that depends on poet-proc reads this API in rustdoc.
#![warn(missing_docs)]

mod platform;

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use poet_proc::{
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
    /// How a command's wait is paced (ADR execution-and-measurement).
    pace: Pace,
    #[cfg(target_os = "linux")]
    kill_on_parent_exit: bool,
}

/// How a command's wait is paced: the period of its other work, and whether it sleeps on the
/// child's exit (ADR execution-and-measurement).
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
    /// command's end, so the period does not delay it (ADR execution-and-measurement).
    #[doc(hidden)]
    pub fn with_poll(mut self, poll: Duration) -> Self {
        self.pace.poll = poll;
        self
    }

    /// For tests: a command's wait polls, as on a system that cannot wait on an exit
    /// (ADR execution-and-measurement).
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
    /// A streamed command's standard output (ADR execution-and-measurement): the named file it
    /// writes, removed when dropped, and the handle poet-proc reads it through, which has a
    /// position of its own.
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
/// not there (ADR execution-and-measurement).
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

/// Where a streamed command's standard output is handed (ADR execution-and-measurement).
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

    /// Runs a command to its end. With `stdout`, its output is handed as it is written
    /// (ADR execution-and-measurement): at each poll of the wait, and once more after the command
    /// has ended.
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
        // The largest footprint of the command's process tree at a sample
        // (ADR execution-and-measurement).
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
        // Read before the stop signal, while the group's processes still run
        // (ADR execution-and-measurement).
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
/// stopped, if it was. The time is read as the wait wakes, before the child is reaped
/// (ADR execution-and-measurement).
struct Waited {
    status: ExitStatus,
    elapsed: Duration,
    peak_memory: Option<u64>,
    timed_out: bool,
    interrupted: bool,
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
