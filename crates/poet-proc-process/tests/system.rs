//! The process adapter on this machine: the contract every `Program` passes, then what only real
//! processes show, such as process groups, memory, the escalation of a stop, the folder and the
//! environment. Tests of process groups, escalation and interruption run on Unix; tests of the
//! footprint run on macOS.

use std::ffi::OsString;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use poet_proc::{Program, Start};
use poet_proc_process::System;

/// The real system, described for the contract with small shell scripts, and with this test program
/// itself for the child that holds memory.
struct Real;

#[cfg(unix)]
fn shell(script: &str) -> Start {
    Start::new("sh").args(["-c", script])
}

#[cfg(windows)]
fn shell(script: &str) -> Start {
    Start::new("cmd").args(["/C", script])
}

impl poet_proc_testkit::contract::Subject for Real {
    fn program(&self, interrupted: Arc<AtomicBool>) -> Box<dyn Program> {
        Box::new(System::new(interrupted))
    }

    #[cfg(unix)]
    fn exits(&self, code: i32, stdout: &str, stderr: &str) -> Start {
        shell(&format!(
            "printf '%s' '{stdout}'; printf '%s' '{stderr}' >&2; exit {code}"
        ))
    }

    #[cfg(windows)]
    fn exits(&self, code: i32, stdout: &str, stderr: &str) -> Start {
        shell(&format!(
            "echo {stdout}& echo {stderr} 1>&2& exit /b {code}"
        ))
    }

    fn missing(&self) -> Start {
        Start::new("poet-proc-no-such-program-here")
    }

    #[cfg(unix)]
    fn sleeps(&self) -> Start {
        shell("sleep 30")
    }

    #[cfg(windows)]
    fn sleeps(&self) -> Start {
        shell("ping -n 31 127.0.0.1 > nul")
    }

    #[cfg(unix)]
    fn says(&self, stderr: &str) -> Start {
        shell(&format!("printf '%s' '{stderr}' >&2; sleep 30"))
    }

    #[cfg(windows)]
    fn says(&self, stderr: &str) -> Start {
        shell(&format!("echo {stderr} 1>&2& ping -n 31 127.0.0.1 > nul"))
    }

    #[cfg(unix)]
    fn talks(&self, stdout: &str) -> Start {
        shell(&format!("printf '%s' '{stdout}'; sleep 30"))
    }

    #[cfg(windows)]
    fn talks(&self, stdout: &str) -> Start {
        shell(&format!("echo {stdout}& ping -n 31 127.0.0.1 > nul"))
    }

    /// This test program again, as a parent that starts it once more as the child that holds the
    /// memory ([`holds_memory_in_a_child_when_asked`]). It needs no shell, so it runs the same on
    /// every system, Wine included, whose `powershell` only prints its arguments.
    fn holds_in_a_child(&self, megabytes: u64, ready: &std::path::Path) -> Start {
        Start::new(std::env::current_exe().expect("the test program has a path"))
            .args(CHILD_ROLE_ARGUMENTS)
            .env(ROLE, "parent")
            .env(MEGABYTES, megabytes.to_string())
            .env(READY, ready.as_os_str())
    }
}

poet_proc_testkit::contract!(Real);

/// The environment that tells this test program to act as the contract's child program.
const ROLE: &str = "POET_PROC_TEST_ROLE";
const MEGABYTES: &str = "POET_PROC_TEST_MEGABYTES";
const READY: &str = "POET_PROC_TEST_READY";
/// The arguments that run only [`holds_memory_in_a_child_when_asked`] of this test program.
const CHILD_ROLE_ARGUMENTS: [&str; 4] = [
    "holds_memory_in_a_child_when_asked",
    "--exact",
    "--ignored",
    "--nocapture",
];

/// The child program of `holds_in_a_child`, run by the contract and never alone. As the parent, it
/// starts itself as the holder and waits for it. As the holder, it fills the memory, creates the
/// ready file and runs until it is stopped.
#[test]
#[ignore = "the contract runs it as a child program"]
fn holds_memory_in_a_child_when_asked() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let me = std::env::current_exe().expect("the test program has a path");
    if role == "parent" {
        let status = std::process::Command::new(me)
            .args(CHILD_ROLE_ARGUMENTS)
            .env(ROLE, "holder")
            .status()
            .expect("the holder starts");
        assert!(status.success(), "{status:?}");
        return;
    }
    let megabytes: usize = std::env::var(MEGABYTES).unwrap().parse().unwrap();
    // Written, not zeroed, so every page is the program's own and counted.
    let held = std::hint::black_box(vec![b'a'; megabytes * 1_048_576]);
    std::fs::File::create(std::env::var_os(READY).unwrap()).expect("the ready file is made");
    loop {
        std::thread::sleep(Duration::from_secs(1));
        std::hint::black_box(held.len());
    }
}

