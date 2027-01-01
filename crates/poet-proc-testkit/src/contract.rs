//! The contract of the [`Program`] port: the cases every implementation passes, the fake and the
//! real adapter alike. An implementation describes how to make each kind of program with a
//! [`Subject`], and [`crate::contract!`] turns every case into a test.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use poet_proc::{
    serve, serve_while, wait_ready, End, Error, NotReady, NotStarted, Program, Readiness, Served,
    ServedWhile, ServiceState, Start, Stderr, Stdout, Watch,
};

/// How to make, for one implementation of [`Program`], each kind of program the cases need.
pub trait Subject {
    /// The program under test, stopping what it waits for when `interrupted` is set.
    fn program(&self, interrupted: Arc<AtomicBool>) -> Box<dyn Program>;
    /// A program that writes `stdout` and `stderr` and exits with `code`. The texts are plain words.
    fn exits(&self, code: i32, stdout: &str, stderr: &str) -> Start;
    /// A program that does not exist.
    fn missing(&self) -> Start;
    /// A program that runs until it is stopped, for half a minute at least.
    fn sleeps(&self) -> Start;
    /// A program that writes `stderr`, a plain word, and then runs until it is stopped.
    fn says(&self, stderr: &str) -> Start;
    /// A program that starts a child, which holds `megabytes` MiB of memory, creates the file
    /// `ready` once it does, and runs until it is stopped. The program waits for its child.
    fn holds_in_a_child(&self, megabytes: u64, ready: &std::path::Path) -> Start;
    /// A program that writes `stdout`, a plain word, on standard output, and then runs until it is
    /// stopped, for half a minute at least.
    fn talks(&self, stdout: &str) -> Start;
}

/// Writes one `#[test]` for each case of the contract, in a module `contract`, for the subject that
/// the expression makes. The expression is evaluated in the calling module.
#[macro_export]
macro_rules! contract {
    ($subject:expr) => {
        mod contract {
            #[allow(unused_imports)]
            use super::*;

            fn subject() -> impl $crate::contract::Subject {
                $subject
            }

            #[test]
            fn a_command_reports_its_exit_code_and_its_output() {
                $crate::contract::a_command_reports_its_exit_code_and_its_output(&subject());
            }
            #[test]
            fn a_command_whose_output_is_discarded_keeps_none() {
                $crate::contract::a_command_whose_output_is_discarded_keeps_none(&subject());
            }
            #[test]
            fn a_streamed_command_whose_output_is_discarded_hands_nothing() {
                $crate::contract::a_streamed_command_whose_output_is_discarded_hands_nothing(
                    &subject(),
                );
            }
            #[test]
            fn a_command_keeps_the_tail_of_its_standard_error() {
                $crate::contract::a_command_keeps_the_tail_of_its_standard_error(&subject());
            }
            #[test]
            fn a_program_that_does_not_exist_is_not_found() {
                $crate::contract::a_program_that_does_not_exist_is_not_found(&subject());
            }
            #[test]
            fn a_time_limit_stops_a_command() {
                $crate::contract::a_time_limit_stops_a_command(&subject());
            }
            #[test]
            fn a_service_runs_reports_its_memory_and_stops() {
                $crate::contract::a_service_runs_reports_its_memory_and_stops(&subject());
            }
            #[test]
            fn a_service_that_exits_reports_its_code() {
                $crate::contract::a_service_that_exits_reports_its_code(&subject());
            }
            #[test]
            fn a_service_keeps_the_tail_of_its_standard_error() {
                $crate::contract::a_service_keeps_the_tail_of_its_standard_error(&subject());
            }
            #[test]
            fn a_wait_ends_when_the_probe_answers() {
                $crate::contract::a_wait_ends_when_the_probe_answers(&subject());
            }
            #[test]
            fn a_wait_reports_a_service_that_exits_first() {
                $crate::contract::a_wait_reports_a_service_that_exits_first(&subject());
            }
            #[test]
            fn a_wait_ends_at_its_limit() {
                $crate::contract::a_wait_ends_at_its_limit(&subject());
            }
            #[test]
            fn a_stopped_service_reports_the_memory_of_its_child() {
                $crate::contract::a_stopped_service_reports_the_memory_of_its_child(&subject());
            }
            #[test]
            fn an_interruption_stops_a_command() {
                $crate::contract::an_interruption_stops_a_command(&subject());
            }
            #[test]
            fn a_streamed_command_hands_all_of_its_output() {
                $crate::contract::a_streamed_command_hands_all_of_its_output(&subject());
            }
            #[test]
            fn a_served_service_is_watched_until_its_limit_and_stopped() {
                $crate::contract::a_served_service_is_watched_until_its_limit_and_stopped(
                    &subject(),
                );
            }
            #[test]
            fn a_served_service_that_exits_first_is_not_ready() {
                $crate::contract::a_served_service_that_exits_first_is_not_ready(&subject());
            }
            #[test]
            fn a_command_runs_while_a_ready_service_is_kept() {
                $crate::contract::a_command_runs_while_a_ready_service_is_kept(&subject());
            }
            #[test]
            fn a_streamed_command_stopped_at_its_limit_hands_what_it_wrote() {
                $crate::contract::a_streamed_command_stopped_at_its_limit_hands_what_it_wrote(
                    &subject(),
                );
            }
        }
    };
}

