# Chrysopoet Proc (`poet-proc`)

<img src="docs/emblem.svg" width="84" align="right" alt="Chrysopoet Proc emblem">

Cross-platform process-tree supervisor and physical memory footprint measurement. Starts a program or service, waits for TCP/HTTP readiness, stops the process group at a time limit, and reports exit status, duration, and peak memory.

Track: Foundation crate (Rust library & CLI). Looking for ready-to-use local AI tools? Start with [chrysopoet/poet](https://github.com/chrysopoet/poet) (`brew install chrysopoet/tap/poet`).

Stage: public.

## Why poet-proc

- **It stops the process group or job.** On macOS and Linux, cancellation also targets visible descendants of the live root.
- **A host can pass its remaining budget.** `System::new(flag).execute_plan(&start, remaining)` distinguishes exit, cancellation, and deadline even when output is empty.
- **It runs a program with a time limit and reports the result.** Reports exit status, elapsed duration, and peak memory.
- **It waits for a server to be ready.** Checks TCP or plain HTTP readiness and keeps the server alive while a command runs against it.
- **It works from scripts or as a Rust library.** Emits schema-checked JSON and exposes zero-dependency core types for callers.

### How it works

A program starts directly with its arguments and no shell, in its own process group on macOS and Linux or a job object on Windows. Output goes to files rather than pipes so a lingering descendant cannot block the caller; the [process adapter](crates/poet-proc-process/README.md) handles this on the host.

The [core](crates/poet-proc/README.md) defines the `Program` and `Probe` ports with zero dependencies, so tests can substitute a [fake that fails on demand](crates/poet-proc-testkit/README.md) and callers can plug in custom readiness checks alongside the built-in [TCP/HTTP probe](crates/poet-proc-probe/README.md).

## Quick start

### Install

Requires Rust 1.89 or later (macOS, Linux, and Windows; macOS is behavior-verified).

```sh
git clone https://github.com/chrysopoet/proc
cd proc
cargo install --path crates/poet-proc-cli    # puts `poet-proc` on your PATH
```

Or install the umbrella CLI (`brew install chrysopoet/tap/poet`) and invoke it as `poet proc`.

### Use

Run a program with a time limit, then one that stops at its limit (use `poet proc` when running via `poet`):

```sh
poet-proc run --timeout 10s -- sh -c 'echo hello'
poet-proc run --json --timeout 1s -- sleep 5
```

```text
hello
poet-proc: exit code 0, 0.012 s, peak memory 2.4 MiB
poet-proc: stopped at its time limit of 1.000 s, 1.001 s, peak memory 1.1 MiB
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

Watch a server with `poet-proc run --ready PROBE -- SERVER...`, or run a command against a ready server with `poet-proc with --ready PROBE -- SERVER... -- COMMAND...`. Run `poet-proc --help` for all flags.

## Explore further

- **Go further with the CLI:** `poet-proc --help` lists commands, `poet-proc schema` prints every JSON shape and error code, and [`poet-proc-cli`](crates/poet-proc-cli/README.md) covers automation, streams, and exit codes.
- **Go further with the crates:** each crate in [`crates/`](crates/) has its own README — [`poet-proc`](crates/poet-proc/README.md), [`poet-proc-process`](crates/poet-proc-process/README.md), [`poet-proc-probe`](crates/poet-proc-probe/README.md), [`poet-proc-testkit`](crates/poet-proc-testkit/README.md), [`poet-proc-cli`](crates/poet-proc-cli/README.md), and [`poet-proc-consumer`](crates/poet-proc-consumer/README.md).
- **Architecture decisions:** see [`docs/adr/`](docs/adr/), starting with [process supervision](docs/adr/process-supervision.md) and [execution and measurement](docs/adr/execution-and-measurement.md).
- **Ready-to-use local AI tools:** start with [chrysopoet/poet](https://github.com/chrysopoet/poet).

## License

Dual-licensed under MIT or Apache-2.0. See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).
