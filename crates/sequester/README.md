# sequester

The core of sequester: the supervisor's types and ports ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)). It depends on nothing, and knows no system. The adapter that starts real processes is [`sequester-process`](../sequester-process/README.md).

## Interface

For callers with group monitoring, `timeline::Lifetime` distinguishes a
cancelled start from a running tree. Hold the permit until `release_at` is
known. Report the last resource sample separately. A parent exit or a quiet
sample cannot establish that the group is empty. The caller must track all
descendants and supply an independent end-of-group observation.

| Item | Is |
|---|---|
| `Start` | What to run: a command line with no shell, its folder, its environment (inherited unless cleared), where its output goes, and the grace time of a stop |
| `Program` | The port: `execute` runs a command to its end, with an optional time limit; `execute_streaming` does the same and hands its standard output to the caller as it is written ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)); `start` starts a service that keeps running |
| `Execution` | How a command ended: exit code, time, whether the limit was reached, standard output, the tail of standard error, peak memory when the system gives it, and on macOS the sampled footprint of its process tree ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)) |
| `Service` | A started service: `state`, `memory` (now), `tail` (of standard error), `stop`, and `pid` while it runs (`None` by default, [ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)). Dropping it stops it |
| `Stopped` | What `stop` returns: the peak memory when the system gives it (and on macOS the peak footprint) of the service's own process, and the sum of the peaks of every process of its group, with how many could not be read ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)) |
| `wait_ready` | Waits until the caller's `Probe` says a service is ready, the service exits, or a limit passes |
| `serve` | Starts a service, waits until it is ready, watches it until it ends, its limit passes or the caller interrupts it, stops it and returns `Served`: when it was ready, why the watch ended (`End`) and what it used, or why it was never ready (`Unready`) ([ADR s4fz](../../docs/adr/2026-12-07-145946-s4fz-sequester-the-process-supervisor.md)) |
| `serve_while` | Starts a service, waits until it is ready, runs a command to its end with what is left of the limit, then stops the service, and returns `ServedWhile` |
| `Watch` | How `serve` and `serve_while` wait and watch: the probe, the limit, the time between checks, the interruption, and a call when the service is ready |
| `Error` | `NoProgram`, `NotStarted` (with a reason: `NotFound`, `NotAllowed`, `Other`), `Interrupted`, `Machine` |

A time limit or a non-zero exit is not an error: it is part of the `Execution`. A memory figure a system cannot give is `None`, never zero.

## Output

| Stream | Default | Other |
|---|---|---|
| Standard output | `Stdout::Keep`: to a file, read when a command ends, or as it is written with `execute_streaming`; a service's is discarded | `Stdout::Inherit`: to the caller's; `Stdout::Discard`: to the null device, nothing kept ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)) |
| Standard error | `Stderr::Inherit`: to the caller's | `Stderr::Tail`: to a file, of which the last `TAIL_BYTES` (64 KiB) are read. `Stderr::Append(path)`: to the end of the caller's file as it is written, its tail read the same way ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)) |

## Example

```rust
use std::time::Duration;
use sequester::{Program, Start};

fn run(program: &dyn Program) -> Result<(), sequester::Error> {
    let execution = program.execute(&Start::new("make").arg("test"), Some(Duration::from_secs(600)))?;
    println!("exit {:?}, peak {:?} bytes", execution.code, execution.peak_memory);
    Ok(())
}
```