fn program(subject: &dyn Subject) -> Box<dyn Program> {
    subject.program(Arc::new(AtomicBool::new(false)))
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    String::from_utf8_lossy(haystack).contains(needle)
}

/// Waits, for up to ten seconds, until `done` is true.
fn eventually(mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if done() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

/// A stopped service reports, for its group, at least the memory a child of it held: the footprint
/// on macOS, resident memory elsewhere (ADR execution-and-measurement). Its own process holds
/// little, so its own figure
/// does not show the child's.
pub fn a_stopped_service_reports_the_memory_of_its_child(subject: &dyn Subject) {
    const MEGABYTES: u64 = 40;
    let ready = std::env::temp_dir().join(format!(
        "poet-proc-contract-child-{}-{:?}",
        std::process::id(),
        thread::current().id()
    ));
    let _ = std::fs::remove_file(&ready);
    let mut service = program(subject)
        .start(&subject.holds_in_a_child(MEGABYTES, &ready))
        .expect("it starts");
    assert!(
        eventually(|| ready.exists()),
        "the child did not hold its memory in time"
    );
    let stopped = service.stop().expect("it stops");
    let _ = std::fs::remove_file(&ready);
    let group = stopped
        .group_peak_footprint
        .or(stopped.group_peak_memory)
        .expect("a group figure on every system");
    assert!(
        group >= MEGABYTES << 20,
        "{group} bytes for a child that held {MEGABYTES} MiB"
    );
    assert!(group < 1 << 40, "{group} is not a byte count");
    assert!(
        stopped.group_peak_footprint.is_none() || stopped.group_peak_memory.is_none(),
        "one group figure per system: {stopped:?}"
    );
}

/// The exit code and the standard output of a command that ends by itself.
pub fn a_command_reports_its_exit_code_and_its_output(subject: &dyn Subject) {
    let execution = program(subject)
        .execute(&subject.exits(3, "hello", "oops"), None)
        .expect("it starts");
    assert_eq!(execution.code, Some(3));
    assert!(!execution.timed_out);
    assert!(contains(&execution.stdout, "hello"), "{execution:?}");
    assert!(
        execution.stderr_tail.is_empty(),
        "standard error is not kept unless asked"
    );
}

/// A command whose standard output is discarded keeps none of it, and still reports its exit code
/// and its peak memory (ADR execution-and-measurement).
pub fn a_command_whose_output_is_discarded_keeps_none(subject: &dyn Subject) {
    let start = subject.exits(3, "hello", "oops").stdout(Stdout::Discard);
    let execution = program(subject).execute(&start, None).expect("it starts");
    assert_eq!(execution.code, Some(3));
    assert!(execution.stdout.is_empty(), "{execution:?}");
    assert_ne!(
        execution.peak_memory,
        Some(0),
        "a figure the system cannot give is absent, never zero: {execution:?}"
    );
}

/// A streamed command whose standard output is discarded hands the caller nothing
/// (ADR execution-and-measurement).
pub fn a_streamed_command_whose_output_is_discarded_hands_nothing(subject: &dyn Subject) {
    let mut handed = Vec::new();
    let start = subject.exits(0, "hello", "oops").stdout(Stdout::Discard);
    let execution = program(subject)
        .execute_streaming(&start, None, &mut |bytes| handed.extend_from_slice(bytes))
        .expect("it starts");
    assert_eq!(execution.code, Some(0));
    assert!(handed.is_empty(), "{handed:?}");
    assert!(execution.stdout.is_empty(), "{execution:?}");
}

/// A command whose standard error is kept gives its tail.
pub fn a_command_keeps_the_tail_of_its_standard_error(subject: &dyn Subject) {
    let start = subject.exits(0, "hello", "oops").stderr(Stderr::Tail);
    let execution = program(subject).execute(&start, None).expect("it starts");
    assert!(contains(&execution.stderr_tail, "oops"), "{execution:?}");
}

/// A program that does not exist is not started, as a command or as a service.
pub fn a_program_that_does_not_exist_is_not_found(subject: &dyn Subject) {
    let not_found = |error: Error| {
        matches!(
            error,
            Error::NotStarted {
                reason: NotStarted::NotFound,
                ..
            }
        )
    };
    let program = program(subject);
    let error = program.execute(&subject.missing(), None).unwrap_err();
    assert!(not_found(error));
    let error = program.start(&subject.missing()).map(|_| ()).unwrap_err();
    assert!(not_found(error));
}

/// A command that runs past its limit is stopped, has no exit code, and says so.
pub fn a_time_limit_stops_a_command(subject: &dyn Subject) {
    let started = Instant::now();
    let execution = program(subject)
        .execute(&subject.sleeps(), Some(Duration::from_millis(200)))
        .expect("it starts");
    assert!(execution.timed_out);
    assert_eq!(execution.code, None);
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the limit did not hold"
    );
}

