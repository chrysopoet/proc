//! poet-proc used as another product would use it: through its library crates only, never its
//! command. A product measures a command with a time limit, and starts a server, waits until it is
//! ready, watches its memory and its standard error, and stops it.

use std::time::Duration;

use poet_proc::{Program, Start};
use poet_proc_process::System;

#[cfg(unix)]
fn scratch() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("poet-proc-consumer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
fn shell(script: &str) -> Start {
    Start::new("sh").args(["-c", script])
}

#[cfg(windows)]
fn shell(script: &str) -> Start {
    Start::new("cmd").args(["/C", script])
}

/// A peak memory is a figure, never zero. Unix always gives it; Windows may not once the process
/// has ended, as under Wine (ADR execution-and-measurement).
fn assert_a_peak(peak: Option<u64>) {
    assert_ne!(peak, Some(0), "a figure the system cannot give is absent");
    #[cfg(unix)]
    assert!(peak.is_some(), "Unix always gives the peak");
}

#[test]
fn a_command_runs_with_a_time_limit_and_its_output_is_read() {
    let program = System::default();
    let execution = program
        .execute(&shell("echo measured"), Some(Duration::from_secs(20)))
        .unwrap();
    assert_eq!(execution.code, Some(0));
    assert!(String::from_utf8_lossy(&execution.stdout).contains("measured"));
    assert_a_peak(execution.peak_memory);
}

/// A server that says it is starting, then is ready once it has written a file, which the product's
/// own probe looks for.
#[cfg(unix)]
#[test]
fn a_server_is_started_waited_for_watched_and_stopped() {
    use std::time::Instant;

    use poet_proc::{wait_ready, Readiness, Stderr};

    let ready = scratch().join("ready");
    let script = format!(
        "echo starting >&2; sleep 0.2; touch {}; while :; do sleep 1; done",
        ready.display()
    );
    let program = System::default();
    let since = Instant::now();
    let mut server = program.start(&shell(&script).stderr(Stderr::Tail)).unwrap();
    let mut probe = |_: Duration| ready.exists();
    let readiness = wait_ready(
        server.as_mut(),
        &mut probe,
        since,
        Duration::from_secs(20),
        Duration::from_millis(20),
        &|| false,
    )
    .unwrap();
    assert!(
        matches!(readiness, Readiness::Ready { .. }),
        "{readiness:?}"
    );
    let now = server.memory().unwrap().expect("it runs");
    assert!(now.resident > 0);
    assert!(String::from_utf8_lossy(&server.tail().unwrap()).contains("starting"));
    let stopped = server.stop().unwrap();
    assert_a_peak(stopped.peak_memory);
}

/// A server kept for as long as a command runs against it, with the library's own probe: the
/// product gets when it was ready, how the command ended and what the server used, and nothing is
/// left running.
#[cfg(unix)]
#[test]
fn a_command_runs_against_a_server_that_is_kept_until_it_ends() {
    use std::net::TcpListener;

    use poet_proc::{serve_while, ServedWhile, Watch};
    use poet_proc_probe::NetProbe;

    // The product's server listens on this port; the listener stands for it, the program waits.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut probe = NetProbe::parse(&format!("tcp:{port}")).unwrap();
    let mut told = None;
    let served = serve_while(
        &System::default(),
        &shell("while :; do sleep 1; done"),
        &shell("echo against the server"),
        Watch {
            probe: &mut probe,
            limit: Some(Duration::from_secs(20)),
            every: Duration::from_millis(20),
            interrupted: &|| false,
            on_ready: &mut |after| told = Some(after),
        },
    )
    .unwrap();
    match served {
        ServedWhile::Ran {
            ready_after,
            command,
            stopped,
            ..
        } => {
            assert_eq!(told, Some(ready_after));
            assert_eq!(command.code, Some(0));
            assert!(String::from_utf8_lossy(&command.stdout).contains("against the server"));
            assert_a_peak(stopped.peak_memory);
        }
        other => panic!("{other:?}"),
    }
}
