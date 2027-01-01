//! Serving: a service started, waited for until it is ready, watched, and stopped
//! (ADR process-supervision).
//! [`serve`] watches a service until it ends, its limit passes or the caller interrupts it;
//! [`serve_while`] keeps a service for as long as a command runs against it. Both are built on the
//! [`Program`] port and [`wait_ready`], so they know no system and no way of being ready.

use std::thread;
use std::time::{Duration, Instant};

use crate::Stopped;
use crate::{
    wait_ready, Error, Execution, Probe, Program, Readiness, Service, ServiceState, Start,
};

/// How a service is waited for and watched.
pub struct Watch<'a> {
    /// Whether the service is ready, as the caller tests it.
    pub probe: &'a mut dyn Probe,
    /// The most time from the start until everything ends: the wait, the watch, and with
    /// [`serve_while`] the command too. `None` for no limit.
    pub limit: Option<Duration>,
    /// The time between two checks of the service.
    pub every: Duration,
    /// Whether the caller wants it to end, as on Ctrl-C.
    pub interrupted: &'a dyn Fn() -> bool,
    /// Called once, when the service is ready, with the time from its start, before the watch or
    /// the command begins.
    pub on_ready: &'a mut dyn FnMut(Duration),
}

/// Why a watched service stopped being watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// It ended by itself, with this exit code (`None` when a signal ended it).
    Exited(Option<i32>),
    /// The limit passed, and it was stopped.
    TimedOut,
    /// The caller interrupted it, and it was stopped.
    Interrupted,
}

/// Why a service was never ready. It was stopped either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotReady {
    /// It ended before it was ready, with this exit code (`None` when a signal ended it).
    Exited(Option<i32>),
    /// The limit passed, and it was still not ready.
    TimedOut,
}

/// A service that was never ready, and what it left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unready {
    /// Why it was not ready.
    pub reason: NotReady,
    /// The time from its start until it was stopped.
    pub elapsed: Duration,
    /// The last [`crate::TAIL_BYTES`] at most of its standard error, when its start keeps it
    /// ([`crate::Stderr::Tail`]). Empty otherwise.
    pub stderr_tail: Vec<u8>,
    /// What it used.
    pub stopped: Stopped,
    /// Preferred tree reading, labelled with its source.
    pub tree_memory: Option<crate::TreeMemory>,
}

/// What [`serve`] saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Served {
    /// The service was ready, then was watched until it ended.
    Ran {
        /// When it was ready, from its start.
        ready_after: Duration,
        /// Why the watch ended.
        end: End,
        /// The time from its start until it was stopped.
        elapsed: Duration,
        /// What it used.
        stopped: Stopped,
        /// Preferred tree reading, labelled with its source.
        tree_memory: Option<crate::TreeMemory>,
    },
    /// It was never ready.
    NotReady(Unready),
}

/// What [`serve_while`] saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServedWhile {
    /// The service was ready, the command ran, and the service was stopped after it.
    Ran {
        /// When the service was ready, from its start.
        ready_after: Duration,
        /// How the command ended. Its time limit was what was left of the whole limit.
        command: Execution,
        /// Actual budget passed to the command after startup.
        command_limit: Option<Duration>,
        /// What the service used, including when it ended during the command.
        stopped: Stopped,
        /// Preferred tree reading, labelled with its source.
        tree_memory: Option<crate::TreeMemory>,
    },
    /// The service was never ready, and the command was not run.
    NotReady(Unready),
}

/// The last operation attempted during supervision, for reporting a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Validate arguments.
    Input,
    /// Launch the service.
    Start,
    /// Probe the service.
    Readiness,
    /// Watch an already ready server.
    Service,
    /// Execute a command.
    Command,
    /// Stop the service and collect diagnostics.
    Teardown,
    /// Deliver captured output.
    Delivery,
}

/// Starts `start` as a service, waits until `watch.probe` says it is ready, then watches it until
/// it ends, `watch.limit` passes or `watch.interrupted` says so, and stops it. An interruption
/// before it is ready is [`Error::Interrupted`]; one after is an [`End`], so what it used is kept.
pub fn serve(program: &dyn Program, start: &Start, watch: Watch<'_>) -> Result<Served, Error> {
    serve_traced(program, start, watch, &mut Phase::Start)
}