/// A service runs and has memory until it is stopped; then it has ended, and a second stop gives
/// the same answer.
pub fn a_service_runs_reports_its_memory_and_stops(subject: &dyn Subject) {
    let mut service = program(subject)
        .start(&subject.sleeps())
        .expect("it starts");
    assert_eq!(service.state().unwrap(), ServiceState::Running);
    let reading = service
        .memory()
        .unwrap()
        .expect("a running service has memory");
    assert!(reading.resident > 0);
    let stopped = service.stop().expect("it stops");
    assert!(matches!(service.state().unwrap(), ServiceState::Exited(_)));
    assert_eq!(
        service.memory().unwrap(),
        None,
        "an ended service has no memory now"
    );
    assert_eq!(
        service.stop().unwrap(),
        stopped,
        "a second stop gives the same answer"
    );
}

/// A service that exits by itself is seen to have exited, with its code, and still stops.
pub fn a_service_that_exits_reports_its_code(subject: &dyn Subject) {
    let mut service = program(subject)
        .start(&subject.exits(3, "", ""))
        .expect("it starts");
    assert!(
        eventually(|| service.state().unwrap() != ServiceState::Running),
        "the service did not end"
    );
    assert_eq!(service.state().unwrap(), ServiceState::Exited(Some(3)));
    assert_eq!(service.memory().unwrap(), None);
    service.stop().expect("an ended service stops");
}

/// What a service writes on standard error is in its tail, while it runs and after it stops.
pub fn a_service_keeps_the_tail_of_its_standard_error(subject: &dyn Subject) {
    let start = subject.says("hello").stderr(Stderr::Tail);
    let mut service = program(subject).start(&start).expect("it starts");
    assert!(
        eventually(|| contains(&service.tail().unwrap(), "hello")),
        "the tail never held the text"
    );
    service.stop().expect("it stops");
    assert!(contains(&service.tail().unwrap(), "hello"));
}

/// A wait ends as ready when the probe answers.
pub fn a_wait_ends_when_the_probe_answers(subject: &dyn Subject) {
    let since = Instant::now();
    let mut service = program(subject)
        .start(&subject.sleeps())
        .expect("it starts");
    let mut asked = 0;
    let mut probe = |_: Duration| {
        asked += 1;
        asked == 3
    };
    let readiness = wait_ready(
        service.as_mut(),
        &mut probe,
        since,
        Duration::from_secs(20),
        Duration::from_millis(1),
        &|| false,
    )
    .unwrap();
    assert!(
        matches!(readiness, Readiness::Ready { .. }),
        "{readiness:?}"
    );
    service.stop().expect("it stops");
}

/// A wait reports a service that exits before it is ready, with its code.
pub fn a_wait_reports_a_service_that_exits_first(subject: &dyn Subject) {
    let since = Instant::now();
    let mut service = program(subject)
        .start(&subject.exits(3, "", ""))
        .expect("it starts");
    let readiness = wait_ready(
        service.as_mut(),
        &mut |_: Duration| false,
        since,
        Duration::from_secs(20),
        Duration::from_millis(5),
        &|| false,
    )
    .unwrap();
    assert_eq!(readiness, Readiness::Exited { code: Some(3) });
}

