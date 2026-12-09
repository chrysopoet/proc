---
number: 0005
title: "A command's end is seen when it happens, not at the next poll"
type: piece
status: Approved
date: 2026-12-09
amends: []
needs: [0002]
---
# ADR 0005: A command's end is seen when it happens, not at the next poll

Proposed on 2026-12-09.

## Context

The process adapter waits for a command like this ([ADR 0002](0002-the-supervisor-as-it-comes.md)): it asks whether the child has ended (`wait4` with `WNOHANG` on Unix, `try_wait` on Windows), and if not, it sleeps 5 ms and asks again. `Execution::elapsed` is taken after that loop returns. So a command's end is seen only at the first check after it. A sleep of 5 ms lasts a little longer on macOS, so the checks fall at about 6, 12, 18 ms.

A caller that times short commands sees the steps. On 2026-12-09 another product timed seven programs of about 1 ms, the system's `true` among them, on an Apple M5 Pro with macOS 27.2.1. Twenty runs each, interleaved:

- Every program gave runs of either about 6 ms or about 12 ms, and nothing in between.
- The median of six of the seven was about 12 ms; the median of `true` was 6.5 ms.
- The fastest run of any of them was 5.5 ms.

A difference of less than about 6 ms cannot be seen, and the median of a command that takes 1 ms is 6 or 12 ms, depending on where its end falls against the checks.

The checks also do other work, which needs a period but not this one:

- They hand a streamed command's output (every 5 ms, ADR 0002).
- They check the time limit and an interruption.

## Decision

- **The wait sleeps on the child's exit, not on a timer.** A wait wakes as soon as the child ends, on each system:

  | System | Waits with |
  |---|---|
  | macOS | `kqueue` with `EVFILT_PROC` and `NOTE_EXIT` on the child |
  | Linux | `poll` on a `pidfd_open` descriptor of the child (Linux 5.3 or later) |
  | Windows | `WaitForSingleObject` on the child's process handle |

- **The other work keeps its period.** Each wait has a timeout of 5 ms. When the timeout passes, the loop hands streamed output and checks the limit and the interruption, as it does now. Neither the timeout nor that work delays the moment a child's end is seen.
- **The end is timed when the wait wakes.** `elapsed` is read as soon as the wait returns for an exit, before the child is reaped and its memory read. Today it is read after both.
- **When the system has no such wait,** such as a Linux older than 5.3 (`pidfd_open` fails with `ENOSYS`), the loop polls as it does now, every 5 ms. The figure is then as coarse as now, never wrong.
- **Nothing changes at the interface.** `Execution`, `Program` and the command line stay as they are. A caller such as a measurement tool gets the finer time by updating its dependency.
- **A service's wait** (`wait_ready`, and its stop) is not changed. Readiness is decided by a probe at its own interval, and no caller times a service's end.
- **No new dependency.** `libc` and `windows-sys` are already dependencies of `sequester-process`. Windows needs no feature it does not already have (`Win32_System_Threading`).

### How it is checked

- **Contract, for the real program:**
  - The wait's timeout is set to 10 s in a test. A command that exits at once must still return well within the test's limit. A wait that slept on its timer would take 10 s.
  - The limit and an interruption still end a command that does not end on its own.
  - A streamed command still hands every byte.
- **Fault injection:** a child that is killed by a signal is seen at once, with its signal.
- **The fallback:** the polling path runs in a test through the same entry point, forced by a test-only switch, so it does not rot.
- **Measured with ledgerbook,** before and after, on the developer's Mac, with a spec that runs the system's `true`, a C program that returns, and `sleep 0.01`, twenty times each, interleaved. The change is done when:
  - the median `wall_time` of `true` is below 3 ms;
  - no run of `true` lies at 5 ms or above;
  - the median of `sleep 0.01` is between 10 and 13 ms.
- **Linux:** in the crosscheck container, the same contract tests. **Windows:** built and linted only, as the project's work order says. Its behaviour is not verified.

## Consequences

**Positive**
- A command's time is seen to well under 1 ms, so commands that take a few milliseconds can be compared. Today they cannot.
- No steps in the figure: two runs of the same command no longer differ by 6 ms because of where their end fell.
- A short command no longer costs its caller up to 6 ms of waiting.

**Negative**
- Three ways of waiting, one per system, each with its own test, in place of one loop.
- Linux before 5.3 keeps the coarse figure, through the fallback.
- Earlier runs recorded by a caller are coarser than later ones. A comparison across the change must say so.

## Alternatives considered

- **A shorter poll, such as 100 µs.** One line. But it adds about 10,000 wake-ups a second to the machine during every run, which disturbs the command being timed, and the figure is still in steps. Rejected.
- **Spinning on `wait4` with `WNOHANG`.** No steps, but a whole core is busy for the length of every command. Rejected.
- **A blocking `wait4` on a thread of its own.** Portable on Unix, but the limit and an interruption must then signal that thread. Windows still needs its own wait, and the end is still timed by a second thread. Rejected for the per-system waits, which wake the loop itself.
- **Timing in the caller.** The caller does not see the end before sequester does. Rejected.

## Open questions

None.
