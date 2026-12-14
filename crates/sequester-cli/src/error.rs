//! The command's errors. Each has a stable code, for `--json`, and an exit code: 2 when the request
//! was wrong or refused, 1 when the program could not be started or the machine failed, 3 when a
//! server was never ready (ADR s4fz), 130 when interrupted.

use std::fmt;
#[cfg(test)]
use std::io;
#[cfg(test)]
use std::time::Duration;

use sequester::{Error, NotReady, NotStarted, Unready};
use sequester_probe::ProbeError;

/// The table of error codes: one row per outcome a caller can match. It generates `code()`, the
/// list `CODES` that `sequester schema` prints, and the examples the tests use. Its match lists
/// every variant, so a new one without a row does not compile.
macro_rules! error_codes {
    ($( $($pat:pat_param)|+ => $code:literal, $exit:literal, $example:expr; )*) => {
        impl CliError {
            /// The error's identity, as `--json` reports it. Scripts match it; it does not change.
            pub fn code(&self) -> &'static str {
                match self {
                    $( $($pat)|+ => $code, )*
                }
            }

            /// The exit code: 0 is never an error's.
            pub fn exit_code(&self) -> u8 {
                match self {
                    $( $($pat)|+ => $exit, )*
                }
            }
        }

        /// Every code the command can print.
        pub const CODES: &[&str] = &[$($code),*];

        #[cfg(test)]
        fn examples() -> Vec<(CliError, &'static str)> {
            vec![$( ($example, $code) ),*]
        }
    };
}

#[derive(Debug)]
pub enum CliError {
    /// The command line was wrong.
    Usage(String),
    /// The text of `--ready` is not a probe.
    Probe(ProbeError),
    /// The supervisor could not start, wait for or stop a program.
    Supervisor(Error),
    /// A server was never ready, and was stopped. The time limit, if any, says how long it had.
    NotReady {
        unready: Box<Unready>,
        limit: Option<std::time::Duration>,
    },
}

#[cfg(test)]
fn not_started(kind: io::ErrorKind) -> CliError {
    CliError::Supervisor(Error::not_started(io::Error::from(kind)))
}

#[cfg(test)]
fn unready(reason: NotReady) -> CliError {
    CliError::NotReady {
        unready: Box::new(Unready {
            reason,
            elapsed: Duration::from_secs(1),
            stderr_tail: b"address in use\n".to_vec(),
            stopped: sequester::Stopped {
                peak_memory: None,
                peak_footprint: None,
                group_peak_memory: None,
                group_peak_footprint: None,
                group_unread: 0,
            },
        }),
        limit: Some(Duration::from_secs(1)),
    }
}

error_codes! {
    CliError::Usage(_) | CliError::Supervisor(Error::NoProgram) => "usage", 2, CliError::Usage("x".into());
    CliError::Probe(_) => "probe_invalid", 2, CliError::Probe(sequester_probe::NetProbe::parse("udp:53").unwrap_err());
    CliError::Supervisor(Error::NotStarted { reason: NotStarted::NotFound, .. }) => "program_not_found", 1, not_started(io::ErrorKind::NotFound);
    CliError::Supervisor(Error::NotStarted { reason: NotStarted::NotAllowed, .. }) => "program_not_allowed", 1, not_started(io::ErrorKind::PermissionDenied);
    CliError::Supervisor(Error::NotStarted { reason: NotStarted::Other, .. }) => "program_not_started", 1, not_started(io::ErrorKind::OutOfMemory);
    CliError::Supervisor(Error::Machine(_)) => "machine", 1, CliError::Supervisor(Error::Machine(io::Error::other("x")));
    CliError::NotReady { .. } => "not_ready", 3, unready(NotReady::Exited(Some(1)));
    CliError::Supervisor(Error::Interrupted) => "interrupted", 130, CliError::Supervisor(Error::Interrupted);
}

impl From<Error> for CliError {
    fn from(error: Error) -> CliError {
        CliError::Supervisor(error)
    }
}

/// The last line of a standard error tail, for a message: what a server said last.
fn last_line(tail: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(tail);
    let line = text.lines().rev().find(|line| !line.trim().is_empty())?;
    Some(line.trim().chars().take(200).collect())
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Usage(message) => write!(f, "{message}"),
            CliError::Probe(error) => write!(f, "{error}; see --help"),
            CliError::Supervisor(Error::NoProgram) => {
                write!(f, "no program was given; put it after --")
            }
            CliError::Supervisor(error) => write!(f, "{error}"),
            CliError::NotReady { unready, limit } => {
                match (unready.reason, limit) {
                    (NotReady::Exited(Some(code)), _) => {
                        write!(f, "the server exited with code {code} before it was ready")?
                    }
                    (NotReady::Exited(None), _) => {
                        write!(f, "the server was killed by a signal before it was ready")?
                    }
                    (NotReady::TimedOut, limit) => write!(
                        f,
                        "the server was not ready within {:.3} s, and was stopped; give it more time with --timeout or check --ready",
                        limit.unwrap_or_default().as_secs_f64()
                    )?,
                }
                if let Some(line) = last_line(&unready.stderr_tail) {
                    write!(f, "; its standard error ended with: {line}")?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_gives_its_code_and_the_codes_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for (error, code) in examples() {
            assert_eq!(error.code(), code);
            assert!(seen.insert(code), "{code} twice");
        }
        assert_eq!(seen.len(), CODES.len());
    }

    #[test]
    fn exit_codes_follow_the_rules_of_every_product() {
        for (error, code) in examples() {
            let exit = error.exit_code();
            match code {
                "usage" | "probe_invalid" => assert_eq!(exit, 2),
                "interrupted" => assert_eq!(exit, 130),
                "not_ready" => assert_eq!(exit, 3),
                _ => assert_eq!(exit, 1, "{code}"),
            }
        }
    }

    #[test]
    fn a_server_that_was_never_ready_says_why_and_what_it_said_last() {
        let message = unready(NotReady::Exited(Some(1))).to_string();
        assert!(message.contains("exited with code 1"), "{message}");
        assert!(message.ends_with("address in use"), "{message}");
        let message = unready(NotReady::TimedOut).to_string();
        assert!(message.contains("within 1.000 s"), "{message}");
    }
}