/// A wait for a service that never becomes ready ends at its limit, and leaves it running.
pub fn a_wait_ends_at_its_limit(subject: &dyn Subject) {
    let since = Instant::now();
    let mut service = program(subject)
        .start(&subject.sleeps())
        .expect("it starts");
    let readiness = wait_ready(
        service.as_mut(),
        &mut |_: Duration| false,
        since,
        Duration::from_millis(200),
        Duration::from_millis(5),
        &|| false,
    )
    .unwrap();
    assert_eq!(readiness, Readiness::NotReady);
    assert_eq!(service.state().unwrap(), ServiceState::Running);
    service.stop().expect("it stops");
}

/// An interruption ends the wait for a command, stops it, and is its own error.
pub fn an_interruption_stops_a_command(subject: &dyn Subject) {
    let flag = Arc::new(AtomicBool::new(false));
    let setter = flag.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        setter.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let error = subject
        .program(flag)
        .execute(&subject.sleeps(), None)
        .unwrap_err();
    assert!(matches!(error, Error::Interrupted), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(20));
}

/// A streamed command hands every byte of its standard output, and the execution keeps none of it
/// (ADR execution-and-measurement).
pub fn a_streamed_command_hands_all_of_its_output(subject: &dyn Subject) {
    let mut handed = Vec::new();
    let execution = program(subject)
        .execute_streaming(&subject.exits(3, "hello", "oops"), None, &mut |bytes| {
            handed.extend_from_slice(bytes)
        })
        .expect("it starts");
    assert_eq!(execution.code, Some(3));
    assert!(contains(&handed, "hello"), "{handed:?}");
    assert!(execution.stdout.is_empty(), "{execution:?}");
}

/// A streamed command that its time limit stops has handed what it wrote before
/// (ADR execution-and-measurement).
pub fn a_streamed_command_stopped_at_its_limit_hands_what_it_wrote(subject: &dyn Subject) {
    let mut handed = Vec::new();
    let execution = program(subject)
        .execute_streaming(
            &subject.talks("hello"),
            Some(Duration::from_millis(500)),
            &mut |bytes| handed.extend_from_slice(bytes),
        )
        .expect("it starts");
    assert!(execution.timed_out, "{execution:?}");
    assert!(contains(&handed, "hello"), "{handed:?}");
}

/// A watch for the serving cases: ready at once, unless `ready` is false.
fn served(ready: bool, limit: Duration) -> (impl FnMut(Duration) -> bool, Option<Duration>) {
    (move |_: Duration| ready, Some(limit))
}

/// A served service that is ready is watched until its limit, then stopped, and what it used is
/// reported (ADR process-supervision).
pub fn a_served_service_is_watched_until_its_limit_and_stopped(subject: &dyn Subject) {
    let (mut probe, limit) = served(true, Duration::from_millis(300));
    let started = Instant::now();
    let outcome = serve(
        program(subject).as_ref(),
        &subject.sleeps(),
        Watch {
            probe: &mut probe,
            limit,
            every: Duration::from_millis(5),
            interrupted: &|| false,
            on_ready: &mut |_| {},
        },
    )
    .expect("it serves");
    match outcome {
        Served::Ran { end, elapsed, .. } => {
            assert_eq!(end, End::TimedOut);
            assert!(elapsed >= Duration::from_millis(300), "{elapsed:?}");
        }
        other => panic!("{other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the stop took too long"
    );
}

/// A served service that exits before it is ready is reported as not ready, with its code.
pub fn a_served_service_that_exits_first_is_not_ready(subject: &dyn Subject) {
    let (mut probe, limit) = served(false, Duration::from_secs(20));
    let outcome = serve(
        program(subject).as_ref(),
        &subject.exits(3, "", ""),
        Watch {
            probe: &mut probe,
            limit,
            every: Duration::from_millis(5),
            interrupted: &|| false,
            on_ready: &mut |_| {},
        },
    )
    .expect("it serves");
    match outcome {
        Served::NotReady(unready) => assert_eq!(unready.reason, NotReady::Exited(Some(3))),
        other => panic!("{other:?}"),
    }
}

/// A command runs while a ready service is kept, and the service is stopped after it.
pub fn a_command_runs_while_a_ready_service_is_kept(subject: &dyn Subject) {
    let (mut probe, limit) = served(true, Duration::from_secs(20));
    let outcome = serve_while(
        program(subject).as_ref(),
        &subject.sleeps(),
        &subject.exits(5, "done", ""),
        Watch {
            probe: &mut probe,
            limit,
            every: Duration::from_millis(5),
            interrupted: &|| false,
            on_ready: &mut |_| {},
        },
    )
    .expect("it serves");
    match outcome {
        ServedWhile::Ran { command, .. } => {
            assert_eq!(command.code, Some(5));
            assert!(contains(&command.stdout, "done"));
        }
        other => panic!("{other:?}"),
    }
}
