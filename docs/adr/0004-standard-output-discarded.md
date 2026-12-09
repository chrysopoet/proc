---
number: 0004
title: "Standard output discarded: Stdout::Discard"
type: piece
status: Approved
date: 2026-12-09
amends: []
needs: [0002]
---
# ADR 0004: Standard output discarded: Stdout::Discard

Approved by the owner on 2026-12-09.

## Context

A start sends a program's standard output to one of two places ([ADR 0002](0002-the-supervisor-as-it-comes.md)):

- **`Stdout::Keep`** writes it to a file, which is read into `Execution::stdout` when a command ends.
- **`Stdout::Inherit`** passes it to the caller's own standard output.

A caller that only wants a command's time, exit code and peak memory has no third choice. With `Keep`, everything the command printed is read into memory at the end. With `Inherit`, it is mixed into the caller's own output. On 2026-12-09 another product needed exactly this: a measurement that times a command without reading what it prints.

## Decision

- **`Stdout::Discard`** sends standard output to the system's null device (`/dev/null`, or `NUL` on Windows), through the standard library's `Stdio::null`, for a command, a streamed command and a service alike.
  - `Execution::stdout` is empty.
  - `execute_streaming` hands the caller no bytes.
- **`Keep` stays the default.** The command line does not change.
- **The fake program in the testkit** keeps nothing for `Discard`, as the real one does.

### How it is checked

- **Contract, for the real program and the fake one alike:** a command that prints with `Discard` ends with an empty `stdout`, its exit code and its peak memory. A streamed one hands no bytes to the caller.
- **Unit:** a start keeps `Discard` once it is set.

## Consequences

**Positive**
- A caller times a command that prints a great deal without holding its output.

**Negative**
- One more variant for every caller that matches on `Stdout`.

## Alternatives considered

- **The caller reads `Keep` and drops the bytes.** The output is still read into memory at the end. Rejected.
- **`Stdout::Inherit`, with the caller sending its own output to `/dev/null`.** That changes the caller's output for everything else too. Rejected.

## Open questions

None.
