//! What each command prints: text for people, and JSON for scripts. The JSON shapes are described by
//! `poet-proc schema` (see `schema.rs`), and the tests check real output against them.

use std::time::Duration;

use poet_proc::{End, Execution, Served, ServedWhile, Stopped};
use serde_json::{json, Value as Json};

use crate::error::CliError;

/// A command's answer: text for standard output, an optional report for people on standard error,
/// the JSON that replaces both with `--json`, and whether the user interrupted it.
pub struct Answer {
    pub text: String,
    pub report: Option<String>,
    pub json: Json,
    pub interrupted: bool,
}

pub fn json_text(value: &Json) -> String {
    format!("{}\n", serde_json::to_string(value).unwrap_or_default())
}

pub fn pretty_json_text(value: &Json) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(value).unwrap_or_default()
    )
}

/// A byte count in the largest binary unit that keeps it at one or more.
/// A peak memory in words, or that the system did not give it (ADR execution-and-measurement).
fn peak(count: Option<u64>) -> String {
    count.map_or_else(|| "unknown".to_string(), bytes)
}

fn bytes(count: u64) -> String {
    const UNITS: [&str; 4] = ["bytes", "KiB", "MiB", "GiB"];
    let mut value = count as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{count} bytes")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// How a command ended, in words.
fn ended(execution: &Execution, timeout: Option<Duration>) -> String {
    match (execution.timed_out, execution.code) {
        (true, _) => format!(
            "stopped at its time limit of {:.3} s",
            timeout.unwrap_or_default().as_secs_f64()
        ),
        (false, Some(code)) => format!("exit code {code}"),
        (false, None) => "killed by a signal".to_string(),
    }
}

fn execution_json(execution: &Execution) -> Json {
    json!({
        "phase":"command",
        "reason":reason(execution),
        "exit_code": execution.code,
        "timed_out": execution.timed_out,
        "elapsed_ms": milliseconds(execution.elapsed),
        "peak_memory_bytes": execution.peak_memory,
        "tree_peak_footprint_bytes": execution.tree_peak_footprint,
    })
}

fn reason(execution: &Execution) -> &'static str {
    if execution.timed_out {
        "timed_out"
    } else if execution.code.is_none() {
        "signal"
    } else {
        "exited"
    }
}

/// What a stopped service used, as JSON.
fn stopped_json(stopped: &Stopped) -> serde_json::Map<String, Json> {
    let value = json!({
        "peak_memory_bytes": stopped.peak_memory,
        "peak_footprint_bytes": stopped.peak_footprint,
        "group_peak_memory_bytes": stopped.group_peak_memory,
        "group_peak_footprint_bytes": stopped.group_peak_footprint,
        "group_unread": stopped.group_unread,
    });
    match value {
        Json::Object(map) => map,
        _ => unreachable!("an object"),
    }
}

/// What a stopped service used, in words: its own peak, and its group's when the system gives it.
fn stopped_words(stopped: &Stopped) -> String {
    let own = stopped.peak_footprint.or(stopped.peak_memory);
    let mut words = format!("peak memory {}", peak(own));
    if let Some(group) = stopped.group_peak_footprint.or(stopped.group_peak_memory) {
        words.push_str(&format!(", its group {}", bytes(group)));
    }
    words
}

/// How a program run by `run` ended. The text is a report on standard error: the program's own
/// output is on standard output.
pub fn ran(execution: &Execution, timeout: Option<Duration>) -> Answer {
    Answer {
        text: String::new(),
        report: Some(format!(
            "poet-proc: {}, {:.3} s, peak memory {}\n",
            ended(execution, timeout),
            execution.elapsed.as_secs_f64(),
            peak(execution.peak_memory)
        )),
        json: execution_json(execution),
        interrupted: false,
    }
}

fn usage(
    stopped: &Stopped,
    tree: Option<poet_proc::TreeMemory>,
) -> (serde_json::Map<String, Json>, String) {
    use poet_proc::TreeMemory;
    let mut report = stopped_json(stopped);
    let mut words = stopped_words(stopped);
    let reading = tree.map(|reading| {
        let (source, value) = match reading {
            TreeMemory::Cgroup(value) => ("cgroup_v2", value),
            TreeMemory::ResidentSum(value) => ("resident_sum", value),
            TreeMemory::FootprintSum(value) => ("footprint_sum", value),
        };
        words.push_str(&format!(", tree {source} {}", bytes(value)));
        json!({"source": source, "bytes": value})
    });
    report.insert("tree_memory".into(), json!(reading));
    (report, words)
}

