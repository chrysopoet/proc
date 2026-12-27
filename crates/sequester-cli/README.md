# sequester-cli

The `sequester` command. It parses arguments, calls the library crates and prints the answer; every decision is theirs ([ADR s4fz](../../docs/adr/2026-12-07-145946-s4fz-sequester-the-process-supervisor.md)). It follows the project's command-line rules: `--json`, one-line errors with a stable code, `schema`.

Successful service reports include `tree_memory` with `bytes` and `source`,
or null when no reading is available. The [process adapter](../sequester-process/README.md)
explains the Linux cgroup charge and the two process sums. Compare readings
from the same source. The older group fields still report sums.

## Commands

| Command | Does |
|---|---|
| `sequester run [--timeout D] -- PROGRAM...` | Runs a program to its end, or to its limit, and reports its exit, time and peak memory |
| `sequester run --ready PROBE [--timeout D] -- PROGRAM...` | Runs a server: says when it is ready, watches it until it ends, the limit or Ctrl-C, stops it, and reports what it and its group used |
| `sequester with --ready PROBE [--timeout D] -- SERVER... -- COMMAND...` | Keeps a server for as long as a command runs against it, then stops it, and reports both |
| `sequester schema` | Prints the JSON Schema of every `--json` output, of the probe, and every error code |

`sequester --help` and the help of each command give every flag; `sequester schema` gives every shape and code. A program's own exit code is in the report: a program that ran is exit 0.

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
