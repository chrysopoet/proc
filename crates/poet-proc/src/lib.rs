//! The core of poet-proc: the supervisor's types and ports (ADR process-supervision). A [`Start`] says what to run;
//! the [`Program`] port runs it, as a command that runs to its end ([`Program::execute`]) or as a
//! service that keeps running ([`Program::start`]); [`wait_ready`] waits until a service answers a
//! [`Probe`] the caller gives; [`serve`] and [`serve_while`] wait for a service, watch it and stop
//! it, alone or for as long as a command runs. The adapter that starts real processes is
//! `poet-proc-process`; tests use the fake of `poet-proc-testkit`.
//!
//! This crate depends on nothing, and knows no system.

// Every public item is documented: a product that depends on poet-proc reads this API in rustdoc.
#![warn(missing_docs)]

mod error;
pub mod queue;
mod ready;
mod serve;
mod start;
pub mod timeline;

pub use error::{Error, NotStarted};
pub use ready::{wait_ready, Probe, Readiness};
pub use serve::{
    serve, serve_traced, serve_while, serve_while_traced, End, NotReady, Phase, Served,
    ServedWhile, Unready, Watch,
};
pub use start::{Start, Stderr, Stdout, DEFAULT_GRACE, TAIL_BYTES};

use std::time::Duration;

/// What a command that ran to its end produced (or was stopped at its time limit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Execution {
    /// What the command wrote on standard output, when the start keeps it ([`Stdout::Keep`]).
    /// Empty when it was stopped at its time limit, and when the output went to the caller's.
    pub stdout: Vec<u8>,
    /// The last [`TAIL_BYTES`] at most of what the command wrote on standard error, when the start
    /// keeps it ([`Stderr::Tail`]). Empty otherwise.
    pub stderr_tail: Vec<u8>,
    /// The exit code, or `None` when a signal or the time limit ended it.
    pub code: Option<i32>,
    /// The time from starting the command until it ended.
    pub elapsed: Duration,
    /// Whether the time limit was reached and the command was stopped.
    pub timed_out: bool,
    /// The largest resident memory of the command's own process, in bytes, or `None` when the
    /// system no longer gives it once the command has ended (ADR execution-and-measurement).
    pub peak_memory: Option<u64>,
    /// macOS only: the largest, over the samples taken while the command ran every 5 ms, of the
    /// physical footprint of the command's process and of every process below it by parent id.
    /// A lower bound of the tree's peak, as ADR execution-and-measurement states; `None` on other
    /// systems.
    pub tree_peak_footprint: Option<u64>,
}

/// Whether a started service is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// The service is running.
    Running,
    /// It has ended, with this exit code (`None` when a signal ended it).
    Exited(Option<i32>),
}

/// The memory of a running service's own process, now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    /// Its resident memory now, in bytes.
    pub resident: u64,
    /// On macOS, its physical footprint now, in bytes, which counts the GPU memory it holds. `None`
    /// on every other system: a figure a system cannot give is absent, never zero.
    pub footprint: Option<u64>,
}

/// Service memory in bytes. Different sources measure different quantities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeMemory {
    /// Linux cgroup v2 peak charge, including file cache and kernel memory.
    Cgroup(u64),
    /// Sum of peak resident sizes of readable group members at stop.
    ResidentSum(u64),
    /// Sum of peak physical footprints of readable group members at stop.
    FootprintSum(u64),
}

/// What a stopped service used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped {
    /// The largest resident memory of the service's own process, from its start until it ended, in
    /// bytes. On macOS the kernel's figure also covers the processes it waited for
    /// (ADR execution-and-measurement).
    /// `None` when the system no longer gives it once the service has ended.
    pub peak_memory: Option<u64>,
    /// On macOS, the kernel's lifetime peak of the physical footprint of the service's own process,
    /// in bytes, as `/usr/bin/time -l` reports it. It counts the GPU memory the process held, which
    /// resident memory does not. `None` on every other system.
    pub peak_footprint: Option<u64>,
    /// On Linux and Windows, the sum of the lifetime peak resident memory (the working set on
    /// Windows) of every process of the service's group that ran when the stop began, in bytes.
    /// Each peak is exact; their sum is an upper bound of the group's peak. A process that ended
    /// before the stop, or left the group (with `setsid`), is not counted. `None` on macOS, which
    /// keeps no such peak for a running process, and when the group could not be listed.
    pub group_peak_memory: Option<u64>,
    /// On macOS, the sum of the lifetime peak physical footprints of every process of the service's
    /// group that ran when the stop began, in bytes, counted as for `group_peak_memory`. It counts
    /// a program a helper or a launcher started. `None` on every other system, and when the group
    /// could not be listed.
    pub group_peak_footprint: Option<u64>,
    /// How many processes of the group were listed but could not be read, because they ended or
    /// refused between the listing and the reading. They are left out of the sums above.
    pub group_unread: u32,
}

