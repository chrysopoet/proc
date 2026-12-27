# sequester-process

The adapter of the [`sequester`](../sequester/README.md) `Program` port on this machine: `System`. It starts, watches and stops programs. It depends on `sequester` and on nothing else of sequester, and it is the only crate with `unsafe` code ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)).

## What `System` does

For a command in a larger plan, pass the host cancellation flag to
`System::new` and call `execute_plan(&start, remaining)` with a duration.
`PlanOutcome::Exited` carries the exit report. `Cancelled` and `Deadline`
carry it only if the program started. Check the outcome before reading
stdout. A stopped command discards stdout but keeps available memory
readings and elapsed time. Setup spends the budget. The poll, process
termination and cleanup can extend past it. Existing `Program` calls
still report interruption as an error.

- **No shell, no input.** The program is started directly with its arguments, with empty standard input.
- **Output goes to files, never to pipes.** A process left holding one cannot hold the caller. A streamed command writes to a named, owner-only temporary file, which sequester reads through a handle of its own at each poll (every 5 ms) and once after the command ends, and removes ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)).
- **Every program has its own process group** (a job object on Windows). A command exit, time limit, stop or interruption stops the group.
- **Separate sessions on macOS and Linux.** Before cancelling a live command or stopping a live service, the adapter follows parent links for up to 4,096 processes including the root. It targets descendants outside the original group individually and checks start times before signalling. Linux uses pidfds when available. Without them PID reuse between the check and signal remains possible.
- **A stop** sends SIGTERM to the group; when its first process has ended, or after the start's grace time (5 s by default), what remains gets SIGKILL. Windows ends the job at once.
- **A command's end is seen when it happens.** The wait sleeps on the child's exit (`kqueue` on macOS, a `pidfd` on Linux 5.3 or later, the process handle on Windows) with a timeout of 5 ms, the period of handing streamed output and of the limit and interruption checks. `Execution::elapsed` is read as the wait wakes. Where the system cannot wait on an exit, the wait polls every 5 ms, and the time is as coarse ([ADR b3wp](../../docs/adr/2026-12-09-150644-b3wp-a-commands-end-is-seen-when-it-happens.md), [ADR b3wp](../../docs/adr/2026-12-09-150644-b3wp-a-commands-end-is-seen-when-it-happens.md)). The time includes starting the program, which costs about 3 ms on a Mac.
- **An interruption:** `System::new(flag)` takes a flag the caller sets on Ctrl-C. The wait ends, the group is stopped, and the call returns `Error::Interrupted`.

On Linux, `System::kill_on_parent_exit()` requests `SIGKILL` for direct
commands and services if their spawning thread exits. Enable it only when
that thread outlives each supervised process. This option defaults to off.
It cannot cover grandchildren or programs that clear the signal, including
some credential changes. See [the Linux parent-death signal](https://man7.org/linux/man-pages/man2/pr_set_pdeathsig.2const.html).

## Memory

`Service::stop_with_memory` returns the original `Stopped` and a labelled
tree reading. Successful service reports expose it as `tree_memory` in JSON
with `bytes` and `source`, or null when unavailable. The original sums remain
available for comparison.

On Linux with a delegated cgroup v2 memory controller, the child joins a
fresh cgroup before exec. The kernel's `memory.peak` (`cgroup_v2`) includes
charged cache and kernel memory and follows workers across session changes.
Workers moving to another cgroup leave its accounting. If setup, attachment
or reading fails, `resident_sum` sums readable group members' peak RSS at
stop. Windows uses the resident sum and macOS uses `footprint_sum`. The
sums can miss earlier exits and can combine peaks from different times.
Compare readings only within a source.

| Figure | macOS | Linux | Windows |
|---|---|---|---|
| Peak resident memory of the program's own process | `wait4` | `wait4` | peak working set |
| A service's memory now | `proc_pid_rusage`: resident size and physical footprint | `/proc/<pid>/status` (`VmRSS`) | working set |
| A service's lifetime peak footprint, which counts GPU memory | `proc_pid_rusage`, read after it ends and before it is reaped | none | none |
| A stopped service's group: the sum of each process's lifetime peak, read just before the stop | footprint: `proc_listpgrppids`, then `proc_pid_rusage` | resident: `/proc/*/stat` for the group, then `VmHWM` | working set: the job's process list, then `PeakWorkingSetSize` |

The first three figures are of the program's own process only, except that on macOS the peak memory is the kernel's `ru_maxrss`, which also covers the processes the program waited for ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)). The group's figure counts every process of the group that runs when the stop begins, and `group_unread` says how many of them could not be read ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)). A process that ended before the stop, or left the group, is not counted.

A command's `tree_peak_footprint` (macOS only) is sampled every 5 ms in the wait loop: the sum of the footprint of the command's process and of every process below it by parent ID, largest over the samples. It is a lower bound of the tree's peak, and `None` on other systems ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)).

## Test

`tests/system.rs` runs the contract of [`sequester-testkit`](../sequester-testkit/README.md) against `System`, then what only real processes show, such as the wait on an exit, in both its ways (the polling fallback is forced by a test-only switch): process groups, memory, escalation to SIGKILL, interruption, the folder and the environment. Those run on Unix; the footprint tests on macOS only. The Windows code is built and linted, and its tests are not run.

## Not yet

- Descendants outside the group can survive if already reparented, hidden by permissions, created after the snapshot, or beyond the traversal limit. A normal command exit only cleans up the group.
- The file behind a service's tail grows for as long as the service writes; only what is read is bounded.
