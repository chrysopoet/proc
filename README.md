# sequester

Cross-platform process-tree supervisor and physical memory footprint measurement. Starts a program or service, waits for TCP/HTTP readiness, stops the process group at a time limit, and reports exit status, duration and peak memory.

Part of the [chrysopoet](https://github.com/chrysopoet) family.

Stage: incubating.

## Why sequester

- **It stops the process group or job.** On macOS and Linux, cancellation also targets visible descendants of the live root. A process outside the group can escape if it was reparented, hidden or missed by the bounded scan.
- **A host can pass its remaining budget.** Use `System::new(flag).execute_plan(&start, remaining)` to distinguish an exit, cancellation and deadline, even when output is empty.
- **It runs a program with a time limit and reports the result.** The report gives how the program ended, how long it took and its peak memory.
- **It waits for a server to be ready.** Readiness is checked over TCP or plain HTTP, and a command can run against the server until it ends.
- **It can be used from a script or as a library.** Its results can be printed as JSON, and other programs can use its libraries with no command involved.

### How it works

A program is started directly, with its arguments and no shell, in a process group of its own on macOS and Linux, or a job object on Windows. Its output goes to files, not pipes, so a process left holding one cannot block the caller. The [process adapter](crates/sequester-process/README.md) does this on the machine.

The core says what to run and how a wait ends, and knows no system, so a test can replace the program with a [fake that fails on demand](crates/sequester-testkit/README.md). Readiness is checked by a [probe](crates/sequester-probe/README.md) that the caller chooses, with TCP and plain HTTP built in. The [core](crates/sequester/README.md) has the types and the errors.

## Quick start

### Install

You need the Rust toolchain, version 1.89 or later. Works on macOS, Linux and Windows; macOS is the one verified in behaviour.

```sh
git clone https://github.com/chrysopoet/sequester
cd sequester
cargo install --path crates/sequester-cli    # puts `sequester` on your PATH
```

### Use

Time limits take a positive whole number with `ms`, `s`, `m` or `h`. The command refuses a limit that exceeds the system clock's range before starting the program.

Run a program with a time limit, then one that is stopped at its limit.

```sh
sequester run --timeout 10s -- sh -c 'echo hello'
sequester run --json --timeout 1s -- sleep 5
```

```text
hello
sequester: exit code 0, 0.012 s, peak memory 2.4 MiB
sequester: stopped at its time limit of 1.000 s, 1.001 s, peak memory 1.1 MiB
{
  "elapsed_ms": 1001.391167,
  "exit_code": null,
  "peak_memory_bytes": 1146880,
  "phase": "command",
  "reason": "timed_out",
  "timed_out": true,
  "tree_peak_footprint_bytes": 1163504
}
```

A server is watched with `run --ready`, and kept for as long as a command runs with `with`. `sequester --help` shows both.

### Automate a run

Check the supervisor exit status first. Exit 0 means a report is available. For child success require `reason == "exited"` and `exit_code == 0` (under `command` for `with`). For example, `sequester --json run -- sh -c 'exit 3'` reports child code 3 with supervisor status 0. On Unix `sh -c 'kill -TERM $$'` as the child reports `signal`. A deadline reports `timed_out`.

Exit 1 means supervision or delivery failed, 2 means invalid input, 3 means the service never became ready, 130 means interruption and 141 means a broken output pipe. For example, `sequester --json run -- missing-program` reports `program_not_found`. On Ctrl-C after readiness, `run --ready` emits the usage report with reason `interrupted`. During startup check the error's `phase` and `reason` on stderr. A teardown failure has phase `teardown`.

| Mode | Child stdout in text mode | Child stdout with `--json` | Child stderr |
| --- | --- | --- | --- |
| `run` | Inherited | Captured then copied to stderr | Inherited |
| `run --ready` | Inherited | Discarded | Inherited |
| `with` server | Discarded | Discarded | Captured tail on readiness failure |
| `with` command | Inherited | Captured then copied to stderr | Inherited |

JSON results occupy stdout. Text reports and readiness progress go to stderr. Treat that stream as bytes. A failed copy can leave valid JSON on stdout and still give a nonzero supervisor exit.

In `with --ready tcp:8080 -- server -- client --json --`, the first separator begins the server, the second begins the command, and the final two tokens belong to the client. To pass a literal separator to the server use `with --ready tcp:8080 --server-argc 3 -- server -- 'two words' -- client`. The count includes the executable. No shell is added.

`ready_after_ms` and `remaining_ms` share one deadline from server start. The latter is null without a limit. A probe that finishes too late cannot start the command. A readiness error gives elapsed time before cleanup. See [the process examples](crates/sequester-cli/tests/cli.rs) and [controlled deadline tests](crates/sequester/src/ready.rs).

## Explore further

- **Commands and formats:** `sequester --help` lists the commands, and `sequester schema` prints every `--json` output and every error code.
- **Decisions:** the design is in [`docs/adr/`](docs/adr/), starting with [ADR s4fz](docs/adr/2026-12-07-145946-s4fz-sequester-the-process-supervisor.md).
- **Parts:** each crate in [`crates/`](crates/) has its own README: [`sequester`](crates/sequester/README.md), [`sequester-process`](crates/sequester-process/README.md), [`sequester-probe`](crates/sequester-probe/README.md), [`sequester-testkit`](crates/sequester-testkit/README.md), [`sequester-cli`](crates/sequester-cli/README.md), [`sequester-consumer`](crates/sequester-consumer/README.md).

## License

Dual-licensed under MIT or Apache-2.0. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
