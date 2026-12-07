---
number: 0002
title: "The supervisor as it comes from ampoule: its rules, now sequester's own"
type: decision
status: Approved
date: 2026-12-07
amends: []
needs: [0001]
---
# ADR 0002: The supervisor as it comes from ampoule: its rules, now sequester's own

## Context

[ADR 0001](0001-sequester-product.md) moves the supervisor out of ampoule without a redesign. Its rules were decided in ampoule's ADRs: the supervisor's part of 0001, and 0003 (the memory of a service's group), 0047 (a service names its process), 0048 (standard error to the caller's file) and 0061 (standard output as it is written). A product's decisions travel with it, and a reader of sequester should not need another product's repository to learn why its code is as it is. So they are stated here once, as sequester's own. ampoule records, in its own ADR, that these rules left it.

## Decision

### What to run

- **A start is a command line,** started directly with no shell, with empty standard input, in its own process group (Unix) or job object (Windows). The caller may set the working folder and change the environment, which is inherited unless cleared.
- **Output goes to a file, never to a pipe,** so a process that still holds it cannot hold the caller.
  - Standard output: `Keep` (the default) keeps a command's to read when it ends, and discards a service's; `Inherit` gives it to the caller's.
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

- **The program's own process:** its peak resident memory on every system, and on macOS its lifetime peak physical footprint, which counts the GPU memory it held. A reading while it runs is resident memory now, and on macOS the footprint now.
- **The group, at a stop:** the sum of the lifetime peak of every process of the group that runs when the stop begins: resident memory on Linux and Windows, footprint on macOS. Each peak is exact; the sum is an upper bound of the group's peak. A process that ended before the stop, or left the group, is not counted. Processes that could not be read are counted in `group_unread`, never guessed.
- **A figure a system cannot give is absent, never zero.**

### Errors

- **Cases a caller can match:** no program, not started (not found, not allowed, other, with the system's error as its source), interrupted, and a failure of the machine. A time limit or a non-zero exit is not an error. The errors carry no flag or command.

### Code

- **Only the process adapter has `unsafe` code.** A test keeps it so.

## Consequences

**Positive**
- Every rule the code follows is stated in this repository, and the code's references point here.
- Products that used ampoule's supervisor get the same behaviour, so their tests pass unchanged after the switch.

**Negative**
- The rules are restated once more, and ampoule's ADRs keep the history. A reader who wants why a rule was first chosen, and the alternatives then rejected, follows ampoule's ADRs.

## Alternatives considered

- **Link to ampoule's ADRs instead of restating them.** Shorter, but sequester would depend on another product's repository for its own decisions, and ampoule would keep decisions about code it no longer has. Rejected.
- **Copy ampoule's ADRs into this repository with their numbers.** Each would carry the context of a sandbox product, and the numbers would clash with this home's. Rejected: one ADR states the rules as they are.
