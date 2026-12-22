# sequester

sequester runs a program and keeps watch over it. It starts the program, waits until a server is ready, and stops it and everything it started at a time limit, then reports how it ended, how long it took and its peak memory.

Part of the [chrysopoet](https://github.com/chrysopoet) family.

Stage: incubating.

## Why sequester

- **It stops everything a program started.** When the program ends or reaches its time limit, every process it started is stopped with it.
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
  "timed_out": true,
  "tree_peak_footprint_bytes": 1163504
}
```

A server is watched with `run --ready`, and kept for as long as a command runs with `with`. `sequester --help` shows both.

## Explore further

- **Commands and formats:** `sequester --help` lists the commands, and `sequester schema` prints every `--json` output and every error code.
- **Decisions:** the design is in [`docs/adr/`](docs/adr/), starting with [ADR s4fz](docs/adr/2026-12-07-145946-s4fz-sequester-the-process-supervisor.md).
- **Parts:** each crate in [`crates/`](crates/) has its own README: [`sequester`](crates/sequester/README.md), [`sequester-process`](crates/sequester-process/README.md), [`sequester-probe`](crates/sequester-probe/README.md), [`sequester-testkit`](crates/sequester-testkit/README.md), [`sequester-cli`](crates/sequester-cli/README.md), [`sequester-consumer`](crates/sequester-consumer/README.md).

## License
