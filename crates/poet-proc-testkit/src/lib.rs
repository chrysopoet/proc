//! Test support for poet-proc: [`Fake`], a [`Program`] that runs nothing and fails on demand, and
//! [`contract`], the cases every [`Program`] passes, so the fake and the real adapter behave alike.

// Every public item is documented: a product that depends on poet-proc reads this API in rustdoc.
#![warn(missing_docs)]

pub mod contract;

use std::ffi::OsStr;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use poet_proc::{
    Error, Execution, Program, Reading, Service, ServiceState, Start, Stderr, Stdout, Stopped,
};

/// The memory every fake process reports, in bytes (1 MiB).
pub const FAKE_MEMORY: u64 = 1 << 20;

/// A [`Program`] that runs nothing. The program name of a [`Start`] says what it does:
///
/// | Program | Arguments | As a command | As a service |
/// |---|---|---|---|
/// | `exit` | code, then optionally standard output and standard error | exits with the code | has exited with the code |
/// | `crash` | | is killed by a signal (code `None`) | has been killed by a signal |
/// | `sleep` | | runs until its limit, or until interrupted | runs until stopped |
/// | `talk` | standard output | writes it, then as `sleep` (streamed: handed before the limit) | as `sleep` |
/// | `say` | standard error | exits 0 | runs until stopped, with the text in its tail |
/// | `stubborn` | | as `sleep` | runs; its stop fails |
/// | `hold` | megabytes, a file | as `sleep` | creates the file, runs until stopped, and reports the megabytes as its group's memory |
/// | `forgets` | | exits 0 with no peak memory, as when the system no longer gives it | runs until stopped; its stop reports no peak memory |
/// | `denied` | | is not allowed to start | is not allowed to start |
/// | anything else | | is not found | is not found |
#[derive(Default)]
pub struct Fake {
    interrupted: Arc<AtomicBool>,
}

impl Fake {
    /// A fake that stops what it waits for when `interrupted` is set, as the real adapter does.
    pub fn new(interrupted: Arc<AtomicBool>) -> Fake {
        Fake { interrupted }
    }
}

fn arg(start: &Start, index: usize) -> &str {
    start
        .arguments()
        .get(index)
        .and_then(|arg| arg.to_str())
        .unwrap_or("")
}

fn refused(start: &Start) -> Option<Error> {
    let kind = match start.program().to_str() {
        Some("exit" | "crash" | "sleep" | "say" | "stubborn" | "hold" | "talk" | "forgets") => {
            return None
        }
        Some("denied") => io::ErrorKind::PermissionDenied,
        _ => io::ErrorKind::NotFound,
    };
    Some(Error::not_started(io::Error::from(kind)))
}

fn kept(text: &str, keep: bool) -> Vec<u8> {
    if keep {
        text.as_bytes().to_vec()
    } else {
        Vec::new()
    }
}

impl Program for Fake {
    fn execute(&self, start: &Start, limit: Option<Duration>) -> Result<Execution, Error> {
        if let Some(error) = refused(start) {
            return Err(error);
        }
        let (keep_out, keep_err) = (
            start.stdout_to() == Stdout::Keep,
            matches!(start.stderr_to(), Stderr::Tail | Stderr::Append(_)),
        );
        let done = |code, stdout: &str, stderr: &str| Execution {
            stdout: kept(stdout, keep_out),
            stderr_tail: kept(stderr, keep_err),
            code,
            elapsed: Duration::ZERO,
            timed_out: false,
            peak_memory: Some(FAKE_MEMORY),
            tree_peak_footprint: None,
        };
        let program = start.program().as_os_str();
        if program == OsStr::new("exit") {
            let code = arg(start, 0).parse().unwrap_or(0);
            return Ok(done(Some(code), arg(start, 1), arg(start, 2)));
        }
        if program == OsStr::new("crash") {
            return Ok(done(None, "", ""));
        }
        if program == OsStr::new("forgets") {
            return Ok(Execution {
                peak_memory: None,
                ..done(Some(0), "", "")
            });
        }
        if program == OsStr::new("say") {
            return Ok(done(Some(0), "", arg(start, 0)));
        }
        // `sleep`, `stubborn` and `talk` run until their limit, or until the caller interrupts. What
        // `talk` wrote is lost at the limit, as the real adapter's is.
        match limit {
            Some(limit) => Ok(Execution {
                code: None,
                elapsed: limit,
                timed_out: true,
                ..done(None, "", "")
            }),
            None => loop {
                if self.interrupted.load(Ordering::SeqCst) {
                    return Err(Error::Interrupted);
                }
                thread::sleep(Duration::from_millis(1));
            },
        }
    }

    /// As [`Program::execute`], with the output handed to `stdout`
    /// (ADR execution-and-measurement). `talk` hands its text
    /// before it runs until its limit.
    fn execute_streaming(
        &self,
        start: &Start,
        limit: Option<Duration>,
        stdout: &mut dyn FnMut(&[u8]),
    ) -> Result<Execution, Error> {
        if start.program() == OsStr::new("talk") && start.stdout_to() == Stdout::Keep {
            stdout(arg(start, 0).as_bytes());
        }
        let mut execution = self.execute(start, limit)?;
        if !execution.stdout.is_empty() {
            stdout(&execution.stdout);
        }
        execution.stdout = Vec::new();
        Ok(execution)
    }

