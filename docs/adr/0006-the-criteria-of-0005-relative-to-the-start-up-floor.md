---
number: 0006
title: "The measured criteria of ADR 0005, relative to the start-up floor"
type: piece
status: Proposed
date: 2026-12-09
amends: [0005]
needs: [0005]
---
# ADR 0006: The measured criteria of ADR 0005, relative to the start-up floor

Proposed on 2026-12-09.

## Context

[ADR 0005](0005-a-command-ends-when-it-ends.md) made a command's wait sleep on the child's exit, and set three absolute criteria for its measurement: the median `wall_time` of `true` below 3 ms, no run of `true` at 5 ms or above, and the median of `sleep 0.01` between 10 and 13 ms.

It was built and measured with ledgerbook on 2026-12-09 on an Apple M5 Pro, macOS 27.2.1 (20 runs each, interleaved, before and after). Medians in ms:

| Command | Before | After |
|---|---|---|
| `true` | 6.48 | 3.91 |
| `sleep 0.01` | 19.2 | 16.3 |

The steps of about 6 ms are gone, and the largest run of `true` is 4.5 ms. A second batch on a warmer machine (`exit-wait-floor`, with `sleep 0` and `sleep 0.01` added) read `/bin/echo` 4.29, `true` 4.70 (largest 5.27), `sleep 0` 5.09 and `sleep 0.01` 17.58: the floor moves by about 1 ms between batches, so a criterion is read against a floor measured in its own batch. The other two criteria cannot be met, because the clock starts before the command is spawned, and starting and ending the cheapest system program costs 3.1 to 3.6 ms on this machine (`exit-wait-floor`: `/bin/echo` 3.30, `true` 3.56, a copy of `true` outside the system folders 4.52, `sh -c :` 8.03). The absolute figures of ADR 0005 assumed a lower floor than the machine has.

## Decision

- **The criteria of ADR 0005 are replaced** by ones relative to the floor, measured in the same batch:
  - the median `wall_time` of `true` is within 0.75 ms of the median of `/bin/echo`;
  - no run of `true` is more than 2 ms above that median, where a step is 6 ms (this replaces "no run at 5 ms or above", which a warm machine's start-up alone can cross: 5.27 ms against a floor of 4.29 ms in the same batch);
  - the median of `sleep 0.01` is within 3 ms of 10 ms plus the median of `sleep 0`, the slack being the timer's wake-up (2.5 ms in the same batch).

- **The clock does not move.** `elapsed` stays the time from starting the command until it ended, spawn included.

## Consequences

- The criteria say what the change did: the step is gone, and what is left is the cost of starting a program.
- A caller who times commands of a few milliseconds knows the floor is part of every figure, and can measure it with the same spec.

## Alternatives considered

- **Start the clock after `spawn`.** It would meet the absolute figures, but it changes what `elapsed` means and hides a real cost from the caller. Rejected.
- **Keep the absolute criteria.** The machine rules them out. Rejected.

## Open questions

None.
