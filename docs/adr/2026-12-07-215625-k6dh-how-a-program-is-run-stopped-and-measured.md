+++
id = "chrysopoet/sequester/k6dh"
area = "design"
needs = ["chrysopoet/sequester/s4fz"]

[[claim]]
id = "c1"
text = "A sampling round sums current worker readings, rejects incomplete resident totals and leaves unavailable sharing and footprint counters unknown."
check = "test crates/sequester-consumer/tests/timeline.rs::staggered_peaks_do_not_add_and_sharing_is_not_inferred"

[[claim]]
id = "c2"
text = "The host timeline distinguishes parent exit, last child exit, confirmed group release and final sample coverage."
check = "test crates/sequester-consumer/tests/timeline.rs::parent_exit_does_not_release_a_live_or_unobserved_child"
+++
# How a program is run, stopped and measured

## Context

[ADR s4fz](2026-12-07-145946-s4fz-sequester-the-process-supervisor.md) says what sequester is. This decision says how the core and the process adapter run a program, where its output goes, how it is stopped, and how its memory is measured, on each system.

Facts that limit the memory decision on macOS:

- A group's sum of lifetime peaks misses a process that left the group. A measurement of a sandbox that runs a microVM must include the VM's own process, which is a child of the sandbox's command but has its own process group.
- A command has no group figure: `Execution` carries only the command's own `peak_memory`. On macOS that is the `ru_maxrss` that `wait4` returns, which the kernel reports as the largest of the process and the processes it waited for. So it already includes the processes below the command, as `/usr/bin/time -l` shows. It is the largest of one process or its descendants at their own peaks, not a sum and not a sample of the tree.

## Current State

### What to run

- **A start is a command line,** started directly with no shell, with empty standard input, in its own process group (Unix) or job object (Windows). The caller may set the working folder and change the environment, which is inherited unless cleared.
- **Output goes to a file, never to a pipe,** so a process that still holds it cannot hold the caller.
  - Standard output: `Keep` (the default) keeps a command's to read when it ends, and discards a service's; `Inherit` gives it to the caller's; `Discard` sends it to the system's null device (`/dev/null`, or `NUL` on Windows) through `Stdio::null`, for a command, a streamed command and a service alike. With `Discard`, `Execution::stdout` is empty and `execute_streaming` hands the caller no bytes, so a caller times a command that prints a great deal without holding its output. The command has no option for it, and the fake program keeps nothing for `Discard`, as the real one does.
  - Standard error: `Inherit` (the default); `Tail`, a file whose last 64 KiB can be read at any time; or `Append(path)`, the end of the caller's file, made owner-only when it is not there, whose last 64 KiB are read the same way.

### Two shapes of start

- **`execute`:** a command that runs to its end, with an optional time limit. It returns the exit code (none for a signal or the limit), the time, whether the limit was reached, the standard output, the tail of standard error, and the peak memory.
- **`execute_streaming`:** the same, and what the command writes on standard output is handed to the caller while it runs, in order, in pieces of any size. Every byte written before it ended, was stopped or was interrupted is handed before the call returns. The default hands the whole output once at the end; the process adapter overrides it and reads its file through a second handle at each poll (every 5 ms).
- **`start`:** a program that keeps running. Its handle reports whether it still runs, its memory now, the tail of its standard error, and its process id while it has not been reaped (`None` by default, and from a fake). `stop` stops it and returns what it used. Dropping the handle stops it too.

### Stops

- **Linux parent death.** `System::kill_on_parent_exit()` opts commands and services into `PR_SET_PDEATHSIG` with `SIGKILL`. The child checks the parent PID after arming and refuses to exec if already reparented. The spawning thread must own the child throughout its lifetime. This is off by default. It covers direct children while the setting remains armed. Forked descendants and programs that clear it can outlive the parent. The Linux contract in `crates/sequester-process/tests/parent.rs` waits for both children to connect before killing their launcher and checks for EOF on both connections.

- **Shutdown.** Unix command exit cleans up the group. Interruption and timeout kill it immediately. Service stop sends SIGTERM and escalates to SIGKILL after root exit or the grace period. Before cancellation or service stop on macOS and Linux, walk up to 4,096 processes from the live root, signalling descendants outside the group individually. Check birth times and use pidfds on Linux when available. Without pidfds, PID reuse between check and signal remains possible. Windows ends the job at once.
- **Interruption:** the caller passes a flag it sets on Ctrl-C. A wait ends, the group is stopped, and the call returns `Interrupted`.

### Readiness

- **sequester waits; the caller's probe decides.** `wait_ready` polls a probe at a fixed interval until it answers yes, the service exits, or a limit passes. The probe is given the time left, and should not wait longer. The core knows no way of being ready.

### Memory