/// As [`serve`], updating the phase even when supervision fails.
pub fn serve_traced(
    program: &dyn Program,
    start: &Start,
    mut watch: Watch<'_>,
    phase: &mut Phase,
) -> Result<Served, Error> {
    *phase = Phase::Start;
    let since = Instant::now();
    let mut service = program.start(start)?;
    let ready_after = match ready(service.as_mut(), since, &mut watch, phase)? {
        Ok(after) => after,
        Err(unready) => return Ok(Served::NotReady(unready)),
    };
    *phase = Phase::Service;
    let end = loop {
        if (watch.interrupted)() {
            break End::Interrupted;
        }
        if let ServiceState::Exited(code) = service.state()? {
            break End::Exited(code);
        }
        if past(since, watch.limit) {
            break End::TimedOut;
        }
        thread::sleep(watch.every);
    };
    *phase = Phase::Teardown;
    let (stopped, tree_memory) = service.stop_with_memory()?;
    Ok(Served::Ran {
        tree_memory,
        ready_after,
        end,
        elapsed: since.elapsed(),
        stopped,
    })
}

/// Starts `server` as a service, waits until `watch.probe` says it is ready, runs `command` to its
/// end with what is left of `watch.limit`, then stops the service. An interruption is
/// [`Error::Interrupted`], and the service is stopped all the same.
pub fn serve_while(
    program: &dyn Program,
    server: &Start,
    command: &Start,
    watch: Watch<'_>,
) -> Result<ServedWhile, Error> {
    serve_while_traced(program, server, command, watch, &mut Phase::Start)
}

/// As [`serve_while`], preserving the phase that failed.
pub fn serve_while_traced(
    program: &dyn Program,
    server: &Start,
    command: &Start,
    mut watch: Watch<'_>,
    phase: &mut Phase,
) -> Result<ServedWhile, Error> {
    *phase = Phase::Start;
    let since = Instant::now();
    // Dropping the service on an error stops it, so no path below leaves it running.
    let mut service = program.start(server)?;
    let ready_after = match ready(service.as_mut(), since, &mut watch, phase)? {
        Ok(after) => after,
        Err(unready) => return Ok(ServedWhile::NotReady(unready)),
    };
    let left = watch
        .limit
        .map(|limit| limit.saturating_sub(since.elapsed()));
    if (watch.interrupted)() {
        return Err(Error::Interrupted);
    }
    *phase = Phase::Command;
    if left == Some(Duration::ZERO) {
        *phase = Phase::Teardown;
        service.stop()?;
        *phase = Phase::Command;
        return Err(Error::Machine(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "deadline expired before command start",
        )));
    }
    let command = program.execute(command, left)?;
    *phase = Phase::Teardown;
    let (stopped, tree_memory) = service.stop_with_memory()?;
    Ok(ServedWhile::Ran {
        tree_memory,
        ready_after,
        command,
        command_limit: left,
        stopped,
    })
}

/// Waits until the service is ready. When it is not, it is stopped, and what it left is returned.
fn ready(
    service: &mut dyn Service,
    since: Instant,
    watch: &mut Watch<'_>,
    phase: &mut Phase,
) -> Result<Result<Duration, Unready>, Error> {
    *phase = Phase::Readiness;
    let limit = watch.limit.unwrap_or(Duration::MAX);
    let reason = match wait_ready(
        service,
        watch.probe,
        since,
        limit,
        watch.every,
        watch.interrupted,
    )? {
        Readiness::Ready { after } => {
            (watch.on_ready)(after);
            return Ok(Ok(after));
        }
        Readiness::Exited { code } => NotReady::Exited(code),
        Readiness::NotReady => NotReady::TimedOut,
    };
    let elapsed = since.elapsed();
    *phase = Phase::Teardown;
    let (stopped, tree_memory) = service.stop_with_memory()?;
    let stderr_tail = service.tail()?;
    *phase = Phase::Readiness;
    Ok(Err(Unready {
        tree_memory,
        reason,
        elapsed,
        stderr_tail,
        stopped,
    }))
}

