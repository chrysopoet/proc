# ADR b3wp: A command's end is seen when it happens, and judged against the start-up floor

## Context

The process adapter waited for a command by asking whether the child had ended (`wait4` with `WNOHANG` on Unix, `try_wait` on Windows) and, if not, sleeping 5 ms and asking again. `Execution::elapsed` was taken after the loop returned. So a command's end was seen only at the first check after it, and on macOS, where a 5 ms sleep lasts a little longer, the checks fell at about 6, 12, 18 ms. A caller that times short commands saw steps: runs of a program of about 1 ms came out at either about 6 ms or about 12 ms, and nothing in between. A difference of less than about 6 ms could not be seen.

The checks also do other work, which needs a period but not this one: they hand a streamed command's output every 5 ms (ADR k6dh), and they check the time limit and an interruption.

Facts that limit the criteria:

- **The clock starts before the command is spawned,** so every figure contains the cost of starting and ending a program. That floor is several milliseconds on the developer's machine, differs between programs (a copy of `true` outside the system folders costs about 2 ms more than `/bin/echo`; `sh -c :` far more), and moves by about 1 ms between batches on a warmer or busier machine. The absolute criteria first set (a median of `true` below 3 ms, no run at 5 ms or above) assumed a lower floor than the machine has and could not be met. So a criterion is read against a floor measured in its own batch.
- **The floor has a spread of its own.** `/bin/echo` has runs more than 2 ms above its own median, and a median of `true` about 1 ms above `echo` is the difference between two programs, not a failure of the wait. The largest run grows with the number of runs, so a limit on it holds only for a batch of a given size. Batches of 20 runs a cell met limits that batches of 100 did not.
- **A step looks different from the spread.** Before the change, the runs of `true` split into two groups about 6 ms apart with a gap of several ms and nothing in it, and the largest run was about one step above the floor's median. After it, neighbouring runs are never far apart.

## Decision

### The wait

- **The wait sleeps on the child's exit, not on a timer.** A wait wakes as soon as the child ends, on each system:

  | System | Waits with |
  |---|---|
  | macOS | `kqueue` with `EVFILT_PROC` and `NOTE_EXIT` on the child |
  | Linux | `poll` on a `pidfd_open` descriptor of the child (Linux 5.3 or later) |
  | Windows | `WaitForSingleObject` on the child's process handle |

- **The other work keeps its period.** Each wait has a timeout of 5 ms. When the timeout passes, the loop hands streamed output and checks the limit and the interruption, as before. Neither the timeout nor that work delays the moment a child's end is seen.
- **The end is timed when the wait wakes.** `elapsed` is read as soon as the wait returns for an exit, before the child is reaped and its memory read.
- **The clock does not move.** `elapsed` stays the time from starting the command until it ended, spawn included. Starting it after `spawn` would hide a real cost from the caller.
- **When the system has no such wait,** such as a Linux older than 5.3 (`pidfd_open` fails with `ENOSYS`), the loop polls as before, every 5 ms. The figure is then as coarse as before, never wrong.
- **Nothing changes at the interface.** `Execution`, `Program` and the command line stay as they are.
- **A service's wait** (`wait_ready`, and its stop) is not changed. Readiness is decided by a probe at its own interval, and no caller times a service's end.
- **No new dependency.** `libc` and `windows-sys` are already dependencies of `sequester-process`, and Windows needs no feature it does not already have (`Win32_System_Threading`).

### How it is checked

- **Contract, for the real program:**
  - The wait's timeout is set to 10 s in a test. A command that exits at once must still return well within the test's limit. A wait that slept on its timer would take 10 s.
  - The limit and an interruption still end a command that does not end on its own.
  - A streamed command still hands every byte.
- **Fault injection:** a child that is killed by a signal is seen at once, with its signal.
- **The fallback:** the polling path runs in a test through the same entry point, forced by a test-only switch, so it does not rot.
- **Linux:** in the crosscheck container, the same contract tests. **Windows:** built and linted only. Its behaviour is not verified.

### The measured criteria

Measured with ledgerbook, before and after, on the developer's Mac, with a spec (`exit-wait-floor`) that runs `/bin/echo`, `true`, `sleep 0` and `sleep 0.01`, **100 runs a cell, interleaved**, in one batch. Each criterion is read from the median and the range that `ledgerbook summary` and `ledgerbook report` print, against the floor of the same batch. A smaller batch reads a smaller largest run, so its figures are not compared with these limits.

- **The median `wall_time` of `true` is within 1.5 ms of the median of `/bin/echo`:** a quarter of a step, with room above what the changed wait reads.
- **No run of `true` is more than 3.5 ms above the median of `/bin/echo`:** just over half a step, with room above what the changed wait reads, and well below the step the old wait gave.
- **The median of `sleep 0.01` is within 3 ms of 10 ms plus the median of `sleep 0`,** the slack being the timer's wake-up. It is kept as the check that the wait adds nothing to a longer command; it does not show that the step is gone.

The criteria pass when the step is gone and fail when it is there, with room on both sides, and a busier machine moves them with the floor, because both sides are read in the same batch. A batch takes about half a minute.

## Consequences

**Positive**
- A command's time is seen to well under 1 ms, so commands that take a few milliseconds can be compared. Before, they could not.
- No steps in the figure: two runs of the same command no longer differ by 6 ms because of where their end fell.
- A short command no longer costs its caller up to 6 ms of waiting.
- A caller who times commands of a few milliseconds knows the floor is part of every figure, and can measure it with the same spec.

**Negative**
- Three ways of waiting, one per system, each with its own test, in place of one loop.
- Linux before 5.3 keeps the coarse figure, through the fallback.
- Earlier runs recorded by a caller are coarser than later ones. A comparison across the change must say so.

## Alternatives considered

- **A shorter poll, such as 100 µs.** It adds about 10,000 wake-ups a second to the machine during every run, which disturbs the command being timed, and the figure is still in steps. Rejected.
- **Spinning on `wait4` with `WNOHANG`.** No steps, but a whole core is busy for the length of every command. Rejected.
- **A blocking `wait4` on a thread of its own.** Portable on Unix, but the limit and an interruption must then signal that thread. Windows still needs its own wait, and the end is still timed by a second thread. Rejected for the per-system waits, which wake the loop itself.
- **Timing in the caller.** The caller does not see the end before sequester does. Rejected.
- **Absolute limits** (a median of `true` below 3 ms, no run at 5 ms or above). The machine rules them out. Rejected for limits relative to the floor.
- **Limits read from batches of 20 runs a cell.** A batch of 100 on the same machine does not meet them, so whether the check passes would depend on the size of the batch. Rejected.
- **A share of runs above a limit, or the gap in the runs of `true`.** They fit the spread or the step better than the largest run, but `ledgerbook summary` prints no shares, percentiles or gaps, so the figure would be counted outside ledgerbook. Rejected for now; a share becomes the better candidate if ledgerbook learns to print one.
- **Drop the check on `sleep 0.01`.** It does not detect the step, but it is the only one that would catch a wait that adds time to a command that is not short. Kept, with its role stated.