    fn start(&self, start: &Start) -> Result<Box<dyn Service>, Error> {
        if let Some(error) = refused(start) {
            return Err(error);
        }
        let keep_err = matches!(start.stderr_to(), Stderr::Tail | Stderr::Append(_));
        let program = start.program().to_str().unwrap_or("");
        let group_memory = if program == "hold" {
            std::fs::File::create(arg(start, 1)).map_err(Error::Machine)?;
            arg(start, 0).parse::<u64>().unwrap_or(0) << 20
        } else {
            FAKE_MEMORY
        };
        let (ended, tail) = match program {
            "exit" => (
                Some(arg(start, 0).parse().ok()),
                kept(arg(start, 2), keep_err),
            ),
            "crash" => (Some(None), Vec::new()),
            "say" => (None, kept(arg(start, 0), keep_err)),
            _ => (None, Vec::new()),
        };
        Ok(Box::new(FakeService {
            ended,
            tail,
            stubborn: program == "stubborn",
            forgets: program == "forgets",
            stopped: false,
            group_memory,
        }))
    }
}

/// A fake service: running until stopped, unless its script ended it.
struct FakeService {
    /// How it ended: `Some(code)` once it has.
    ended: Option<Option<i32>>,
    tail: Vec<u8>,
    stubborn: bool,
    /// Whether its stop reports no peak memory, as when the system no longer gives it.
    forgets: bool,
    stopped: bool,
    /// What it reports as its group's peak resident memory, in bytes.
    group_memory: u64,
}

impl Service for FakeService {
    fn state(&mut self) -> Result<ServiceState, Error> {
        Ok(match self.ended {
            Some(code) => ServiceState::Exited(code),
            None => ServiceState::Running,
        })
    }

    fn memory(&mut self) -> Result<Option<Reading>, Error> {
        Ok(self.ended.is_none().then_some(Reading {
            resident: FAKE_MEMORY,
            footprint: None,
        }))
    }

    fn tail(&mut self) -> Result<Vec<u8>, Error> {
        Ok(self.tail.clone())
    }

    fn stop(&mut self) -> Result<Stopped, Error> {
        if self.stubborn {
            return Err(Error::Machine(io::Error::other("the fake refuses to stop")));
        }
        if self.ended.is_none() {
            // Stopped by a signal, as a real service is.
            self.ended = Some(None);
        }
        self.stopped = true;
        Ok(Stopped {
            peak_memory: (!self.forgets).then_some(FAKE_MEMORY),
            peak_footprint: None,
            group_peak_memory: Some(self.group_memory),
            group_peak_footprint: None,
            group_unread: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use poet_proc::NotStarted;

    /// The fake, described for the contract.
    pub struct FakeSubject;

    impl crate::contract::Subject for FakeSubject {
        fn program(&self, interrupted: Arc<AtomicBool>) -> Box<dyn Program> {
            Box::new(Fake::new(interrupted))
        }
        fn exits(&self, code: i32, stdout: &str, stderr: &str) -> Start {
            Start::new("exit").args([code.to_string().as_str(), stdout, stderr])
        }
        fn missing(&self) -> Start {
            Start::new("no-such-program")
        }
        fn sleeps(&self) -> Start {
            Start::new("sleep")
        }
        fn says(&self, stderr: &str) -> Start {
            Start::new("say").arg(stderr)
        }
        fn holds_in_a_child(&self, megabytes: u64, ready: &std::path::Path) -> Start {
            Start::new("hold")
                .arg(megabytes.to_string())
                .arg(ready.as_os_str())
        }
        fn talks(&self, stdout: &str) -> Start {
            Start::new("talk").arg(stdout)
        }
    }

    crate::contract!(FakeSubject);

    #[test]
    fn a_program_that_may_not_run_is_refused_as_not_allowed() {
        let error = Fake::default()
            .execute(&Start::new("denied"), None)
            .unwrap_err();
        assert!(matches!(
            error,
            Error::NotStarted {
                reason: NotStarted::NotAllowed,
                ..
            }
        ));
    }

    #[test]
    fn a_program_that_forgets_has_no_peak_memory_as_a_command_or_a_service() {
        let execution = Fake::default()
            .execute(&Start::new("forgets"), None)
            .unwrap();
        assert_eq!((execution.code, execution.peak_memory), (Some(0), None));
        let mut service = Fake::default().start(&Start::new("forgets")).unwrap();
        assert_eq!(service.stop().unwrap().peak_memory, None);
    }

    #[test]
    fn a_crash_has_no_exit_code() {
        let execution = Fake::default().execute(&Start::new("crash"), None).unwrap();
        assert_eq!(execution.code, None);
        assert!(!execution.timed_out);
    }

    #[test]
    fn a_stubborn_service_fails_to_stop() {
        let mut service = Fake::default().start(&Start::new("stubborn")).unwrap();
        assert!(matches!(service.stop(), Err(Error::Machine(_))));
    }
}
