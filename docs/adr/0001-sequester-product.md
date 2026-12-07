---
number: 0001
title: "sequester: the process supervisor as a product of its own"
type: decision
status: Approved
date: 2026-12-07
amends: []
needs: []
---
# ADR 0001: sequester: the process supervisor as a product of its own

## Context

A **supervisor** starts a program in its own process group (Unix) or job object (Windows), waits for it with a limit, watches it, and stops it with every process it started. It reports how the program ended, how long it took and its peak memory. For a service that keeps running, it also waits until the service is ready.

Today the supervisor is the core of ampoule: the crates `ampoule` and `ampoule-process`, and the fake program in `ampoule-testkit`. ampoule's ADR 0001 put it there so that other products could use it before the sandbox existed. Since then ampoule has become two sandboxes (a microVM and a native one), a relay, toolchain packs and signed receipts: 22 crates and many ADRs. The supervisor is two of those crates, and it has the opposite profile: small, with no part of the sandbox in it.

What this costs now:

- **A product that needs only supervision is tied to a sandbox.** ledgerbook builds exactly `ampoule` and `ampoule-process`, and, from outside, only `libc` and `tempfile` with what they bring. It shares ampoule's repository, its stage and its version. A git tag covers the whole repository, so a pin follows every change to the sandbox.
- **Publishing is blocked by the wrong thing.** crates.io needs each dependency published first. ampoule's publish criteria include the whole sandbox, so ledgerbook waits for it.
- **The products that start engines need a supervisor, not a sandbox.** firebox, stillhouse and weighhouse will each start, wait for, measure and stop an engine.
- **The names say the wrong thing.** The crate called `ampoule` is not a sandbox, and `ampoule run` runs nothing sandboxed.

ampoule's ADR 0001 rejected "a product of its own for the supervisor" for two reasons: it would need value alone, and a supervisor that restarts, schedules and hot-swaps programs is a daemon no product needs. The second reason still holds and is kept below. The first is checked here by the field check.

### The field

From each tool's documentation and issues, not run here.

| Alternative | Does well | Falls short for this use |
|---|---|---|
| **GNU `timeout`** | Stops the whole process group by default | A child that leaves the group escapes. No group stop with `--foreground`. No memory, no readiness. Differs on macOS and Windows |
| **`hyperfine` 2.0** | Peak memory by default, JSON export | The figure is the largest single process, not the tree. None on Windows. Repeats short commands, does not run services |
| **`systemd-run --wait`** | Exact peak of the whole cgroup, a clean stop | Linux only. The printed figure is rounded |
| **`process-wrap`** (Rust) | Stops the whole tree: process group, session, job object. Widely used | Only stops. Each system's wrapper is assembled by the caller. No memory, no readiness |
| **`process-compose`** | Readiness probes (HTTP, exec, log line), start order, a terminal view | A Go program configured in YAML, not a library |
| **`start-server-and-test`** (npm) | Start, wait for a URL, run a command, stop | Needs Node. Stops the tree with a helper that needs `ps` on Linux. No memory |
| **`testcontainers-rs`** | Wait strategies in a Rust test | Needs Docker, so it cannot run a native engine that needs the machine's GPU |

Each job has a good tool. What none gives is all of these in one library, the same on macOS, Linux and Windows: stop the whole tree, wait for readiness, report the memory of the tree, and a test double that fails on demand.

**Not verified:** whether `process-compose` reports memory; Windows behaviour of any alternative, and of ours (built and linted only); whether another Rust crate combines readiness and memory (searched, not exhaustively). No comparison has been run.

## Decision

**Stage:** incubating, from the day this ADR is approved. Until then the product has not started.

### What it is

- **sequester supervises a program.** It starts it, waits for it, watches it and stops it with everything it started, and reports how it ended, how long it took and its peak memory.
- **It depends on no other product.** Another product that starts programs depends on it, and ampoule depends on it for the start of a sandboxed program.
- **It holds no sandbox, and decides nothing about access.**
- **It is not a daemon.** Not adopted: restart policies, hooks, start order between programs, resource quotas, a hand-over to a replacement program. A product that needs a restart decides it itself.

### Interface

- **The library comes first, and the command adds nothing the library lacks.** The library's interface moves from ampoule unchanged: the `Program` port (`execute` for a program that ends, `start` for a service), the `Service` handle, `wait_ready` with a caller's `Probe`, the errors, and the fake program with the contract every `Program` passes. A change to it is its own piece, after the move.
- **Two commands:**
  - `sequester run [--ready PROBE] [--timeout D] [--json] -- PROGRAM [ARGS...]` supervises a program. Without `--ready` it runs to its end and reports. With it, it reports when the program is ready, and again when it stops.
  - `sequester with --ready PROBE [--timeout D] -- SERVER... -- COMMAND...` starts a service, waits until it is ready, runs the command, stops the service, and reports both.
- **No detached `start` and `stop`.** They need a watcher process and state on disk. A foreground command covers a script, and the library covers a program that holds a service.
- **The commands follow the project's command-line rules,** including `--json` and `schema`.

### The probes of `--ready`

- **Two probes in the first version:** `tcp:PORT` or `tcp:HOST:PORT` (the host defaults to `127.0.0.1`), which is ready when a connection opens; and `http://HOST:PORT/PATH`, which is ready on any 2xx answer to a GET. No redirects, no TLS: a health endpoint of an engine is plain HTTP on the machine. A caller that needs more gives its own `Probe` to the library.
- **No dependency for them.** The HTTP request is written by hand over a TCP stream, as one small piece of code, so the command does not bring an HTTP client with its own network and crypto stack.
- **A probe of the output** (a line the program prints) is not in the first version. It is added when a product needs it.
- **The probes are an adapter of the `Probe` port,** in their own crate, so a user of the library takes none of them.