- **The program's own process:** its peak resident memory on every system, and on macOS its lifetime peak physical footprint, which counts the GPU memory it held. A reading while it runs is resident memory now, and on macOS the footprint now. For a command on macOS, `peak_memory` is the kernel's `ru_maxrss` described in Context.
  - **`peak_memory` is optional,** in `Execution` and in `Stopped`: `None` when the system no longer gives it once the program has ended, and a refused read is not an error. Unix always gives it (`wait4`'s resource use). Windows keeps a process's counters while its handle is open, so `GetProcessMemoryInfo` gives `PeakWorkingSetSize`; Wine 10.0, which crosscheck runs the Windows tests under, loses them once it has reaped the process. Measured on 2026-12-14 in crosscheck's Wine image: after `TerminateJobObject`, 37 of 90 reads gave zero and 3 of 90 were refused; after a normal exit, 120 of 120 were read. A refused read and a zero are both `None`, since a process always uses some memory. The command's JSON output carries `null`, and the text says `unknown`. The fake program `forgets` gives no peak, so a caller tests that case.
- **Service tree memory.** Before exec on Linux, attempt to attach only the service to its own cgroup v2 child. Prefer its peak charge from `memory.peak` at stop. Label this `cgroup_v2`. Keep the old sums of readable group members at stop as separate fields and as the fallback, labelled `resident_sum` on Linux and Windows or `footprint_sum` on macOS. Those sums omit exited and detached processes and may combine peaks from different times. Report unread members in `group_unread`.
- **A command's tree footprint on macOS.** `Execution` has `tree_peak_footprint`: the largest, over the samples taken while the command runs, of the sum of the physical footprint of its first process and of every process that is its descendant by parent process id at that sample. `None` on other systems, which keep the group figures above. The command's own `peak_memory` stays the kernel's figure, and the command's JSON output carries the tree figure as `tree_peak_footprint_bytes`, with its schema and snapshot.
  - **Sampling** is in the wait loop, which wakes at least every 5 ms ([ADR b3wp](2026-12-09-150644-b3wp-a-commands-end-is-seen-when-it-happens.md)), with no thread of its own.
  - **Footprint** is the current physical footprint (`ri_phys_footprint`, from `proc_pid_rusage`), the figure the kernel reports as memory for a process on macOS. It counts memory the process holds on the GPU, which resident memory does not.
  - **Descendants** are found with `proc_listchildpids`, breadth first, from the first process. A walk visits at most 4096 processes per sample, so it stays bounded.
  - **It is a lower bound** of the tree's real peak. It misses a process that starts and ends between two samples, and a descendant whose parent ended before a sample. The error is stated, not hidden: a product records the figure as sampled, at 5 ms. A process that cannot be read at a sample is left out of that sample's sum.
- **A figure a system cannot give is absent, never zero.**

### Errors

- **Cases a caller can match:** no program, not started (not found, not allowed, other, with the system's error as its source), interrupted, and a failure of the machine. A time limit or a non-zero exit is not an error. The errors carry no flag or command.

### Code

- **Only the process adapter has `unsafe` code.** A test keeps it so.

### How it is checked

- **Contract, for the real program and the fake one alike:** a command that prints with `Discard` ends with an empty `stdout`, its exit code and its peak memory, which is a figure or absent, never zero; on Unix it is always a figure; a streamed one hands no bytes. A start keeps `Discard` once it is set.
- **Tree footprint:** a test with a known child (a process that holds a known amount of memory) shows the figure is within a bound, and a test with a process that exits between samples shows it is a lower bound and not more.

## Consequences

**Positive**
- A caller times a command that prints a great deal without holding its output.
- A measurement of a sandbox on macOS includes a process that left its group, such as a VM's runner.

**Negative**
- One more variant of `Stdout` for every caller that matches on it.
- On macOS, the poll loop does one tree walk per 5 ms while a command runs.
- Products that recorded `peak_memory` on macOS (ledgerbook's) need the difference stated: it covers descendants, but is the largest peak of one process, not a sum.

## Alternatives considered

- **The caller reads `Keep` and drops the bytes.** The output is still read into memory at the end. Rejected.
- **`Stdout::Inherit`, with the caller sending its own output to `/dev/null`.** That changes the caller's output for everything else too. Rejected.
- **The group's sum at the end of the run, for a command's tree on macOS.** It misses the VM's runner, and a process that ends before the end is lost. Rejected.
- **Lifetime peaks of each process.** A process that has ended is reaped and its peak leaves with it, so the sum misses it too. Rejected.
- **A sampling thread.** A second loop with its own timing, where the wait loop already polls every 5 ms. Rejected.
- **A lower bound when the last read is refused:** read the peak at each poll too, and give the largest read. It reports a figure the system did not give at the end, and still none for a program that ends before the first poll. Rejected.
- **No change, a machine error when the read is refused.** One refused read fails the whole run, and a zero is reported as a figure. Rejected.
- **Resident memory instead of footprint.** It leaves out memory the kernel counts for a process on macOS, such as GPU memory, and so understates a VM. Rejected.
