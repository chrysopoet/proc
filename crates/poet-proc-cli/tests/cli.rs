//! The command end to end: its exit codes, its standard output, and every `--json` output and error
//! checked against `poet-proc schema`.

#[cfg(unix)]
use std::net::TcpListener;
use std::process::{Command, Output};

use serde_json::Value as Json;

fn poet_proc(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_poet-proc"))
        .args(args)
        .output()
        .expect("run poet-proc")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn schema() -> Json {
    let output = poet_proc(&["schema"]);
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).expect("the schema is JSON")
}

/// Checks `value` against the output schema `output_name` of the document.
fn assert_matches(output_name: &str, value: &Json) {
    let mut document = schema();
    let mut output = document["outputs"][output_name].take();
    assert!(!output.is_null(), "no output schema {output_name}");
    output["$defs"] = document["$defs"].take();
    output["$schema"] = document["$schema"].take();
    let validator = jsonschema::validator_for(&output).expect("a valid schema");
    let errors: Vec<String> = validator
        .iter_errors(value)
        .map(|e| e.to_string())
        .collect();
    assert!(
        errors.is_empty(),
        "{output_name} does not match: {errors:?}\n{value}"
    );
}

/// The error on standard error, checked against the schema, and its code.
fn json_error(output: &Output, exit: i32) -> String {
    assert_eq!(output.status.code(), Some(exit), "{}", stderr(output));
    let line = stderr(output);
    let last = line.lines().last().expect("an error line");
    let value: Json = serde_json::from_str(last).expect("the error is JSON");
    assert_matches("error", &value);
    value["error"]["code"].as_str().unwrap().to_string()
}

#[cfg(unix)]
fn report(output: &Output) -> Json {
    assert_eq!(output.status.code(), Some(0), "{}", stderr(output));
    serde_json::from_slice(&output.stdout).expect("the report is JSON")
}

#[cfg(unix)]
/// A port of the loopback where nothing listens. Port 1 is privileged, so no test can bind it, and
/// a port that was bound and let go could be handed to a listener of a test running beside it.
fn free_port() -> u16 {
    1
}

#[cfg(unix)]
mod runs {
    use super::*;

    #[test]
    fn a_program_that_fails_is_reported_and_poet_proc_succeeds() {
        let value = report(&poet_proc(&["run", "--json", "--", "sh", "-c", "exit 3"]));
        assert_matches("run", &value);
        assert_eq!(value["exit_code"], 3);
        assert_eq!(value["phase"], "command");
        assert_eq!(value["reason"], "exited");
        assert_eq!(value["timed_out"], false);
    }

    #[test]
    fn a_program_past_its_limit_is_stopped() {
        let value = report(&poet_proc(&[
            "--json",
            "run",
            "--timeout",
            "200ms",
            "--",
            "sleep",
            "30",
        ]));
        assert_matches("run", &value);
        assert_eq!(value["timed_out"], true);
        assert_eq!(value["reason"], "timed_out");
        assert!(value["exit_code"].is_null());
    }

    #[test]
    fn signal_exit_and_binary_output_are_not_supervisor_failures() {
        let output = poet_proc(&[
            "run",
            "--json",
            "--",
            "sh",
            "-c",
            "printf '\\377'; dd if=/dev/zero bs=1024 count=128 2>/dev/null; kill -TERM $$",
        ]);
        let value = report(&output);
        assert_matches("run", &value);
        assert_eq!(value["reason"], "signal");
        assert_eq!(output.stderr.first(), Some(&255));
        assert!(output.stderr.len() > 128 * 1024);
    }

