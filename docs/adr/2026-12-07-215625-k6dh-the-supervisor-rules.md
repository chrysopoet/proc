# ADR k6dh: The supervisor from ampoule, now sequester's own

## Context

[ADR s4fz](2026-12-07-145946-s4fz-sequester-the-process-supervisor.md) moved the supervisor out of ampoule without a redesign. Its rules were decided in ampoule's ADRs: the supervisor's part of 0001, and 0003 (the memory of a service's group), 0047 (a service names its process), 0048 (standard error to the caller's file) and 0061 (standard output as it is written). A product's decisions travel with it, and a reader of sequester should not need another product's repository to learn why its code is as it is. So they are stated here once, as sequester's own, together with what was added since.

Facts that limit the memory decision on macOS:

- A group's sum of lifetime peaks misses a process that left the group. A measurement of a sandbox that runs a microVM must include the VM's own process, which is a child of the sandbox's command but has its own process group.
- A command has no group figure: `Execution` carries only the command's own `peak_memory`. On macOS that is the `ru_maxrss` that `wait4` returns, which the kernel reports as the largest of the process and the processes it waited for. So it already includes the processes below the command, as `/usr/bin/time -l` shows. It is the largest of one process or its descendants at their own peaks, not a sum and not a sample of the tree.

## Decision

### What to run

- **A start is a command line,** started directly with no shell, with empty standard input, in its own process group (Unix) or job object (Windows). The caller may set the working folder and change the environment, which is inherited unless cleared.
- **Output goes to a file, never to a pipe,** so a process that still holds it cannot hold the caller.
  - Standard output: `Keep` (the default) keeps a command's to read when it ends, and discards a service's; `Inherit` gives it to the caller's; `Discard` sends it to the system's null device (`/dev/null`, or `NUL` on Windows) through `Stdio::null`, for a command, a streamed command and a service alike. With `Discard`, `Execution::stdout` is empty and `execute_streaming` hands the caller no bytes, so a caller times a command that prints a great deal without holding its output. The command line does not change, and the fake program keeps nothing for `Discard`, as the real one does.
  - Standard error: `Inherit` (the default); `Tail`, a file whose last 64 KiB can be read at any time; or `Append(path)`, the end of the caller's file, made owner-only when it is not there, whose last 64 KiB are read the same way.

### Two shapes of start

- **`execute`:** a command that runs to its end, with an optional time limit. It returns the exit code (none for a signal or the limit), the time, whether the limit was reached, the standard output, the tail of standard error, and the peak memory.
- **`execute_streaming`:** the same, and what the command writes on standard output is handed to the caller while it runs, in order, in pieces of any size. Every byte written before it ended, was stopped or was interrupted is handed before the call returns. The default hands the whole output once at the end; the process adapter overrides it and reads its file through a second handle at each poll (every 5 ms).
- **`start`:** a program that keeps running. Its handle reports whether it still runs, its memory now, the tail of its standard error, and its process id while it has not been reaped (`None` by default, and from a fake). `stop` stops it and returns what it used. Dropping the handle stops it too.

### Stops

- **Every process ends with its start.** What a command leaves running when it ends is stopped. A time limit or a stop ends the whole group: on Unix SIGTERM to the group, then SIGKILL to what remains when the first process has ended or the grace time (5 s unless set) has passed. On Windows the job is ended at once.
- **Interruption:** the caller passes a flag it sets on Ctrl-C. A wait ends, the group is stopped, and the call returns `Interrupted`.

### Readiness

- **sequester waits; the caller's probe decides.** `wait_ready` polls a probe at a fixed interval until it answers yes, the service exits, or a limit passes. The probe is given the time left, and should not wait longer. The core knows no way of being ready.

### Memory

