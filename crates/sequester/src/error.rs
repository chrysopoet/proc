//! The errors of the supervisor. Each outcome a caller acts on has its own case. A time limit or a
//! non-zero exit is not an error: it is part of an [`crate::Execution`].

use std::fmt;
use std::io;

/// Why a program was not started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotStarted {
    /// The program does not exist.
    NotFound,
    /// The program exists, but may not be run, such as a file that is not executable.
    NotAllowed,
    /// Any other reason; the system's error says which.
    Other,
}

/// What went wrong while starting, waiting for, watching or stopping a program.
#[derive(Debug)]
pub enum Error {
    /// The command line was empty.
    NoProgram,
    /// The program could not be started. Nothing was left running.
    NotStarted {
        /// Why, as a caller can match it.
        reason: NotStarted,
        /// The system's error, for people and logs.
        source: io::Error,
    },
    /// The caller's interruption flag was set, as on Ctrl-C. What was waited for was stopped.
    Interrupted,
    /// The machine failed while a program was waited for, watched or stopped. The program was
    /// stopped.
    Machine(io::Error),
}

impl Error {
    /// The error for a program that could not be started, with its reason read from the system's
    /// error kind. This is the one place where a start failure is classified.
    pub fn not_started(source: io::Error) -> Error {
        let reason = match source.kind() {
            io::ErrorKind::NotFound => NotStarted::NotFound,
            io::ErrorKind::PermissionDenied => NotStarted::NotAllowed,
            _ => NotStarted::Other,
        };
        Error::NotStarted { reason, source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProgram => write!(f, "no program was given"),
            Self::NotStarted {
                reason: NotStarted::NotFound,
                source,
            } => write!(f, "the program was not found ({source})"),
            Self::NotStarted {
                reason: NotStarted::NotAllowed,
                source,
            } => write!(f, "the program may not be run ({source})"),
            Self::NotStarted {
                reason: NotStarted::Other,
                source,
            } => write!(f, "the program could not be started ({source})"),
            Self::Interrupted => write!(f, "interrupted; the program was stopped"),
            Self::Machine(source) => {
                write!(f, "the machine failed while running the program ({source})")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotStarted { source, .. } | Self::Machine(source) => Some(source),
            Self::NoProgram | Self::Interrupted => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_failure_is_classified_by_its_kind() {
        let reason = |kind| match Error::not_started(io::Error::from(kind)) {
            Error::NotStarted { reason, .. } => reason,
            other => panic!("{other:?}"),
        };
        assert_eq!(reason(io::ErrorKind::NotFound), NotStarted::NotFound);
        assert_eq!(
            reason(io::ErrorKind::PermissionDenied),
            NotStarted::NotAllowed
        );
        assert_eq!(reason(io::ErrorKind::OutOfMemory), NotStarted::Other);
    }

    #[test]
    fn the_system_error_is_kept_as_the_source() {
        let error = Error::not_started(io::Error::other("detail"));
        let source = std::error::Error::source(&error).expect("a source");
        assert_eq!(source.to_string(), "detail");
    }
}
