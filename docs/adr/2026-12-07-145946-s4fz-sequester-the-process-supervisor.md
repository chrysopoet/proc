# ADR s4fz: sequester: the process supervisor as its own product

## Context

A **supervisor** starts a program in its own process group (Unix) or job object (Windows), waits for it with a limit, watches it, and stops it with every process it started. It reports how the program ended, how long it took and its peak memory. For a service that keeps running, it also waits until the service is ready.

The supervisor was the core of ampoule: two crates and a fake program in its testkit. ampoule has since become two sandboxes (a microVM and a native one), a relay, toolchain packs and signed receipts. The supervisor has the opposite profile: small, with no part of the sandbox in it. Keeping it there costs:

- **A product that needs only supervision is tied to a sandbox.** ledgerbook builds exactly the supervisor and a few outside crates, but shares ampoule's repository, its stage and its version. A git tag covers the whole repository, so a pin follows every change to the sandbox.
- **Publishing is blocked by the wrong thing.** crates.io needs each dependency published first, and ampoule's publish criteria include the whole sandbox.
- **The products that start engines need a supervisor, not a sandbox.** firebox, stillhouse and weighhouse will each start, wait for, measure and stop an engine.
- **The names say the wrong thing.** The crate called `ampoule` is not a sandbox, and `ampoule run` runs nothing sandboxed.

A product of its own was once rejected for two reasons: it would need value alone, and a supervisor that restarts, schedules and hot-swaps programs is a daemon no product needs. The second reason still holds and is kept below. The first is answered by the gap in the field.

