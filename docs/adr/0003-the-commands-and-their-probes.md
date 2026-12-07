---
number: 0003
title: "The commands run, run --ready and with, serving in the library, and the probes as built"
type: piece
status: Approved
date: 2026-12-07
amends: [0001]
needs: [0001, 0002]
---
# ADR 0003: The commands run, run --ready and with, serving in the library, and the probes as built

## Context

[ADR 0001](0001-sequester-product.md) chose two commands, `run [--ready PROBE]` and `with --ready PROBE -- SERVER -- COMMAND`, and two probes, TCP and plain HTTP, with no dependency. Building them left a few things to settle: where the logic of watching a server lives, what each command prints, which exit codes it uses, what Ctrl-C does to a server that is being watched, and the exact text a probe accepts, so that its schema can match its parser.

## Decision

### Serving is in the library

- **The core gains `serve` and `serve_while`,** built on the `Program` port and `wait_ready`, so they know no system and no way of being ready. The command calls them; it holds no logic another caller would need.
  - `serve` starts a service, waits until it is ready, watches it until it exits, the limit passes or the caller interrupts, stops it, and returns `Served::Ran` (when it was ready, why the watch ended, the time, what it used) or `Served::NotReady`.
  - `serve_while` starts a service, waits until it is ready, runs a command to its end with what is left of the limit (a millisecond at least), stops the service, and returns `ServedWhile::Ran` (when it was ready, the command's `Execution`, what the service used) or `ServedWhile::NotReady`. The command does not run when the service is never ready.
  - `NotReady` says why: the service exited first (with its code), or the limit passed. It comes with the time, the tail of standard error and what the service used; the service is stopped either way.
  - `Watch` holds the probe, the limit for the whole run, the time between checks, the interruption, and `on_ready`, called once when the service is ready.
- **An interruption before the service is ready is `Interrupted`. After, it ends the watch of `serve` as `End::Interrupted`,** so what the service used is kept. During `serve_while`'s command it is `Interrupted`, and the service is stopped as its handle is dropped.
- **The contract gains three cases,** passed by the fake and by the process adapter: a ready service watched until its limit and stopped; one that exits first reported as not ready; a command run while a ready service is kept.

### The commands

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
- **`with` splits its arguments at the first `--` after the server's,** so a command may have a `--` of its own.

### The probes as built

- **A probe's text is printable ASCII.** A host is a name or an IPv4 address with no `/`, `?`, `:`, `[` or `]`, or an IPv6 address in brackets; a port is 1 to 65535 with no leading zero; an HTTP path is printable ASCII and may start with `?`. These rules let a JSON Schema pattern state exactly what the parser reads.
- **The pattern is in the probe crate, next to the parser,** and `schema` prints it under `input.ready_probe`. A property test with a fixed seed generates texts near a probe and checks that the pattern and the parser accept the same ones.
- **One attempt takes no longer than the time left, nor than 2 s.** The connection, the request and the answer each use what is left of it, so a service that accepts and never answers does not hold the wait.
- **The answer is read to its first line, at most 1 KiB,** and only a status line of `HTTP/1.x` with three digits counts. Random answers never make it panic, which a property test checks.

### Tests need only the machine

- **The command's tests of servers use a listener of the test** on the loopback, and a plain `sleep` as the program. They need no Python or other server on the machine.
- **"Nothing listens" is port 1 of the loopback,** which is privileged, so no test can bind it, and no port let go by one test is handed to another running beside it.

## Consequences

**Positive**
- A product that keeps a server for a run calls one function, and gets the same behaviour as the command.
- A script tells a server that never came up (3) from a program it could not start (1) and from its own mistake (2).
- The probe's schema and parser cannot drift apart unseen.

**Negative**
- A program's own non-zero exit is not sequester's exit code, as in ampoule. A script that wants it reads the report.
- `run --ready --json` discards the server's standard output.
- A host named in Unicode is refused; it is written as its ASCII form.

## Alternatives considered

- **Watching and `with` in the command.** Shorter, but another product would have to write them again. Rejected: the command holds no logic.
- **The program's own exit code as sequester's.** What `timeout` does, and handy in a script, but it would make `run` differ from what ampoule's users had, and mix a program's codes with sequester's own. Not adopted; the report gives the code.
- **Ctrl-C after a server was ready as an error with no report.** Consistent with `run`, but a server watched with no limit could never be reported. Rejected.
- **`not_ready` as exit code 1.** It would look like a program that could not start. Rejected.
- **The probe's parser as written first,** which took any host with a colon and any port with leading zeros. No pattern could state it. Rejected for the stricter rules above.
- **Tests that start Python's HTTP server.** Realistic, but the Linux container and some machines have no Python, and a test that skips is not a test. Rejected.