### Crates

Named under organisation ADR 0001, each created when its piece starts.

| Crate | Is |
|---|---|
| `sequester` | The core: types, the `Program` and `Probe` ports, `wait_ready`, the errors. Depends on nothing |
| `sequester-process` | The adapter on the machine: process groups, job objects, memory. The only crate with `unsafe` |
| `sequester-probe` | The adapter of `Probe` for the command: the TCP and HTTP probes |
| `sequester-testkit` | The fake program that fails on demand, and the contract |
| `sequester-cli` | The command, an adapter that holds no logic another caller would need |
| `sequester-consumer` | No code: tests that use only the library crates, as another product would |

### The move

- **The code is moved, not copied,** without a redesign: what moves is what ampoule has, and changes come after as pieces.
- **One change, in three repositories, opened together:** sequester gains the code, and ampoule and ledgerbook switch to it and delete their copies. Neither switches first, so two implementations do not live on, and neither is left without a supervisor.
- **That is a change in other products' decisions,** which each amends in its own home: ampoule ADR 0001, where the supervisor is its core, and ledgerbook ADR 0021, where it says so. Until those ADRs are approved, they stand and no code moves.
- **The move starts when** the contract tests of sequester pass against the fake and against `sequester-process`, and the tests of ampoule and ledgerbook that use the supervisor pass unchanged after the switch.

### The advantage claimed, and how it is judged

- **The claim to test:** one library that stops the whole tree, waits for readiness, and reports the memory of the tree, the same on macOS, Linux and Windows. It is claimed only for what a comparison shows.
- **The comparison** is recorded with ledgerbook, on the same machine and input, against `process-wrap` with a readiness loop written by hand, against `hyperfine` for memory, and against `systemd-run --wait` on Linux. A claim that does not hold is dropped, not softened.
- **The first improvement over what exists, after the move,** is the memory of the tree on Linux. It is read from the cgroup's `memory.peak` where the program can use a cgroup, which is exact, and falls back to the sum of each process's peak where it cannot. The report says which of the two gave the figure, so a caller never compares unlike figures. The comparison records how far the sum is from the cgroup's figure on the same runs.
- **A process that leaves its group,** for example with `setsid`, is counted where the cgroup is used. Elsewhere, and on macOS, it is neither stopped nor counted, and that is documented as a difference between systems. It is solved when a product needs it.

### How the repositories work together

Another product depends on sequester through a path dependency while they are developed side by side, and through a git tag once it is stable.

### Supported systems and tests

- **macOS, Linux and Windows.** Windows is built and linted in a container and its tests are not run, so Windows behaviour is not verified.
- **No inference engine is involved,** so the runtimes do not apply.
- **Every test needs only the machine,** with no model and no internet, so all of them are in CI and in the local 5-minute group.

### Criteria

- **Publish:**
  - It meets organisation 0006-compatibility.md.
  - Its API has not changed while the chrysopoet products were its only users.
  - The repository is checked for secrets and internal paths.
  - The claimed advantage is shown by the comparison above, or is not claimed.
  - The name is checked again on crates.io and on GitHub. On 2026-12-07 it was free on both.

## Consequences

**Positive**
- A product that needs supervision depends on a small supervisor and not on a sandbox.
- ledgerbook can be published without waiting for the sandbox.
- The supervisor has its own stage and its own versions, and the engine products take it directly.
- ampoule is named for what it is, and its command line and golden path are the sandbox's.
- The supervisor has a stated gap to fill, to be shown by measurement.

**Negative**
- A decision made three days earlier is reversed. Two products change, and each needs an ADR.
- One more repository to keep: its README, its checks and its releases.
- Alone, the command gives little more than `timeout` and `time` until the readiness and the tree's memory are shown to beat them.
- sequester must be public before ledgerbook and ampoule, as ampoule had to be before.
- The glossary says the supervisor is part of ampoule, and it must change.

## Alternatives considered

- **Keep it in ampoule.** No new repository, but the costs above stay: ledgerbook is tied to a sandbox's stage and publish criteria. Rejected.
- **Each product keeps its own copy.** The platform code, with its `unsafe`, would be written and tested several times, and drift. Rejected.
- **Adopt `process-wrap` and drop the adapter.** It only stops the tree, and the memory and readiness would still be built. ampoule's process adapter already does the stop on all three systems. Not adopted; it can be reconsidered if the group code grows.
- **Join `process-compose`.** It is a program configured in YAML, and the gap is a library. Rejected.
- **A supervisor daemon with restarts and start order.** No product needs one. Rejected, as in ampoule's ADR 0001.
- **Detached `service start` and `service stop`.** They need a watcher and state on disk. Rejected for now: `run --ready` and `with` cover a script.
- **An HTTP client library for the HTTP probe.** It would bring a network stack, and often a crypto one, for one GET to the machine itself. Rejected: the request is written by hand.
- **A probe of the output, and HTTPS, in the first version.** Nothing needs them yet, and a library caller can give its own probe. Not adopted.
- **The sum of peaks as the only figure on Linux.** It is an upper bound, and the cgroup gives the exact peak where there is one. Rejected as the only figure; kept as the fallback.