/// Whether `limit` has passed since `since`.
fn past(since: Instant, limit: Option<Duration>) -> bool {
    limit.is_some_and(|limit| since.elapsed() >= limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Reading;
    use std::cell::Cell;
    use std::rc::Rc;

    const NOTHING: Stopped = Stopped {
        peak_memory: Some(7),
        peak_footprint: None,
        group_peak_memory: None,
        group_peak_footprint: None,
        group_unread: 0,
    };

    /// A service that runs for `runs` checks of its state, then exits with `code`. It counts
    /// its stops in `stops`, and its drops in `drops`.
    struct Counting {
        stop_fails: bool,
        runs: usize,
        code: Option<i32>,
        stops: Rc<Cell<u32>>,
        drops: Rc<Cell<u32>>,
    }

    impl Drop for Counting {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    impl Service for Counting {
        fn state(&mut self) -> Result<ServiceState, Error> {
            if self.runs == 0 {
                return Ok(ServiceState::Exited(self.code));
            }
            self.runs -= 1;
            Ok(ServiceState::Running)
        }
        fn memory(&mut self) -> Result<Option<Reading>, Error> {
            Ok(None)
        }
        fn tail(&mut self) -> Result<Vec<u8>, Error> {
            Ok(b"last words".to_vec())
        }
        fn stop(&mut self) -> Result<Stopped, Error> {
            self.stops.set(self.stops.get() + 1);
            if self.stop_fails {
                return Err(Error::Machine(std::io::Error::other("stop failed")));
            }
            Ok(NOTHING)
        }
    }

    /// A program whose services are [`Counting`], and whose commands exit 0 at once, or are
    /// interrupted when `interrupt` is set.
    struct Stub {
        stop_fails: bool,
        runs: usize,
        code: Option<i32>,
        stops: Rc<Cell<u32>>,
        drops: Rc<Cell<u32>>,
        interrupt: bool,
        limits: Rc<Cell<Option<Duration>>>,
    }

    impl Stub {
        fn new(runs: usize) -> Stub {
            Stub {
                stop_fails: false,
                runs,
                code: Some(4),
                stops: Rc::new(Cell::new(0)),
                drops: Rc::new(Cell::new(0)),
                interrupt: false,
                limits: Rc::new(Cell::new(None)),
            }
        }
    }

    impl Program for Stub {
        fn execute(&self, _: &Start, limit: Option<Duration>) -> Result<Execution, Error> {
            self.limits.set(limit);
            if self.interrupt {
                return Err(Error::Interrupted);
            }
            Ok(Execution {
                stdout: b"done".to_vec(),
                stderr_tail: Vec::new(),
                code: Some(0),
                elapsed: Duration::ZERO,
                timed_out: false,
                peak_memory: Some(1),
                tree_peak_footprint: None,
            })
        }
        fn start(&self, _: &Start) -> Result<Box<dyn Service>, Error> {
            Ok(Box::new(Counting {
                stop_fails: self.stop_fails,
                runs: self.runs,
                code: self.code,
                stops: self.stops.clone(),
                drops: self.drops.clone(),
            }))
        }
    }

    fn watch<'a>(
        probe: &'a mut dyn Probe,
        limit: Option<Duration>,
        interrupted: &'a dyn Fn() -> bool,
        on_ready: &'a mut dyn FnMut(Duration),
    ) -> Watch<'a> {
        Watch {
            probe,
            limit,
            every: Duration::ZERO,
            interrupted,
            on_ready,
        }
    }

    #[test]
    fn a_ready_service_is_watched_until_it_exits_and_then_stopped() {
        let program = Stub::new(5);
        let served = serve(
            &program,
            &Start::new("x"),
            watch(&mut |_: Duration| true, None, &|| false, &mut |_| {}),
        )
        .unwrap();
        match served {
            Served::Ran { end, stopped, .. } => {
                assert_eq!(end, End::Exited(Some(4)));
                assert_eq!(stopped, NOTHING);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(program.stops.get(), 1);
    }

    #[test]
    fn a_service_past_its_limit_is_stopped_as_timed_out() {
        let program = Stub::new(usize::MAX);
        let served = serve(
            &program,
            &Start::new("x"),
            watch(
                &mut |_: Duration| true,
                Some(Duration::from_millis(20)),
                &|| false,
                &mut |_| {},
            ),
        )
        .unwrap();
        assert!(
            matches!(
                served,
                Served::Ran {
                    end: End::TimedOut,
                    ..
                }
            ),
            "{served:?}"
        );
        assert_eq!(program.stops.get(), 1);
    }

    #[test]
    fn teardown_failure_is_identified_after_a_successful_command() {
        let mut program = Stub::new(usize::MAX);
        program.stop_fails = true;
        let mut phase = Phase::Input;
        let outcome = serve_while_traced(
            &program,
            &Start::new("server"),
            &Start::new("client"),
            watch(&mut |_: Duration| true, None, &|| false, &mut |_| {}),
            &mut phase,
        );
        assert!(matches!(outcome, Err(Error::Machine(_))));
        assert_eq!(phase, Phase::Teardown);
    }

    #[test]
    fn an_interruption_after_it_is_ready_keeps_what_it_used() {
        let program = Stub::new(usize::MAX);
        let asked = Cell::new(0);
        // Tie interruption to the readiness notification, independent of poll count.
        let interrupted = || asked.get() > 0;
        let served = serve(
            &program,
            &Start::new("x"),
            watch(&mut |_: Duration| true, None, &interrupted, &mut |_| {
                asked.set(1)
            }),
        )
        .unwrap();
        assert!(
            matches!(
                served,
                Served::Ran {
                    end: End::Interrupted,
                    ..
                }
            ),
            "{served:?}"
        );
    }

    #[test]
    fn the_caller_is_told_once_when_it_is_ready() {
        let program = Stub::new(3);
        let mut told = Vec::new();
        let mut probe = |_: Duration| true;
        serve(
            &program,
            &Start::new("x"),
            Watch {
                probe: &mut probe,
                limit: None,
                every: Duration::ZERO,
                interrupted: &|| false,
                on_ready: &mut |after| told.push(after),
            },
        )
        .unwrap();
        assert_eq!(told.len(), 1);
    }

    #[test]
    fn a_service_that_exits_first_is_not_ready_and_leaves_its_tail() {
        let program = Stub::new(2);
        let served = serve(
            &program,
            &Start::new("x"),
            watch(&mut |_: Duration| false, None, &|| false, &mut |_| {}),
        )
        .unwrap();
        match served {
            Served::NotReady(unready) => {
                assert_eq!(unready.reason, NotReady::Exited(Some(4)));
                assert_eq!(unready.stderr_tail, b"last words");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(program.stops.get(), 1);
    }

    #[test]
    fn a_service_never_ready_within_its_limit_is_stopped() {
        let program = Stub::new(usize::MAX);
        let served = serve_while(
            &program,
            &Start::new("server"),
            &Start::new("command"),
            watch(
                &mut |_: Duration| false,
                Some(Duration::from_millis(20)),
                &|| false,
                &mut |_| {},
            ),
        )
        .unwrap();
        assert!(
            matches!(
                served,
                ServedWhile::NotReady(Unready {
                    reason: NotReady::TimedOut,
                    ..
                })
            ),
            "{served:?}"
        );
        assert_eq!(program.stops.get(), 1);
        assert_eq!(program.limits.get(), None, "the command never ran");
    }

    #[test]
    fn the_command_runs_with_what_is_left_of_the_limit_and_the_service_is_stopped_after() {
        let program = Stub::new(usize::MAX);
        let served = serve_while(
            &program,
            &Start::new("server"),
            &Start::new("command"),
            watch(
                &mut |_: Duration| true,
                Some(Duration::from_secs(60)),
                &|| false,
                &mut |_| {},
            ),
        )
        .unwrap();
        match served {
            ServedWhile::Ran { command, .. } => assert_eq!(command.stdout, b"done"),
            other => panic!("{other:?}"),
        }
        let left = program.limits.get().expect("a limit for the command");
        assert!(left <= Duration::from_secs(60) && left > Duration::from_secs(50));
        assert_eq!(program.stops.get(), 1);
    }

    #[test]
    fn an_interrupted_command_stops_the_service_too() {
        let mut program = Stub::new(usize::MAX);
        program.interrupt = true;
        let error = serve_while(
            &program,
            &Start::new("server"),
            &Start::new("command"),
            watch(&mut |_: Duration| true, None, &|| false, &mut |_| {}),
        )
        .unwrap_err();
        assert!(matches!(error, Error::Interrupted), "{error:?}");
        // The service was dropped, not kept: every adapter stops a service when it is dropped.
        assert_eq!(program.drops.get(), 1);
    }
}
