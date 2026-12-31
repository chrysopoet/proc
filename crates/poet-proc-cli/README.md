# poet-proc-cli

The `poet-proc` command. It parses arguments, calls the library crates and prints the answer; every decision is theirs ([process-supervision.md](../../docs/adr/process-supervision.md)). It follows the project's command-line rules: `--json`, one-line errors with a stable code, `schema`.

Successful service reports include `tree_memory` with `bytes` and `source`,
or null when no reading is available. The [process adapter](../poet-proc-process/README.md)
explains the Linux cgroup charge and the two process sums. Compare readings
from the same source. The older group fields still report sums.

## Commands

| Command | Does |
|---|---|
| `poet-proc run [--timeout D] -- PROGRAM...` | Runs a program to its end, or to its limit, and reports its exit, time and peak memory |
| `poet-proc run --ready PROBE [--timeout D] -- PROGRAM...` | Runs a server: says when it is ready, watches it until it ends, the limit or Ctrl-C, stops it, and reports what it and its group used |
| `poet-proc with --ready PROBE [--timeout D] -- SERVER... -- COMMAND...` | Keeps a server for as long as a command runs against it, then stops it, and reports both |
| `poet-proc schema` | Prints the JSON Schema of every `--json` output, of the probe, and every error code |

`poet-proc --help` and the help of each command give every flag; `poet-proc schema` gives every shape and code. A program's own exit code is in the report: a program that ran is exit 0.

## Automate a run

Check the supervisor exit status first. Exit 0 means a report is available. For child success require `reason == "exited"` and `exit_code == 0` (under `command` for `with`). For example, `poet-proc --json run -- sh -c 'exit 3'` reports child code 3 with supervisor status 0. On Unix `sh -c 'kill -TERM $$'` as the child reports `signal`. A deadline reports `timed_out`.

| Mode | Child stdout in text mode | Child stdout with `--json` | Child stderr |
| --- | --- | --- | --- |
| `run` | Inherited | Captured then copied to stderr | Inherited |
| `run --ready` | Inherited | Discarded | Inherited |
| `with` server | Discarded | Discarded | Captured tail on readiness failure |
| `with` command | Inherited | Captured then copied to stderr | Inherited |

JSON results occupy stdout. Text reports and readiness progress go to stderr. In `with --ready tcp:8080 -- server -- client --json --`, the first separator begins the server, the second begins the command, and the final two tokens belong to the client. To pass a literal separator to the server use `with --ready tcp:8080 --server-argc 3 -- server -- 'two words' -- client`. The count includes the executable. No shell is added.

`ready_after_ms` and `remaining_ms` share one deadline from server start. The latter is null without a limit. A probe that finishes too late cannot start the command. A readiness error gives elapsed time before cleanup. See [the process examples](tests/cli.rs) and [controlled deadline tests](../poet-proc/src/ready.rs).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Done, whatever the program's own exit code |
| 1 | A program could not be started, or the machine failed |
| 2 | The request was wrong: usage, or a probe that is not one |
| 3 | A server was never ready, and was stopped (`not_ready`) |
| 130 | Interrupted. After `run --ready` was ready, the report is printed first |
| 141 | Output closed |

## Tests

`tests/cli.rs` runs the command end to end and checks every `--json` output and error against the schema, whose whole document is a snapshot (`UPDATE_SNAPSHOTS=1` writes it). `tests/properties.rs` checks that the schema's probe pattern and the parser agree. `tests/architecture.rs` checks the dependencies between the crates, and `tests/documentation.rs` runs the Use example of the main README.