/// How a server run by `run --ready` ended, or the error of one that was never ready.
pub fn served(served: Served, timeout: Option<Duration>) -> Result<Answer, CliError> {
    let (ready_after, end, elapsed, stopped, tree_memory) = match served {
        Served::Ran {
            ready_after,
            end,
            elapsed,
            stopped,
            tree_memory,
        } => (ready_after, end, elapsed, stopped, tree_memory),
        Served::NotReady(unready) => {
            return Err(CliError::NotReady {
                unready: Box::new(unready),
                limit: timeout,
            })
        }
    };
    let (end_name, exit_code, words) = match end {
        End::Exited(Some(code)) => ("exited", Some(code), format!("exit code {code}")),
        End::Exited(None) => ("exited", None, "killed by a signal".to_string()),
        End::TimedOut => (
            "timed_out",
            None,
            format!(
                "stopped at its time limit of {:.3} s",
                timeout.unwrap_or_default().as_secs_f64()
            ),
        ),
        End::Interrupted => ("interrupted", None, "stopped on Ctrl-C".to_string()),
    };
    let (mut json, memory) = usage(&stopped, tree_memory);
    json.insert("ready_after_ms".into(), json!(milliseconds(ready_after)));
    json.insert("end".into(), json!(end_name));
    json.insert("phase".into(), json!("service"));
    json.insert(
        "reason".into(),
        json!(if end == End::Exited(None) {
            "signal"
        } else {
            end_name
        }),
    );
    json.insert(
        "remaining_ms".into(),
        json!(timeout.map(|limit| milliseconds(limit.saturating_sub(ready_after)))),
    );
    json.insert("exit_code".into(), json!(exit_code));
    json.insert("elapsed_ms".into(), json!(milliseconds(elapsed)));
    Ok(Answer {
        text: String::new(),
        report: Some(format!(
            "poet-proc: {words}, {:.3} s, {}\n",
            elapsed.as_secs_f64(),
            memory
        )),
        json: Json::Object(json),
        interrupted: end == End::Interrupted,
    })
}

/// How `with` ended: the command, and the server it ran against, or the error of a server that was
/// never ready.
pub fn served_while(served: ServedWhile, timeout: Option<Duration>) -> Result<Answer, CliError> {
    let (ready_after, command, command_limit, stopped, tree_memory) = match served {
        ServedWhile::Ran {
            ready_after,
            command,
            command_limit,
            stopped,
            tree_memory,
        } => (ready_after, command, command_limit, stopped, tree_memory),
        ServedWhile::NotReady(unready) => {
            return Err(CliError::NotReady {
                unready: Box::new(unready),
                limit: timeout,
            })
        }
    };
    let (server, memory) = usage(&stopped, tree_memory);
    Ok(Answer {
        text: String::new(),
        report: Some(format!(
            "poet-proc: the command: {}, {:.3} s, peak memory {}; the server: {}\n",
            ended(&command, command_limit),
            command.elapsed.as_secs_f64(),
            peak(command.peak_memory),
            memory
        )),
        json: json!({
            "ready_after_ms": milliseconds(ready_after),
            "remaining_ms":command_limit.map(milliseconds),
            "phase":"command",
            "reason":reason(&command),
            "command": execution_json(&command),
            "server": Json::Object(server),
        }),
        interrupted: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_count_is_shown_in_its_largest_unit() {
        assert_eq!(bytes(512), "512 bytes");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(40 << 20), "40.0 MiB");
        assert_eq!(bytes(3 << 30), "3.0 GiB");
    }

    fn execution(code: Option<i32>, timed_out: bool) -> Execution {
        Execution {
            stdout: Vec::new(),
            stderr_tail: Vec::new(),
            code,
            elapsed: Duration::from_millis(1500),
            timed_out,
            peak_memory: Some(2 << 20),
            tree_peak_footprint: None,
        }
    }

    const STOPPED: Stopped = Stopped {
        peak_memory: Some(1 << 20),
        peak_footprint: None,
        group_peak_memory: Some(3 << 20),
        group_peak_footprint: None,
        group_unread: 0,
    };

    #[test]
    fn the_report_says_how_the_program_ended() {
        let report = |e| ran(&e, Some(Duration::from_secs(2))).report.unwrap();
        assert!(report(execution(Some(3), false)).contains("exit code 3"));
        assert!(report(execution(None, false)).contains("killed by a signal"));
        assert!(report(execution(None, true)).contains("time limit of 2.000 s"));
        assert!(report(execution(Some(0), false)).contains("peak memory 2.0 MiB"));
    }

    #[test]
    fn a_peak_the_system_did_not_give_is_unknown_in_words_and_null_in_json() {
        let unmeasured = Execution {
            peak_memory: None,
            ..execution(Some(0), false)
        };
        let answer = ran(&unmeasured, None);
        assert!(answer.report.unwrap().contains("peak memory unknown"));
        assert!(answer.json["peak_memory_bytes"].is_null());
        let stopped = Stopped {
            peak_memory: None,
            ..STOPPED
        };
        assert!(stopped_words(&stopped).starts_with("peak memory unknown"));
        assert!(stopped_json(&stopped)["peak_memory_bytes"].is_null());
    }

    #[test]
    fn a_server_stopped_on_ctrl_c_is_reported_and_marked_interrupted() {
        let answer = served(
            Served::Ran {
                ready_after: Duration::from_millis(10),
                end: End::Interrupted,
                elapsed: Duration::from_secs(1),
                stopped: STOPPED,
                tree_memory: Some(poet_proc::TreeMemory::Cgroup(9876)),
            },
            None,
        )
        .unwrap_or_else(|_| panic!("an answer"));
        assert!(answer.interrupted);
        assert_eq!(answer.json["tree_memory"]["source"], "cgroup_v2");
        assert_eq!(answer.json["tree_memory"]["bytes"], 9876);
        assert_eq!(answer.json["end"], "interrupted");
        let report = answer.report.unwrap();
        assert!(report.contains("its group 3.0 MiB"), "{report}");
    }

    #[test]
    fn json_text_is_compact_single_line() {
        let value = json!({"end": "exited", "code": 0, "nested": {"bytes": 1024}});
        let compact = json_text(&value);
        assert_eq!(compact.lines().count(), 1);
        assert!(compact.len() < pretty_json_text(&value).len());
    }
}