fn argv(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

#[test]
fn a_command_line_runs_as_given_with_no_shell() {
    let start = Start::from_argv(&argv(&["poet-proc-no-such-program-here", "a b"])).unwrap();
    let error = System::default().execute(&start, None).unwrap_err();
    assert!(
        matches!(error, poet_proc::Error::NotStarted { .. }),
        "{error:?}"
    );
}

#[test]
fn the_time_a_command_took_is_reported() {
    let execution = System::default().execute(&shell("exit 0"), None).unwrap();
    assert!(!execution.timed_out);
    assert!(execution.elapsed < Duration::from_secs(20));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn separate_session_shutdown() {
    processes::cancellation_reaches_a_new_session_only_below_the_command();
    processes::service_stop_escalates_for_a_new_session();
}

#[test]
fn plan_deadline_and_empty_success() {
    use poet_proc_process::PlanOutcome;
    let system = System::default();
    let missing = Start::new("nonexistent-poet-proc-fixture");
    assert!(matches!(
        system.execute_plan(&missing, Duration::ZERO).unwrap(),
        PlanOutcome::Deadline(None)
    ));
    let cancelled = System::new(Arc::new(AtomicBool::new(true)));
    assert!(matches!(
        cancelled.execute_plan(&missing, Duration::ZERO).unwrap(),
        PlanOutcome::Cancelled(None)
    ));
    let budget = Duration::from_secs(10);
    let PlanOutcome::Exited(run) = system.execute_plan(&shell("exit 0"), budget).unwrap() else {
        panic!("empty successful command did not finish")
    };
    assert_eq!(run.code, Some(0));
    assert!(run.stdout.is_empty());
}

#[cfg(unix)]
mod processes {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::thread;
    use std::time::Instant;

    use poet_proc::{Error, Service, ServiceState, Stdout};

    use super::*;

    #[test]
    fn plan_stops_the_worker_and_reports_resources() {
        use poet_proc_process::PlanOutcome;
        let dir = tempfile::tempdir().unwrap();
        let fixture = shell("sleep 30 & echo $! >worker; wait").dir(dir.path());
        let pid = dir.path().join("worker");
        let flag = Arc::new(AtomicBool::new(false));
        let system = System::new(flag.clone());
        let worker = thread::scope(|scope| {
            let cancel = scope.spawn(|| {
                let id = written_pid(&pid);
                flag.store(true, Ordering::SeqCst);
                id
            });
            let run = system
                .execute_plan(&fixture, Duration::from_secs(10))
                .unwrap();
            let PlanOutcome::Cancelled(Some(run)) = run else {
                panic!("unexpected outcome {run:?}")
            };
            assert!(!run.timed_out && run.code.is_none() && run.peak_memory.is_some());
            cancel.join().unwrap()
        });
        assert!(gone(worker));
        std::fs::remove_file(&pid).unwrap();
        let run = System::default()
            .execute_plan(&fixture, Duration::from_secs(1))
            .unwrap();
        let PlanOutcome::Deadline(Some(run)) = run else {
            panic!("unexpected outcome {run:?}")
        };
        assert!(run.timed_out && run.stdout.is_empty() && run.peak_memory.is_some());
        assert!(gone(written_pid(&pid)));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("poet-proc-process-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The process id a script wrote to a file, once it has.
    fn written_pid(file: &Path) -> libc::pid_t {
        for _ in 0..400 {
            if let Ok(text) = std::fs::read_to_string(file) {
                if let Ok(pid) = text.trim().parse() {
                    return pid;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("no process id was written to {}", file.display());
    }

    fn alive(pid: libc::pid_t) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// Waits for a process to be gone: it may need a moment after it is killed.
    fn gone(pid: libc::pid_t) -> bool {
        for _ in 0..400 {
            if !alive(pid) {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// A shell that keeps `megabytes` MiB of text in memory, then runs `then`.
    fn allocating(megabytes: u64, then: &str) -> Start {
        shell(&format!(
            "x=$(head -c {} /dev/zero | tr '\\0' a); test -n \"$x\"; {then}",
            megabytes * 1_048_576
        ))
    }

    #[test]
    fn the_peak_memory_of_a_command_is_reported_in_bytes() {
        let small = System::default().execute(&shell("exit 0"), None).unwrap();
        let small = small.peak_memory.expect("Unix always gives the peak");
        assert!(small > 0, "a process always uses some memory");
        assert!(small < 1 << 34, "{small} is not a byte count");
        let big = System::default()
            .execute(&allocating(40, "exit 0"), None)
            .unwrap();
        let big = big.peak_memory.expect("Unix always gives the peak");
        assert!(big >= 20 << 20, "{big} bytes for a 40 MiB output");
    }

    /// A command that leaves a child holding its standard output must not hold the caller.
    #[test]
    fn a_child_left_holding_the_output_does_not_hold_the_caller() {
        let started = Instant::now();
        let execution = System::default()
            .execute(&shell("sleep 6 & exit 0"), None)
            .unwrap();
        assert_eq!(execution.code, Some(0));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "waited {:?} for a leftover child",
            started.elapsed()
        );
    }

    #[test]
    fn a_command_stopped_at_its_limit_takes_its_children_with_it() {
        let file = scratch("limit").join("pid");
        let script = format!("sleep 30 & echo $! > {}; wait", file.display());
        let execution = System::default()
            .execute(&shell(&script), Some(Duration::from_millis(300)))
            .unwrap();
        assert!(execution.timed_out);
        assert!(gone(written_pid(&file)), "the child outlived its command");
    }

    #[test]
    fn what_a_command_leaves_running_ends_with_it() {
        let file = scratch("leftover").join("pid");
        let script = format!("sleep 30 & echo $! > {}; exit 0", file.display());
        let execution = System::default().execute(&shell(&script), None).unwrap();
        assert_eq!(execution.code, Some(0));
        assert!(
            gone(written_pid(&file)),
            "a leftover process was not stopped"
        );
    }

    #[test]
    fn a_service_is_running_until_it_is_dropped_and_then_it_and_its_children_are_gone() {
        let dir = scratch("service");
        let (own, child) = (dir.join("own"), dir.join("child"));
        let script = format!(
            "sleep 30 & echo $! > {}; echo $$ > {}; wait",
            child.display(),
            own.display()
        );
        let mut service = System::default().start(&shell(&script)).unwrap();
        let (own, child) = (written_pid(&own), written_pid(&child));
        assert_eq!(service.state().unwrap(), ServiceState::Running);
        assert!(alive(own) && alive(child));
        assert_eq!(
            service.pid(),
            Some(own as u32),
            "the pid is the service's own process"
        );
        drop(service);
        assert!(gone(own), "the service outlived its handle");
        assert!(gone(child), "the service's child outlived its handle");
    }

    /// Standard error appended to the caller's file (ADR execution-and-measurement): written as the
    /// program writes it,
    /// after what the file held, and its tail read from there. A file that was not there is made
    /// owner-only.
    #[test]
    fn a_service_appends_its_standard_error_to_the_callers_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("append");
        let log = dir.join("server.log");
        std::fs::write(&log, "the caller's first line\n").unwrap();
        let start =
            shell("echo started >&2; sleep 30").stderr(poet_proc::Stderr::Append(log.clone()));
        let mut service = System::default().start(&start).unwrap();
        let mut seen = String::new();
        for _ in 0..200 {
            seen = std::fs::read_to_string(&log).unwrap();
            if seen.contains("started") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            seen, "the caller's first line\nstarted\n",
            "written as it runs"
        );
        assert!(String::from_utf8_lossy(&service.tail().unwrap()).ends_with("started\n"));
        service.stop().unwrap();
        let made = dir.join("made.log");
        let mut quick = System::default()
            .start(&shell("echo x >&2").stderr(poet_proc::Stderr::Append(made.clone())))
            .unwrap();
        quick.stop().unwrap();
        let mode = std::fs::metadata(&made).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn a_stopped_service_has_no_pid() {
        let mut service = System::default().start(&shell("sleep 30")).unwrap();
        assert!(service.pid().is_some());
        service.stop().unwrap();
        assert_eq!(service.pid(), None);
    }

    /// Starts a service that keeps `megabytes` MiB of text in memory, and waits until it has.
    fn holding(name: &str, megabytes: u64) -> Box<dyn Service> {
        let file = scratch(name).join("allocated");
        let start = allocating(
            megabytes,
            &format!("touch {}; while :; do sleep 1; done", file.display()),
        );
        let service = System::default().start(&start).unwrap();
        for _ in 0..1000 {
            if file.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(file.exists(), "the service did not allocate in time");
        service
    }

    #[test]
    fn a_running_service_reports_at_least_the_memory_it_holds_now() {
        let mut service = holding("service-memory-now", 40);
        let reading = service.memory().unwrap().expect("it runs");
        assert!(
            reading.resident >= 40 << 20,
            "{} bytes for a 40 MiB string",
            reading.resident
        );
        #[cfg(target_os = "macos")]
        assert!(
            reading.footprint.is_some_and(|bytes| bytes >= 40 << 20),
            "{reading:?}"
        );
        #[cfg(not(target_os = "macos"))]
        assert_eq!(reading.footprint, None);
    }

    #[test]
    fn a_stopped_service_reports_at_least_the_memory_it_allocated() {
        let mut service = holding("service-memory", 40);
        let stopped = service.stop().expect("the service stops");
        let peak = stopped.peak_memory.expect("Unix always gives the peak");
        assert!(peak >= 40 << 20, "{peak} bytes for a 40 MiB string");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_stopped_service_reports_at_least_the_footprint_it_allocated() {
        let mut service = holding("service-footprint", 100);
        let stopped = service.stop().expect("the service stops");
        let footprint = stopped.peak_footprint.expect("macOS reads a footprint");
        assert!(
            footprint >= 100 << 20,
            "{footprint} bytes for a 100 MiB string"
        );
        assert!(footprint < 1 << 34, "{footprint} is not a byte count");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_service_that_ended_before_it_was_stopped_still_reports_its_footprint() {
        let mut service = System::default().start(&shell("exit 0")).unwrap();
        for _ in 0..400 {
            if service.state().unwrap() != ServiceState::Running {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let stopped = service.stop().expect("an ended service stops");
        assert!(stopped.peak_footprint.is_some_and(|bytes| bytes > 0));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_service_has_no_footprint_off_macos() {
        let mut service = holding("service-no-footprint", 1);
        assert_eq!(service.stop().unwrap().peak_footprint, None);
    }

    #[test]
    fn a_service_that_ended_before_it_was_stopped_still_reports_its_memory() {
        let mut service = System::default().start(&shell("exit 3")).unwrap();
        for _ in 0..400 {
            if service.state().unwrap() != ServiceState::Running {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let stopped = service.stop().expect("an ended service stops");
        assert!(
            stopped.peak_memory.is_some_and(|peak| peak > 0),
            "a process always uses some memory, and Unix gives its peak"
        );
    }

    #[test]
    fn a_service_that_ignores_the_request_to_end_is_killed_after_the_grace_time() {
        let file = scratch("stubborn").join("pid");
        let script = format!(
            "trap '' TERM; echo $$ > {}; while :; do sleep 1; done",
            file.display()
        );
        let start = shell(&script).grace(Duration::from_secs(1));
        let service = System::default().start(&start).unwrap();
        let pid = written_pid(&file);
        let started = Instant::now();
        drop(service);
        assert!(
            started.elapsed() >= Duration::from_millis(900),
            "killed before the grace time"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the kill did not hold"
        );
        assert!(gone(pid));
    }

    /// The two ways a command's wait runs (ADR execution-and-measurement): on the child's exit, and
    /// the polling
    /// fallback of a system that cannot wait on one. Each gets its own interruption flag.
    fn waits() -> [(&'static str, System, Arc<AtomicBool>); 2] {
        let (a, b) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        [
            ("on the exit", System::new(a.clone()), a),
            ("polling", System::new(b.clone()).without_exit_wait(), b),
        ]
    }

    #[test]
    fn a_command_that_ends_at_once_is_seen_at_once_whatever_the_period_of_the_wait() {
        // A wait that slept on its timer would take 10 s.
        let system = System::default().with_poll(Duration::from_secs(10));
        let began = Instant::now();
        let execution = system.execute(&shell("exit 3"), None).unwrap();
        assert_eq!(execution.code, Some(3));
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
        assert!(
            execution.elapsed < Duration::from_secs(5),
            "{:?}",
            execution.elapsed
        );
    }

    #[test]
    fn the_time_of_a_short_command_is_not_a_multiple_of_the_period_of_the_wait() {
        // With a period of 10 s, a command of a few milliseconds is not timed at 10 s. The bound
        // is half the period, so a machine under load cannot fail it, and a wait that polled would.
        let system = System::default().with_poll(Duration::from_secs(10));
        for _ in 0..3 {
            let execution = system.execute(&shell("exit 0"), None).unwrap();
            assert!(
                execution.elapsed < Duration::from_secs(5),
                "{:?}",
                execution.elapsed
            );
        }
    }

    #[test]
    fn a_command_killed_by_a_signal_is_seen_at_once_with_no_exit_code() {
        for (how, system, _) in waits() {
            let execution = system.execute(&shell("kill -KILL $$"), None).unwrap();
            assert_eq!(execution.code, None, "{how}");
            assert!(!execution.timed_out, "{how}");
        }
    }

    #[test]
    fn the_limit_ends_a_command_that_does_not_end_on_its_own_in_both_waits() {
        for (how, system, _) in waits() {
            let execution = system
                .execute(&shell("sleep 30"), Some(Duration::from_millis(100)))
                .unwrap();
            assert!(execution.timed_out, "{how}");
            assert!(execution.elapsed < Duration::from_secs(10), "{how}");
        }
    }

    #[test]
    fn a_streamed_command_hands_every_byte_in_both_waits() {
        for (how, system, _) in waits() {
            let mut handed = Vec::new();
            let execution = system
                .execute_streaming(
                    &shell("echo one; sleep 0.05; echo two"),
                    None,
                    &mut |bytes| handed.extend_from_slice(bytes),
                )
                .unwrap();
            assert_eq!(execution.code, Some(0), "{how}");
            assert_eq!(handed, b"one\ntwo\n", "{how}");
        }
    }

    #[test]
    fn an_interruption_ends_a_command_in_both_waits() {
        for (how, system, flag) in waits() {
            let setter = flag.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                setter.store(true, Ordering::SeqCst);
            });
            let error = system.execute(&shell("sleep 30"), None).unwrap_err();
            assert!(matches!(error, Error::Interrupted), "{how}: {error:?}");
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn detached_descendant() {
        let Some(file) = std::env::var_os("POET_PROC_DETACHED_FILE") else {
            return;
        };
        // SAFETY: this test runs in a child started just for this session.
        assert!(unsafe { libc::setsid() } > 0);
        // SAFETY: only this fixture ignores the graceful stop, forcing escalation.
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
        let allocation = vec![1u8; 12 << 20];
        std::fs::write(file, std::process::id().to_string()).unwrap();
        thread::sleep(Duration::from_secs(8));
        std::hint::black_box(allocation);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn new_session(file: &Path) -> Start {
        Start::new("sh")
            .args([
                "-c",
                r#""$1" --exact processes::detached_descendant & wait"#,
                "sh",
            ])
            .arg(std::env::current_exe().unwrap())
            .env("POET_PROC_DETACHED_FILE", file)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn service_stop_escalates_for_a_new_session() {
        let file = scratch("service-session").join("pid");
        let mut service = System::default()
            .start(&new_session(&file).grace(Duration::from_millis(100)))
            .unwrap();
        let pid = written_pid(&file);
        let report = service.stop_with_memory().unwrap();
        assert_eq!(report, service.stop_with_memory().unwrap());
        #[cfg(target_os = "linux")]
        match report.1 {
            Some(poet_proc::TreeMemory::Cgroup(bytes)) => {
                assert!(bytes >= 12 << 20);
                assert!(std::env::var_os("POET_PROC_EXPECT_SUM").is_none());
            }
            Some(poet_proc::TreeMemory::ResidentSum(bytes)) => {
                assert_eq!(Some(bytes), report.0.group_peak_memory);
                assert!(std::env::var_os("POET_PROC_EXPECT_CGROUP").is_none());
            }
            other => panic!("missing tree memory: {other:?}"),
        }
        assert!(gone(pid));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn cancellation_reaches_a_new_session_only_below_the_command() {
        let file = scratch("new-session").join("pid");
        let start = new_session(&file);
        let mut control = std::process::Command::new("sleep")
            .arg("15")
            .spawn()
            .unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let setter = flag.clone();
        let ready = thread::spawn(move || {
            let pid = written_pid(&file);
            setter.store(true, Ordering::SeqCst);
            pid
        });
        let result = System::new(flag).execute(&start, Some(Duration::from_secs(6)));
        let survived = control.try_wait().unwrap().is_none();
        let _ = control.kill();
        control.wait().unwrap();
        assert!(survived);
        assert!(matches!(result, Err(Error::Interrupted)), "{result:?}");
        assert!(
            gone(ready.join().unwrap()),
            "detached child survived cancellation"
        );
    }

    #[test]
    fn an_interruption_stops_what_the_command_started() {
        let file = scratch("interrupt").join("pid");
        let script = format!("echo $$ > {}; sleep 30", file.display());
        let flag = Arc::new(AtomicBool::new(false));
        let setter = flag.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            setter.store(true, Ordering::SeqCst);
        });
        let error = System::new(flag)
            .execute(&shell(&script), None)
            .unwrap_err();
        assert!(matches!(error, Error::Interrupted), "{error:?}");
        assert!(
            gone(written_pid(&file)),
            "the command outlived the interruption"
        );
    }

    #[test]
    fn an_interrupted_streamed_command_has_handed_what_it_wrote() {
        let flag = Arc::new(AtomicBool::new(false));
        let setter = flag.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            setter.store(true, Ordering::SeqCst);
        });
        let mut handed = Vec::new();
        let error = System::new(flag)
            .execute_streaming(&shell("echo one; echo two; sleep 30"), None, &mut |bytes| {
                handed.extend_from_slice(bytes)
            })
            .unwrap_err();
        assert!(matches!(error, Error::Interrupted), "{error:?}");
        assert_eq!(handed, b"one\ntwo\n");
    }

    #[test]
    fn a_streamed_command_hands_its_lines_while_it_runs() {
        // The command waits for a file that the caller makes only after it has seen the first line.
        let go = scratch("streamed").join("go");
        let script = format!(
            "echo first; while [ ! -e {} ]; do sleep 0.01; done; echo second",
            go.display()
        );
        let mut handed = Vec::new();
        let execution = System::default()
            .execute_streaming(
                &shell(&script),
                Some(Duration::from_secs(20)),
                &mut |bytes| {
                    handed.extend_from_slice(bytes);
                    if handed.starts_with(b"first\n") && !go.exists() {
                        std::fs::write(&go, b"").unwrap();
                    }
                },
            )
            .expect("it starts");
        assert_eq!(execution.code, Some(0), "{execution:?}");
        assert_eq!(handed, b"first\nsecond\n");
    }

    #[test]
    fn a_program_that_is_not_executable_may_not_run() {
        let file = scratch("not-executable").join("script");
        std::fs::write(&file, "#!/bin/sh\nexit 0\n").unwrap();
        let error = System::default()
            .execute(&Start::new(&file), None)
            .unwrap_err();
        assert!(
            matches!(
                error,
                Error::NotStarted {
                    reason: poet_proc::NotStarted::NotAllowed,
                    ..
                }
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_command_runs_in_the_folder_it_is_given() {
        let dir = std::fs::canonicalize(scratch("folder")).unwrap();
        let execution = System::default()
            .execute(&Start::new("pwd").dir(&dir), None)
            .unwrap();
        let printed = String::from_utf8_lossy(&execution.stdout);
        assert_eq!(Path::new(printed.trim()), dir);
    }

    #[test]
    fn the_environment_is_inherited_changed_or_cleared() {
        let print = || shell("printf '%s|%s' \"${POET_PROC_SET:-}\" \"${HOME:-}\"");
        let run = |start: Start| {
            let execution = System::default().execute(&start, None).unwrap();
            String::from_utf8_lossy(&execution.stdout).into_owned()
        };
        let home = std::env::var("HOME").unwrap_or_default();
        assert_eq!(run(print()), format!("|{home}"));
        assert_eq!(
            run(print().env("POET_PROC_SET", "1").remove_env("HOME")),
            "1|"
        );
        assert_eq!(run(print().clear_env().env("POET_PROC_SET", "2")), "2|");
    }

    #[test]
    fn standard_output_can_go_to_the_callers() {
        let execution = System::default()
            .execute(&shell("printf hidden").stdout(Stdout::Inherit), None)
            .unwrap();
        assert!(
            execution.stdout.is_empty(),
            "it went to the caller's output"
        );
    }

    #[test]
    fn a_tail_keeps_only_the_end_of_a_long_output() {
        let start = shell("head -c 200000 /dev/zero | tr '\\0' a >&2; printf END >&2")
            .stderr(poet_proc::Stderr::Tail);
        let execution = System::default().execute(&start, None).unwrap();
        assert_eq!(execution.stderr_tail.len(), poet_proc::TAIL_BYTES);
        assert!(execution.stderr_tail.ends_with(b"END"));
    }
}