/// A service that was started. Dropping it stops the service and everything it started, so no code
/// path can forget to stop it.
pub trait Service {
    /// Whether the service is still running, and with what code it ended if it is not.
    fn state(&mut self) -> Result<ServiceState, Error>;

    /// The memory of the service's own process now, or `None` when it has ended.
    fn memory(&mut self) -> Result<Option<Reading>, Error>;

    /// The last [`TAIL_BYTES`] at most of what the service wrote on standard error, when its start
    /// keeps it ([`Stderr::Tail`]). Empty otherwise. It can be read at any time, after a stop too.
    fn tail(&mut self) -> Result<Vec<u8>, Error>;

    /// Stops the service and everything it started, waits until its process has ended, and returns
    /// what it used. A service that has already ended is not an error, and a second stop gives the
    /// same answer. An error means its memory could not be read; the service is stopped all the same.
    fn stop(&mut self) -> Result<Stopped, Error>;

    /// The dedicated Linux cgroup's peak charge after stop, if available.
    fn cgroup_peak(&self) -> Option<u64> {
        None
    }

    /// Stop and return the preferred tree reading alongside the original sums.
    fn stop_with_memory(&mut self) -> Result<(Stopped, Option<TreeMemory>), Error> {
        let stopped = self.stop()?;
        let tree = self
            .cgroup_peak()
            .map(TreeMemory::Cgroup)
            .or_else(|| stopped.group_peak_memory.map(TreeMemory::ResidentSum))
            .or_else(|| stopped.group_peak_footprint.map(TreeMemory::FootprintSum));
        Ok((stopped, tree))
    }

    /// The process id of the service's own process while it has not been reaped, for a caller that
    /// records it so that it can find the process again, such as one left running when the caller
    /// died (ADR execution-and-measurement). `None` once it has ended and been reaped, and from a
    /// service that has no
    /// process of the system.
    fn pid(&mut self) -> Option<u32> {
        None
    }
}

/// The port for starting programs. Every program is started in its own process group (a job object
/// on Windows), and everything it starts ends with it.
pub trait Program {
    /// Runs a command to its end, waiting for at most `limit` (no limit when `None`). At the limit,
    /// the command and everything it started are stopped, and the execution says so. Whatever the
    /// command leaves running when it ends is stopped too.
    fn execute(&self, start: &Start, limit: Option<Duration>) -> Result<Execution, Error>;

    /// Runs a command as [`Program::execute`] does, and hands what it writes on standard output to
    /// `stdout` while it runs, in the order written, in pieces of any size
    /// (ADR execution-and-measurement). Every byte
    /// written before the command ended, was stopped at its limit or was interrupted is handed
    /// before this returns. The execution's `stdout` is empty: its bytes went to `stdout`. Nothing
    /// is handed when the start sends the output to the caller's ([`Stdout::Inherit`]).
    ///
    /// The default runs [`Program::execute`] and hands its whole output once, at the end, so it hands
    /// nothing of a command that is stopped. An adapter that can stop a command overrides it.
    fn execute_streaming(
        &self,
        start: &Start,
        limit: Option<Duration>,
        stdout: &mut dyn FnMut(&[u8]),
    ) -> Result<Execution, Error> {
        let mut execution = self.execute(start, limit)?;
        if !execution.stdout.is_empty() {
            stdout(&execution.stdout);
        }
        execution.stdout = Vec::new();
        Ok(execution)
    }

    /// Starts a program that keeps running, and returns without waiting for it.
    fn start(&self, start: &Start) -> Result<Box<dyn Service>, Error>;
}
