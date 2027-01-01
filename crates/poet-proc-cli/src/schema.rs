//! The JSON Schema of every `--json` output, and of what the commands read, as `poet-proc schema`
//! prints them. They are written here, next to the printers in `output.rs`, and the tests check real
//! output against them. The pattern of a probe is the probe crate's, the one its parser matches.

use serde_json::{json, Value as Json};

use crate::error::CODES;

/// What a stopped service used, as `run --ready` and `with` report it.
fn stopped_properties() -> Json {
    json!({
        "tree_memory": {
            "type": ["object", "null"], "additionalProperties": false,
            "required": ["source", "bytes"],
            "properties": {
                "source": {"enum": ["cgroup_v2", "resident_sum", "footprint_sum"]},
                "bytes": {"type": "integer", "minimum": 0}
            }
        },
        "peak_memory_bytes": { "type": ["integer", "null"], "minimum": 0, "description": "The largest resident memory of the program's own process, in bytes. Null when the system no longer gives it once the program has ended, as Wine may on Windows." },
        "peak_footprint_bytes": { "type": ["integer", "null"], "minimum": 0, "description": "macOS: the lifetime peak physical footprint of the program's own process, which counts the GPU memory it held. Null elsewhere." },
        "group_peak_memory_bytes": { "type": ["integer", "null"], "minimum": 0, "description": "Linux and Windows: the sum of the lifetime peak resident memory of every process of the program's group that ran when it was stopped. Each peak is exact; their sum is an upper bound of the group's. Null on macOS." },
        "group_peak_footprint_bytes": { "type": ["integer", "null"], "minimum": 0, "description": "macOS: the sum of the lifetime peak physical footprints of every process of the group that ran when it was stopped. Null elsewhere." },
        "group_unread": { "type": "integer", "minimum": 0, "description": "How many processes of the group could not be read, and are left out of the sums." },
    })
}

const STOPPED_REQUIRED: [&str; 6] = [
    "peak_memory_bytes",
    "peak_footprint_bytes",
    "group_peak_memory_bytes",
    "group_peak_footprint_bytes",
    "group_unread",
    "tree_memory",
];

