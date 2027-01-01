//! What to run: [`Start`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::Error;

/// The most bytes of standard error that a tail keeps (64 KiB).
pub const TAIL_BYTES: usize = 64 * 1024;

/// How long a stopped program gets to end after it is asked to, before what remains is killed,
/// unless the start sets another time.
pub const DEFAULT_GRACE: Duration = Duration::from_secs(5);

/// Where a program's standard output goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stdout {
    /// To a file, read when a command ends ([`crate::Execution::stdout`]). A service's is discarded.
    /// A process left holding the file cannot hold the caller.
    #[default]
    Keep,
    /// To the caller's standard output, as it is written.
    Inherit,
    /// To the system's null device: nothing is kept or handed on (ADR execution-and-measurement).
    Discard,
}

/// Where a program's standard error goes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Stderr {
    /// To the caller's standard error, as it is written.
    #[default]
    Inherit,
    /// To a file, whose last [`TAIL_BYTES`] can be read ([`crate::Service::tail`],
    /// [`crate::Execution::stderr_tail`]).
    Tail,
    /// To the end of the caller's file at this path, as it is written, made owner-only if it is
    /// not there (ADR execution-and-measurement). Its last [`TAIL_BYTES`] can be read as with
    /// [`Stderr::Tail`]; what
    /// the file held before is kept.
    Append(PathBuf),
}

/// A program to run: its command line, and how it is run. It is started directly, with no shell,
/// and with empty standard input. Built from a command line, then changed with the methods below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    program: OsString,
    args: Vec<OsString>,
    dir: Option<PathBuf>,
    clear_env: bool,
    env: Vec<(OsString, Option<OsString>)>,
    stdout: Stdout,
    stderr: Stderr,
    grace: Duration,
}

impl Start {
    /// A start of `program`, with no arguments, in the caller's folder and environment.
    pub fn new(program: impl Into<OsString>) -> Start {
        Start {
            program: program.into(),
            args: Vec::new(),
            dir: None,
            clear_env: false,
            env: Vec::new(),
            stdout: Stdout::default(),
            stderr: Stderr::default(),
            grace: DEFAULT_GRACE,
        }
    }

    /// A start of a command line: the program, then its arguments. An empty one is refused with
    /// [`Error::NoProgram`].
    pub fn from_argv(argv: &[OsString]) -> Result<Start, Error> {
        let (program, args) = argv.split_first().ok_or(Error::NoProgram)?;
        Ok(Start::new(program).args(args))
    }

    /// Adds one argument.
    pub fn arg(mut self, arg: impl Into<OsString>) -> Start {
        self.args.push(arg.into());
        self
    }

    /// Adds arguments.
    pub fn args<I, A>(mut self, args: I) -> Start
    where
        I: IntoIterator<Item = A>,
        A: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Runs the program in `dir` instead of the caller's folder.
    pub fn dir(mut self, dir: impl Into<PathBuf>) -> Start {
        self.dir = Some(dir.into());
        self
    }

    /// Starts from an empty environment instead of the caller's. Variables set with [`Start::env`]
    /// are still set.
    pub fn clear_env(mut self) -> Start {
        self.clear_env = true;
        self
    }

    /// Sets an environment variable for the program.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Start {
        self.env.push((key.into(), Some(value.into())));
        self
    }

    /// Removes an environment variable for the program.
    pub fn remove_env(mut self, key: impl Into<OsString>) -> Start {
        self.env.push((key.into(), None));
        self
    }

    /// Where standard output goes; [`Stdout::Keep`] unless set.
    pub fn stdout(mut self, stdout: Stdout) -> Start {
        self.stdout = stdout;
        self
    }

    /// Where standard error goes; [`Stderr::Inherit`] unless set.
    pub fn stderr(mut self, stderr: Stderr) -> Start {
        self.stderr = stderr;
        self
    }

    /// How long the program gets to end after it is asked to, before what remains is killed;
    /// [`DEFAULT_GRACE`] unless set. Windows has no request to end, so it is killed at once there.
    pub fn grace(mut self, grace: Duration) -> Start {
        self.grace = grace;
        self
    }

    /// The program.
    pub fn program(&self) -> &OsString {
        &self.program
    }

    /// The arguments.
    pub fn arguments(&self) -> &[OsString] {
        &self.args
    }

    /// The folder it runs in, when it is not the caller's.
    pub fn working_dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Whether the environment starts empty.
    pub fn clears_env(&self) -> bool {
        self.clear_env
    }

    /// The changes to the environment, in order: a value is set, `None` is removed.
    pub fn env_changes(&self) -> &[(OsString, Option<OsString>)] {
        &self.env
    }

    /// Where standard output goes.
    pub fn stdout_to(&self) -> Stdout {
        self.stdout
    }

    /// Where standard error goes.
    pub fn stderr_to(&self) -> Stderr {
        self.stderr.clone()
    }

    /// The grace time of a stop.
    pub fn grace_time(&self) -> Duration {
        self.grace
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_command_line_is_refused() {
        assert!(matches!(Start::from_argv(&[]), Err(Error::NoProgram)));
    }

    #[test]
    fn a_command_line_is_the_program_and_its_arguments() {
        let argv: Vec<OsString> = ["sh", "-c", "exit 0"].iter().map(OsString::from).collect();
        let start = Start::from_argv(&argv).unwrap();
        assert_eq!(start.program(), "sh");
        assert_eq!(start.arguments(), &argv[1..]);
    }

    #[test]
    fn a_start_keeps_stdout_inherits_stderr_and_has_the_default_grace() {
        let start = Start::new("x");
        assert_eq!(start.stdout_to(), Stdout::Keep);
        assert_eq!(start.stderr_to(), Stderr::Inherit);
        assert_eq!(start.grace_time(), DEFAULT_GRACE);
        assert!(!start.clears_env());
        assert!(start.working_dir().is_none());
    }

    #[test]
    fn a_start_keeps_discard_once_set() {
        assert_eq!(
            Start::new("x").stdout(Stdout::Discard).stdout_to(),
            Stdout::Discard
        );
    }

    #[test]
    fn the_environment_changes_are_kept_in_order() {
        let start = Start::new("x").clear_env().env("A", "1").remove_env("B");
        assert!(start.clears_env());
        assert_eq!(
            start.env_changes(),
            &[("A".into(), Some("1".into())), ("B".into(), None)]
        );
    }
}