**The gap in the field** (read from each tool's documentation and issues, not run): each job has a good tool (GNU `timeout`, `hyperfine`, `systemd-run --wait`, the Rust crate `process-wrap`, `process-compose`, `start-server-and-test`, `testcontainers-rs`). What none gives is all of these in one library, the same on macOS, Linux and Windows: stop the whole tree, wait for readiness, report the memory of the tree, and a test double that fails on demand. Not verified: whether `process-compose` reports memory; Windows behaviour of any alternative, and of ours (built and linted only); whether another Rust crate combines readiness and memory (searched, not exhaustively). No comparison has been run.

## Decision

**Stage:** incubating.

### What it is

- **sequester supervises a program.** It starts it, waits for it, watches it and stops it with everything it started, and reports how it ended, how long it took and its peak memory.
- **It depends on no other product.** Another product that starts programs depends on it, and ampoule depends on it for the start of a sandboxed program.
- **It holds no sandbox, and decides nothing about access.**
- **It is not a daemon.** Not adopted: restart policies, hooks, start order between programs, resource quotas, a hand-over to a replacement program. A product that needs a restart decides it itself.
- **The code was moved from ampoule without a redesign,** in one change across the three repositories, so that neither ampoule nor ledgerbook was left without a supervisor or with two. A later change to the library's interface is its own piece.

### The library

- **The library comes first, and the command adds nothing the library lacks.** Its interface: the `Program` port (`execute` for a program that ends, `start` for a service), the `Service` handle, `wait_ready` with a caller's `Probe`, the errors, and the fake program with the contract every `Program` passes. How a program is run is in ADR k6dh.
- **Serving is in the library.** The core has `serve` and `serve_while`, built on the `Program` port and `wait_ready`, so they know no system and no way of being ready. The command calls them; it holds no logic another caller would need.
  - `serve` starts a service, waits until it is ready, watches it until it exits, the limit passes or the caller interrupts, stops it, and returns `Served::Ran` (when it was ready, why the watch ended, the time, what it used) or `Served::NotReady`.
  - `serve_while` starts a service, waits until it is ready, runs a command to its end with what is left of the limit (a millisecond at least), stops the service, and returns `ServedWhile::Ran` (when it was ready, the command's `Execution`, what the service used) or `ServedWhile::NotReady`. The command does not run when the service is never ready.
  - `NotReady` says why: the service exited first (with its code), or the limit passed. It comes with the time, the tail of standard error and what the service used; the service is stopped either way.
  - `Watch` holds the probe, the limit for the whole run, the time between checks, the interruption, and `on_ready`, called once when the service is ready.
- **An interruption before the service is ready is `Interrupted`. After, it ends the watch of `serve` as `End::Interrupted`,** so what the service used is kept. During `serve_while`'s command it is `Interrupted`, and the service is stopped as its handle is dropped.
- **The contract has cases for serving,** passed by the fake and by the process adapter: a ready service watched until its limit and stopped; one that exits first reported as not ready; a command run while a ready service is kept.

### The commands

- **`sequester run [--ready PROBE] [--timeout D] [--json] -- PROGRAM [ARGS...]`** supervises a program. Without `--ready` it runs to its end and reports. With it, it reports when the program is ready, and again when it stops.
- **`sequester with --ready PROBE [--timeout D] -- SERVER... -- COMMAND...`** starts a service, waits until it is ready, runs the command, stops the service, and reports both. It splits its arguments at the first `--` after the server's, so a command may have a `--` of its own.
- **No detached `start` and `stop`.** They need a watcher process and state on disk. A foreground command covers a script, and the library covers a program that holds a service.
- **The commands follow the project's command-line rules,** including `--json` and `schema`.

| Command | Prints with `--json` | Exit |
|---|---|---|
| `run -- PROGRAM` | `run`: exit code, whether it timed out, time, peak memory | 0 whatever the program's code |
| `run --ready PROBE -- PROGRAM` | `run_ready`: when it was ready, `end` (`exited`, `timed_out`, `interrupted`), the exit code when it exited, the time, its own peaks and its group's | 0; 130 after Ctrl-C, with the report printed first |
| `with --ready PROBE -- SERVER -- COMMAND` | `with`: when the server was ready, the command's execution, what the server used | 0 whatever the command's code |

- **`--timeout` is the limit of the whole run,** from the start of the program or the server: the wait, the watch, and the command.
- **"Ready" is progress, so it goes to standard error,** as `sequester: ready after N s`, with `--json` too.
- **Output.** A command's standard output is ours without `--json`, and is copied to standard error with it, so standard output carries only the report. `run --ready` gives a server's standard output to ours without `--json` and discards it with it. `with` discards the server's standard output and keeps its standard error as a tail, whose last line goes into the error of a server that is never ready.
- **Exit code 3 is sequester's own: `not_ready`,** a server that was never ready and was stopped. It is a failure of the program, not of the machine (1) nor of the request (2), and a script acts on it differently: the server did not come up.
- **The other codes:** `usage` and `probe_invalid` 2; `program_not_found`, `program_not_allowed`, `program_not_started` and `machine` 1; `interrupted` 130. They come from one table that generates the codes, the exit codes, the list `schema` prints and the test examples.
- **A program's own non-zero exit is not sequester's exit code;** the report gives it.

### The probes of `--ready`

- **Two probes:** `tcp:PORT` or `tcp:HOST:PORT` (the host defaults to `127.0.0.1`), which is ready when a connection opens; and `http://HOST:PORT/PATH`, which is ready on any 2xx answer to a GET. No redirects, no TLS: a health endpoint of an engine is plain HTTP on the machine. A caller that needs more gives its own `Probe` to the library. A probe of the output (a line the program prints) is added when a product needs it.
- **No dependency for them.** The HTTP request is written by hand over a TCP stream, so the command does not bring an HTTP client with its own network and crypto stack.
- **The probes are an adapter of the `Probe` port,** in their own crate, so a user of the library takes none of them.
- **A probe's text is printable ASCII.** A host is a name or an IPv4 address with no `/`, `?`, `:`, `[` or `]`, or an IPv6 address in brackets; a port is 1 to 65535 with no leading zero; an HTTP path is printable ASCII and may start with `?`. A host named in Unicode is written in its ASCII form.
- **The schema's pattern is exact.** It is in the probe crate, next to the parser, and `schema` prints it under `input.ready_probe`. A property test with a fixed seed generates texts near a probe and checks that the pattern and the parser accept the same ones.
- **One attempt takes no longer than the time left, nor than 2 s.** The connection, the request and the answer each use what is left of it, so a service that accepts and never answers does not hold the wait.
- **The answer is read to its first line, at most 1 KiB,** and only a status line of `HTTP/1.x` with three digits counts. Random answers never make it panic, which a property test checks.

### Crates

Named under organisation ADR kftc.

| Crate | Is |
|---|---|
| `sequester` | The core: types, the `Program` and `Probe` ports, `wait_ready`, `serve`, `serve_while`, the errors. Depends on nothing |
| `sequester-process` | The adapter on the machine: process groups, job objects, memory. The only crate with `unsafe` |
| `sequester-probe` | The adapter of `Probe` for the command: the TCP and HTTP probes |
| `sequester-testkit` | The fake program that fails on demand, and the contract |
| `sequester-cli` | The command, an adapter that holds no logic another caller would need |
| `sequester-consumer` | No code: tests that use only the library crates, as another product would |

### Tests need only the machine

- **The command's tests of servers use a listener of the test** on the loopback, and a plain `sleep` as the program. They need no Python or other server on the machine.
- **"Nothing listens" is port 1 of the loopback,** which is privileged, so no test can bind it, and no port let go by one test is handed to another running beside it.
- **Every test needs only the machine,** with no model and no internet, so all of them are in CI and in the local 5-minute group.

### The advantage claimed, and how it is judged

- **The claim to test:** one library that stops the whole tree, waits for readiness, and reports the memory of the tree, the same on macOS, Linux and Windows. It is claimed only for what a comparison shows.
- **The comparison** is recorded with ledgerbook, on the same machine and input, against `process-wrap` with a readiness loop written by hand, against `hyperfine` for memory, and against `systemd-run --wait` on Linux. A claim that does not hold is dropped, not softened.
- **The first improvement over what exists** is the memory of the tree on Linux. It is read from the cgroup's `memory.peak` where the program can use a cgroup, which is exact, and falls back to the sum of each process's peak where it cannot. The report says which of the two gave the figure, so a caller never compares unlike figures. The comparison records how far the sum is from the cgroup's figure on the same runs.
- **A process that leaves its group,** for example with `setsid`, is counted where the cgroup is used. Elsewhere it is neither stopped nor counted, and that is documented as a difference between systems; on macOS a command's `tree_peak_footprint` (ADR k6dh) finds descendants by parent process id, but a process that left its group is still not stopped. It is solved when a product needs it.

### How the repositories work together

Another product depends on sequester through a path dependency while they are developed side by side, and through a git tag once it is stable.

### Supported systems

- **macOS, Linux and Windows.** Windows is built and linted in a container and its tests are not run, so Windows behaviour is not verified.
- **No inference engine is involved,** so the runtimes do not apply.

### Criteria to publish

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
- A product that keeps a server for a run calls one function, and gets the same behaviour as the command.
- A script tells a server that never came up (3) from a program it could not start (1) and from its own mistake (2).
- The probe's schema and parser cannot drift apart unseen.

**Negative**
- Two products changed, and each needed an ADR in its own home.
- One more repository to keep: its README, its checks and its releases.
- Alone, the command gives little more than `timeout` and `time` until the readiness and the tree's memory are shown to beat them.
- sequester must be public before ledgerbook and ampoule, as ampoule had to be before.
- The glossary says the supervisor is part of ampoule, and it must change.
- A program's own non-zero exit is not sequester's exit code. A script that wants it reads the report.
- `run --ready --json` discards the server's standard output.

## Alternatives considered

- **Keep it in ampoule.** No new repository, but ledgerbook stays tied to a sandbox's stage and publish criteria. Rejected.
- **Each product keeps its own copy.** The platform code, with its `unsafe`, would be written and tested several times, and drift. Rejected.
- **Adopt `process-wrap` and drop the adapter.** It only stops the tree, and the memory and readiness would still be built. Not adopted; it can be reconsidered if the group code grows.
- **Join `process-compose`.** It is a program configured in YAML, and the gap is a library. Rejected.
- **A supervisor daemon with restarts and start order.** No product needs one. Rejected.
- **Detached `service start` and `service stop`.** They need a watcher and state on disk. Rejected for now: `run --ready` and `with` cover a script.
- **An HTTP client library for the HTTP probe.** It would bring a network stack, and often a crypto one, for one GET to the machine itself. Rejected.
- **A probe of the output, and HTTPS, at first.** Nothing needs them yet, and a library caller can give its own probe. Not adopted.
- **The sum of peaks as the only figure on Linux.** It is an upper bound, and the cgroup gives the exact peak where there is one. Rejected as the only figure; kept as the fallback.
- **Watching and `with` in the command.** Another product would have to write them again. Rejected: the command holds no logic.
- **The program's own exit code as sequester's.** What `timeout` does, but it would make `run` differ from what ampoule's users had, and mix a program's codes with sequester's own. Not adopted.
- **Ctrl-C after a server was ready as an error with no report.** A server watched with no limit could never be reported. Rejected.
- **`not_ready` as exit code 1.** It would look like a program that could not start. Rejected.
- **A probe parser that takes any host with a colon and any port with leading zeros.** No pattern could state it. Rejected for the stricter rules above.
- **Tests that start Python's HTTP server.** The Linux container and some machines have no Python, and a test that skips is not a test. Rejected.