/// The whole document: what the commands read, the shared definitions, and one schema per output.
pub fn document() -> Json {
    let mut run_ready = stopped_properties();
    let extra = json!({
        "ready_after_ms": { "type": "number", "minimum": 0, "description": "When the probe first said the program was ready, from its start, in milliseconds." },
        "end": { "enum": ["exited", "timed_out", "interrupted"], "description": "Why the watch ended: the program exited by itself, --timeout passed, or Ctrl-C (exit code 130). In the last two it was stopped." },
        "exit_code": { "type": ["integer", "null"], "description": "The exit code when it exited by itself; null when a signal ended it or it was stopped." },
        "elapsed_ms": { "type": "number", "minimum": 0, "description": "The time from its start until it was stopped, in milliseconds." },
    });
    for (key, value) in extra.as_object().expect("an object") {
        run_ready[key] = value.clone();
    }
    let mut run_ready_required: Vec<&str> = STOPPED_REQUIRED.to_vec();
    run_ready_required.extend(["ready_after_ms", "end", "exit_code", "elapsed_ms"]);
    let mut document = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "poet-proc JSON interface",
        "description": "Every --json output of poet-proc, and what its commands read. `run` and `with` start the programs given after --, with no shell: a program may print anything, and with --json its standard output goes to poet-proc's standard error. `with` takes a server, then --, then a command. `--ready` takes a probe (input.ready_probe). A non-zero exit code of a program is in its report, not in poet-proc's exit code.",
        "input": {
            "ready_probe": {
                "type": "string",
                "pattern": poet_proc_probe::PATTERN,
                "description": "The text of --ready: tcp:PORT or tcp:HOST:PORT, ready when a connection opens (the host is 127.0.0.1 unless named); or http://HOST[:PORT][/PATH], ready when a GET of the path is answered with a 2xx status (the port is 80 unless named). An IPv6 host is in brackets. Printable ASCII only."
            },
        },
        "$defs": {
            "error": { "type": "object", "required": ["error"], "additionalProperties": false,
                "properties": { "error": { "type": "object", "required": ["code", "message"], "additionalProperties": false,
                    "properties": {
                        "code": { "enum": CODES, "description": "Stable. Scripts match this, never the message. Exit codes: usage and probe_invalid 2; program_not_found, program_not_allowed, program_not_started and machine 1; not_ready 3; interrupted 130." },
                        "message": { "type": "string", "description": "For people; its wording may change." },
                    } } } },
            "execution": { "type": "object", "required": ["exit_code", "timed_out", "elapsed_ms", "peak_memory_bytes", "tree_peak_footprint_bytes"], "additionalProperties": false,
                "properties": {
                    "exit_code": { "type": ["integer", "null"], "description": "The program's exit code; null when a signal or the time limit ended it." },
                    "timed_out": { "type": "boolean", "description": "Whether the time limit was reached, and the program and everything it started were stopped." },
                    "elapsed_ms": { "type": "number", "minimum": 0, "description": "The time from starting the program until it ended, in milliseconds." },
                    "peak_memory_bytes": { "type": ["integer", "null"], "minimum": 0, "description": "The largest resident memory of the program's own process, in bytes, or null when the system no longer gives it once the program has ended, as Wine may on Windows. On macOS it is the largest of the program and the processes it waited for, at their own peaks, as the kernel reports them (ADR execution-and-measurement)." },
                    "tree_peak_footprint_bytes": { "type": ["integer", "null"], "minimum": 0, "description": "macOS only: the largest, over samples taken every 5 ms while the program ran, of the physical footprint of the program's process and of every process below it by parent id, in bytes. A lower bound (ADR execution-and-measurement); null on other systems." },
                } },
            "stopped": { "type": "object", "required": STOPPED_REQUIRED, "additionalProperties": false, "properties": stopped_properties() },
        },
        "outputs": {
            "run": { "$ref": "#/$defs/execution", "description": "`run` without --ready: how the program ended." },
            "run_ready": { "type": "object", "required": run_ready_required, "additionalProperties": false,
                "description": "`run --ready`: when the program was ready, why the watch ended, and what it and its group used. A program that is never ready is the error not_ready.",
                "properties": run_ready },
            "with": { "type": "object", "required": ["ready_after_ms", "command", "server"], "additionalProperties": false,
                "description": "`with`: when the server was ready, how the command ended, and what the server used. A server that is never ready is the error not_ready, and the command does not run.",
                "properties": {
                    "ready_after_ms": { "type": "number", "minimum": 0, "description": "When the probe first said the server was ready, from its start, in milliseconds." },
                    "command": { "$ref": "#/$defs/execution" },
                    "server": { "$ref": "#/$defs/stopped" },
                } },
            "error": { "$ref": "#/$defs/error" },
        },
    });
    for path in [
        "/$defs/execution",
        "/outputs/run_ready",
        "/outputs/with",
        "/$defs/error/properties/error",
    ] {
        let shape = document.pointer_mut(path).expect("known report shape");
        let error = path.ends_with("/error");
        let properties = &mut shape["properties"];
        properties["phase"] =
            json!({"enum":["input","start","readiness","service","command","teardown","delivery"]});
        properties["reason"] = if error {
            json!({"type":"string"})
        } else {
            json!({"enum":["exited","signal","timed_out","interrupted"]})
        };
        if error {
            properties["elapsed_ms"] = json!({"type":"number","minimum":0});
            properties["exit_code"] = json!({"type":["integer","null"]});
        }
        if !path.ends_with("/execution") {
            properties["remaining_ms"] = json!({"type":["number","null"],"minimum":0,"description":"Time left at readiness or command launch, null without a deadline."});
        }
        let required = shape["required"].as_array_mut().expect("required fields");
        required.extend([json!("phase"), json!("reason")]);
        if path.starts_with("/outputs/") {
            required.push(json!("remaining_ms"));
        }
    }
    document
}