- **The program's own process:** its peak resident memory on every system, and on macOS its lifetime peak physical footprint, which counts the GPU memory it held. A reading while it runs is resident memory now, and on macOS the footprint now. For a command on macOS, `peak_memory` is the kernel's `ru_maxrss` described in Context.
- **The group, at a stop:** the sum of the lifetime peak of every process of the group that runs when the stop begins: resident memory on Linux and Windows, footprint on macOS. Each peak is exact; the sum is an upper bound of the group's peak. A process that ended before the stop, or left the group, is not counted. Processes that could not be read are counted in `group_unread`, never guessed.
- **A command's tree footprint on macOS.** `Execution` has `tree_peak_footprint`: the largest, over the samples taken while the command runs, of the sum of the physical footprint of its first process and of every process that is its descendant by parent process id at that sample. `None` on other systems, whose group figures above are unchanged. The command's own `peak_memory` is unchanged, and the command's JSON output carries the new field, with its schema and snapshot.
  - **Sampling** is in the wait loop's existing poll (every 5 ms, ADR b3wp), with no thread of its own.
  - **Footprint** is the current physical footprint (`ri_phys_footprint`, from `proc_pid_rusage`), the figure the kernel reports as memory for a process on macOS. It counts memory the process holds on the GPU, which resident memory does not.
  - **Descendants** are found with `proc_listchildpids`, breadth first, from the first process. A walk visits at most 4096 processes per sample, so it stays bounded.
  - **It is a lower bound** of the tree's real peak. It misses a process that starts and ends between two samples, and a descendant whose parent ended before a sample. The error is stated, not hidden: a product records the figure as sampled, at 5 ms. A process that cannot be read at a sample is left out of that sample's sum.
- **A figure a system cannot give is absent, never zero.**

### Errors

- **Cases a caller can match:** no program, not started (not found, not allowed, other, with the system's error as its source), interrupted, and a failure of the machine. A time limit or a non-zero exit is not an error. The errors carry no flag or command.

### Code

- **Only the process adapter has `unsafe` code.** A test keeps it so.

### How it is checked

- **Contract, for the real program and the fake one alike:** a command that prints with `Discard` ends with an empty `stdout`, its exit code and its peak memory; a streamed one hands no bytes. A start keeps `Discard` once it is set.
- **Tree footprint:** a test with a known child (a process that holds a known amount of memory) shows the figure is within a bound, and a test with a process that exits between samples shows it is a lower bound and not more.

## Consequences

**Positive**
- Every rule the code follows is stated in this repository, and the code's references point here.
- Products that used ampoule's supervisor get the same behaviour, so their tests pass unchanged after the switch.
- A caller times a command that prints a great deal without holding its output.
- A measurement of a sandbox on macOS includes a process that left its group, such as a VM's runner.

**Negative**
- The rules are restated once more, and ampoule's ADRs keep the history. A reader who wants why a rule was first chosen, and the alternatives then rejected, follows ampoule's ADRs.
- One more variant of `Stdout` for every caller that matches on it.
- On macOS, the poll loop does one tree walk per 5 ms while a command runs.
- Products that recorded `peak_memory` on macOS (ledgerbook's) need the difference stated: it covers descendants, but is the largest peak of one process, not a sum.

## Alternatives considered

- **Link to ampoule's ADRs instead of restating them.** Sequester would depend on another product's repository for its own decisions, and ampoule would keep decisions about code it no longer has. Rejected.
- **Copy ampoule's ADRs into this repository with their numbers.** Each would carry the context of a sandbox product, and the numbers would clash with this home's. Rejected.
- **The caller reads `Keep` and drops the bytes.** The output is still read into memory at the end. Rejected.
- **`Stdout::Inherit`, with the caller sending its own output to `/dev/null`.** That changes the caller's output for everything else too. Rejected.
- **The group's sum at the end of the run, for a command's tree on macOS.** It misses the VM's runner, and a process that ends before the end is lost. Rejected.
- **Lifetime peaks of each process.** A process that has ended is reaped and its peak leaves with it, so the sum misses it too. Rejected.
- **A sampling thread.** A second loop with its own timing, where the wait loop already polls every 5 ms. Rejected.
- **Resident memory instead of footprint.** It leaves out memory the kernel counts for a process on macOS, such as GPU memory, and so understates a VM. Rejected.