    #[test]
    fn a_closed_forwarding_receiver_preserves_the_report_but_exits_141() {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(env!("CARGO_BIN_EXE_poet-proc"))
            .args(["run", "--json", "--", "sh", "-c", "printf hello"])
            .stderr(writer)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(141));
        let value: Json = serde_json::from_slice(&output.stdout).unwrap();
        assert_matches("run", &value);
        assert_eq!(value["exit_code"], 0);
    }

    #[test]
    fn with_json_the_programs_output_goes_to_standard_error() {
        let output = poet_proc(&["run", "--json", "--", "sh", "-c", "printf hello"]);
        assert_matches("run", &report(&output));
        assert!(stderr(&output).contains("hello"));
        assert!(!stdout(&output).contains("hello"));
    }

    #[test]
    fn without_json_the_programs_output_is_ours_and_the_report_is_on_standard_error() {
        let output = poet_proc(&["run", "--", "sh", "-c", "printf hello"]);
        assert!(output.status.success());
        assert_eq!(stdout(&output), "hello");
        assert!(
            stderr(&output).contains("poet-proc: exit code 0"),
            "{}",
            stderr(&output)
        );
    }

    #[test]
    fn a_missing_program_is_its_own_error() {
        let output = poet_proc(&["run", "--json", "--", "poet-proc-no-such-program-here"]);
        assert_eq!(json_error(&output, 1), "program_not_found");
        let text = poet_proc(&["run", "--", "poet-proc-no-such-program-here"]);
        assert!(
            stderr(&text).starts_with("poet-proc: "),
            "{}",
            stderr(&text)
        );
    }

    #[test]
    fn a_program_that_is_not_executable_is_its_own_error() {
        let dir = std::env::temp_dir().join(format!("poet-proc-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("not-executable");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        let output = poet_proc(&["run", "--json", "--", file.to_str().unwrap()]);
        assert_eq!(json_error(&output, 1), "program_not_allowed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(unix)]
/// A listener on a free port of the loopback, kept by the test, that answers every GET with 200.
/// The supervised program is a plain `sleep`: what the probe sees is the listener, so the tests need
/// nothing that the machine may not have.
fn answering_listener() -> (TcpListener, u16) {
    use std::io::{Read, Write};
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the loopback");
    let port = listener.local_addr().unwrap().port();
    let serving = listener.try_clone().unwrap();
    std::thread::spawn(move || {
        for stream in serving.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        }
    });
    (listener, port)
}

#[cfg(unix)]
mod servers {
    use super::*;

    #[test]
    fn a_server_is_ready_watched_until_its_limit_and_reported() {
        let (_listener, port) = answering_listener();
        let probe = format!("http://127.0.0.1:{port}/health");
        let output = poet_proc(&[
            "--json",
            "run",
            "--ready",
            &probe,
            "--timeout",
            "500ms",
            "--",
            "sleep",
            "30",
        ]);
        let value = report(&output);
        assert_matches("run_ready", &value);
        assert_eq!(value["end"], "timed_out");
        assert_eq!(value["phase"], "service");
        assert!(
            (value["remaining_ms"].as_f64().unwrap() + value["ready_after_ms"].as_f64().unwrap()
                - 500.)
                .abs()
                < 0.01
        );
        assert!(value["ready_after_ms"].as_f64().unwrap() < 500.0);
        assert!(value["elapsed_ms"].as_f64().unwrap() >= 500.0);
        assert!(
            stderr(&output).contains("poet-proc: ready after"),
            "{}",
            stderr(&output)
        );
    }

    #[test]
    fn a_server_that_exits_by_itself_after_it_is_ready_is_reported_with_its_code() {
        let (_listener, port) = answering_listener();
        let probe = format!("tcp:{port}");
        let output = poet_proc(&[
            "--json",
            "run",
            "--ready",
            &probe,
            "--",
            "sh",
            "-c",
            "sleep 0.3; exit 5",
        ]);
        let value = report(&output);
        assert_matches("run_ready", &value);
        assert_eq!(value["end"], "exited");
        assert_eq!(value["reason"], "exited");
        assert_eq!(value["exit_code"], 5);
    }

    #[test]
    fn a_server_that_exits_first_is_not_ready_with_exit_code_3() {
        let probe = format!("tcp:{}", free_port());
        let output = poet_proc(&[
            "--json",
            "run",
            "--ready",
            &probe,
            "--",
            "sh",
            "-c",
            "echo busy >&2; exit 4",
        ]);
        assert_eq!(json_error(&output, 3), "not_ready");
        let value: Json = serde_json::from_str(stderr(&output).lines().last().unwrap()).unwrap();
        assert_eq!(value["error"]["phase"], "readiness");
        assert_eq!(value["error"]["exit_code"], 4);
    }

    #[test]
    fn a_server_never_ready_within_its_limit_is_stopped_and_not_ready() {
        let probe = format!("tcp:{}", free_port());
        let output = poet_proc(&[
            "--json",
            "run",
            "--ready",
            &probe,
            "--timeout",
            "300ms",
            "--",
            "sleep",
            "30",
        ]);
        assert_eq!(json_error(&output, 3), "not_ready");
        assert!(
            stderr(&output).contains("not ready within 0.300 s"),
            "{}",
            stderr(&output)
        );
    }

    #[test]
    fn command_timeout_spends_only_the_remaining_time() {
        let (_listener, port) = answering_listener();
        let probe = format!("http://127.0.0.1:{port}/health");
        let out = poet_proc(&[
            "--json",
            "with",
            "--ready",
            &probe,
            "--timeout",
            "500ms",
            "--",
            "sleep",
            "30",
            "--",
            "sleep",
            "30",
        ]);
        let value = report(&out);
        assert_matches("with", &value);
        assert_eq!(value["reason"], "timed_out");
        assert!(
            value["remaining_ms"].as_f64().unwrap() + value["ready_after_ms"].as_f64().unwrap()
                <= 500.01
        );
    }

    #[test]
    fn a_command_runs_while_the_server_is_kept_and_both_are_reported() {
        let (_listener, port) = answering_listener();
        let probe = format!("http://127.0.0.1:{port}/");
        let output = poet_proc(&[
            "--json",
            "with",
            "--ready",
            &probe,
            "--timeout",
            "20s",
            "--",
            "sleep",
            "30",
            "--",
            "sh",
            "-c",
            "echo answered; exit 6",
        ]);
        let value = report(&output);
        assert_matches("with", &value);
        assert_eq!(value["command"]["exit_code"], 6);
        assert_eq!(value["phase"], "command");
        assert!(value["remaining_ms"].as_f64().unwrap() <= 20000.0);
        // With --json the command's output is on standard error, and the report alone on standard
        // output.
        assert!(stderr(&output).contains("answered"), "{}", stderr(&output));
    }

    #[test]
    fn a_server_that_is_never_ready_runs_no_command() {
        let marker = std::env::temp_dir().join(format!("poet-proc-ran-{}", std::process::id()));
        let probe = format!("tcp:{}", free_port());
        let output = poet_proc(&[
            "--json",
            "with",
            "--ready",
            &probe,
            "--",
            "sh",
            "-c",
            "echo 'port taken' >&2; exit 1",
            "--",
            "touch",
            marker.to_str().unwrap(),
        ]);
        assert_eq!(json_error(&output, 3), "not_ready");
        assert!(
            stderr(&output).contains("port taken"),
            "{}",
            stderr(&output)
        );
        assert!(!marker.exists(), "the command ran");
    }
}

#[test]
fn a_probe_that_is_not_one_is_its_own_error_in_json_too() {
    let output = poet_proc(&["--json", "run", "--ready", "udp:53", "--", "true"]);
    assert_eq!(json_error(&output, 2), "probe_invalid");
    let text = poet_proc(&["run", "--ready", "udp:53", "--", "true"]);
    assert_eq!(text.status.code(), Some(2));
    assert!(
        stderr(&text).starts_with("poet-proc: "),
        "{}",
        stderr(&text)
    );
}

#[test]
fn with_without_its_command_is_a_usage_error() {
    let output = poet_proc(&["--json", "with", "--ready", "tcp:1", "--", "server"]);
    assert_eq!(json_error(&output, 2), "usage");
}

#[test]
fn a_wrong_time_limit_is_a_usage_error_in_json_too() {
    let output = poet_proc(&["--json", "run", "--timeout", "10", "--", "x"]);
    assert_eq!(json_error(&output, 2), "usage");
    let text = poet_proc(&["run", "--timeout", "10", "--", "x"]);
    assert_eq!(text.status.code(), Some(2));
}

#[test]
fn a_run_without_a_program_is_a_usage_error() {
    let output = poet_proc(&["--json", "run"]);
    assert_eq!(json_error(&output, 2), "usage");
}

#[test]
fn help_and_version_go_to_standard_output() {
    for args in [
        &["--help"][..],
        &["--version"],
        &["run", "--help"],
        &["with", "--help"],
    ] {
        let output = poet_proc(args);
        assert!(output.status.success(), "{args:?}");
        assert!(!stdout(&output).is_empty(), "{args:?}");
    }
}

/// The schema lists every error code, and the whole document is kept as a snapshot, so a change to
/// the interface shows in review. Set `UPDATE_SNAPSHOTS=1` to write it after a deliberate change.
#[test]
fn the_schema_lists_every_error_code_and_matches_its_snapshot() {
    let document = schema();
    let codes: Vec<&str> = document["$defs"]["error"]["properties"]["error"]["properties"]["code"]
        ["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|code| code.as_str().unwrap())
        .collect();
    for code in [
        "usage",
        "probe_invalid",
        "program_not_found",
        "program_not_allowed",
        "program_not_started",
        "machine",
        "not_ready",
        "interrupted",
    ] {
        assert!(codes.contains(&code), "{code} is not listed");
    }
    for output in ["run", "run_ready", "with", "error"] {
        assert!(document["outputs"][output].is_object(), "{output}");
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/schema.json");
    let text = format!("{}\n", serde_json::to_string_pretty(&document).unwrap());
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let kept =
        std::fs::read_to_string(&path).expect("the snapshot; write it with UPDATE_SNAPSHOTS=1");
    assert_eq!(
        text, kept,
        "the schema changed; review it, then UPDATE_SNAPSHOTS=1"
    );
}
