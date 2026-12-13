+++
id = "g3jt"
title = "The process-tree footprint of a command on macOS"
date = 2026-12-09
needs = ["s4fz", "k6dh"]
amends = ["s4fz"]
supersedes = []
+++
# ADR g3jt: The process-tree footprint of a command on macOS

Proposed on 2026-12-09 and approved by the owner on 2026-12-09. It amends [ADR s4fz](../1-product/s4fz-sequester-product.md) in one statement: on macOS, a command's `peak_memory` includes the processes below it, so the sentence that says it does not is wrong there. The rest of ADR s4fz stands.

## Context

[ADR k6dh](../2-design/k6dh-the-supervisor-as-it-comes.md) gives a service's group the sum of its processes' peak footprints on macOS, and [ADR s4fz](../1-product/s4fz-sequester-product.md) says a process that leaves its group is neither stopped nor counted there, to be solved when a product needs it.

A product now needs it. A measurement of a sandbox that runs a microVM must include the VM's own process, `ampoule-krun-runner`. Probed on 2026-12-09 on macOS 27.2.1 during a run of `ampoule vm run`: the runner is a child of `ampoule`, and it has its own process group, not the one `ampoule` was started in. A group sum therefore misses the VM. A command also has no group figure at all: `Execution` carries only the command's own `peak_memory`, which is resident memory of its first process.

Found while testing this decision, on 2026-12-09: on macOS a command's `peak_memory` is the `ru_maxrss` that `wait4` returns, and the kernel reports there the largest of the process and the processes it waited for. A shell that started a `perl` holding 200 MiB reported 423 MB for both, as `/usr/bin/time -l` does. So on macOS `peak_memory` already includes the processes below the command, and [ADR s4fz](../1-product/s4fz-sequester-product.md)'s "a process it started is not counted" does not hold there. Its figure is the largest of one process or its descendants at their own peaks, not a sum and not a sample of the tree. Products that recorded it on macOS (ledgerbook's `peak_memory`) need the difference stated.

## Decision

A command run on macOS gets a `tree_peak_footprint`: the largest, over the samples taken while it runs, of the sum of the physical footprint of its first process and of every process that is its descendant by parent process ID at that sample.

- **Sampling.** Each sample is taken in the wait loop's existing poll, every 5 ms (ADR b3wp), with no thread of its own.
- **Footprint.** The current physical footprint (`ri_phys_footprint`, from `proc_pid_rusage`), the figure the kernel reports as memory for a process on macOS. It counts memory the process holds on the GPU, which resident memory does not.
- **Descendants.** Found with `proc_listchildpids`, breadth first, from the first process. A walk visits at most 4096 processes per sample, so it stays bounded.
- **Other systems.** `None`. Linux and Windows keep their group figures in ADR k6dh, unchanged.
- **Lower bound.** The figure is a lower bound of the tree's real peak. It misses a process that starts and ends between two samples, and a descendant whose parent ended before a sample, because it is then no longer found below the first process. The error is stated, not hidden: a product records the figure as sampled, at 5 ms.
- **A process that cannot be read** at a sample is left out of that sample's sum.

The command's own `peak_memory` is unchanged.

## Consequences

- `Execution` gets one field, `tree_peak_footprint`, and the CLI's JSON output gets it too, with its schema and snapshot.
- The poll loop does one tree walk per 5 ms on macOS while a command runs. Its cost is measured before it is accepted, as the principles require for a hot path, and the measurement is recorded with ledgerbook.
- A test with a known child (a process that holds a known amount of memory) shows the figure is within a bound, and a test with a process that exits between samples shows it is a lower bound and not more.

## Alternatives considered

- **The group's sum at the end of the run.** Measured to miss the runner, and a process that ends before the end is lost.
- **Lifetime peaks of each process.** A process that has ended is reaped and its peak leaves with it, so the sum misses it too.
- **A sampling thread.** A second loop with its own timing, where the wait loop already polls every 5 ms.
- **Resident memory instead of footprint.** It leaves out memory the kernel counts for a process on macOS, such as GPU memory, and so understates a VM.
