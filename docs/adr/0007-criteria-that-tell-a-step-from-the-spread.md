---
number: 0007
title: "Criteria for ADR 0005 that tell a step from the spread of the floor"
type: piece
status: Approved
date: 2026-12-09
amends: [0006]
needs: [0005, 0006]
---
# ADR 0007: Criteria for ADR 0005 that tell a step from the spread of the floor

Proposed on 2026-12-09.

## Context

[ADR 0006](0006-the-criteria-of-0005-relative-to-the-start-up-floor.md) judges [ADR 0005](0005-a-command-ends-when-it-ends.md) against a floor measured in the same batch. It has three criteria, each with a limit:

1. the median `wall_time` of `true` is within 0.75 ms of the median of `/bin/echo`;
2. no run of `true` is more than 2 ms above that median;
3. the median of `sleep 0.01` is within 3 ms of 10 ms plus the median of `sleep 0`.

ADR 0006 read them from two batches of 20 runs a cell. To see whether a run above the 2 ms limit is rare or part of the spread, the same cells (measurement `exit-wait-floor`) were run 100 times each, interleaved, on 2026-12-09 on an Apple M5 Pro with macOS 27.2.1. Two batches used sequester with ADR 0005 (after). One used sequester just before it (before), built from the commit before ADR 0005, with the same ledgerbook. Figures in ms, read with ledgerbook:

| Batch | Build | Runs a cell | Median of `echo` | 1: `true` − `echo`, medians | 2: largest `true` − median of `echo` | Runs of `true` > 2 ms above | 3: `sleep 0.01` − 10 − `sleep 0` |
|---|---|---|---|---|---|---|---|
| `20261209T150157-1cd1` | after | 20 | 3.30 | +0.25 | +0.54 | 0 | not run |
| `20261209T150426-6785` | after | 20 | 4.29 | +0.41 | +0.98 | 0 | +2.49 |
| `20261209T152226-b8d2` | after | 100 | 4.71 | **+1.00** | **+2.68** | 4 | +2.35 |
| `20261209T152505-fd17` | after | 100 | 4.60 | **+0.89** | **+2.79** | 2 | +2.62 |
| `20261209T152448-30b6` | before | 100 | 6.82 | +5.39 | +6.66 | 60 | +2.58 |

What the batches show:

- **Criteria 1 and 2 of ADR 0006 are not met in either batch of 100 runs.** Both batches of 20 met them.
- **The misses are the spread of the floor, not a step.** `echo` itself has runs more than 2 ms above its own median (2 and 1 of 100), and its largest run lies 2.40 and 2.20 ms above that median. A median of `true` 0.9 to 1.0 ms above `echo` is the difference between two programs, not a check: a copy of `true` outside the system folders lies 2.05 and 2.13 ms above `echo`. In the after batches, the runs of `true` lie between 3.5 and 7.4 ms, and no two neighbouring runs are more than 0.6 ms apart.
- **A step looks different.** Before ADR 0005, the runs of `true` split into two groups, 6.5 to 7.1 ms and 11.6 to 13.5 ms, with a gap of 4.6 ms and nothing in it. Criterion 1 then reads +5.4 ms and criterion 2 +6.7 ms: about one step of 6 ms.
- **Criterion 3 does not tell a step from none.** It reads +2.58 before and +2.35 to +2.62 after. With the old poll, `sleep 0` and `sleep 0.01` were both seen at a check, so the 10 ms between them stayed about 10 ms. The criterion does show that the wait adds nothing to a longer command. It does not show that the step is gone.
- **The largest run grows with the number of runs.** A limit on the largest run is a limit for a batch of a given size.

## Decision

These are candidate criteria for the owner to choose from. They replace those of ADR 0006 once one set is approved. Each is read in one batch, with 100 runs a cell, from the median and the range that `ledgerbook summary` and `ledgerbook report` print.

- **The median `wall_time` of `true` is within 1.5 ms of the median of `/bin/echo`:** a quarter of a step, and half again the worst of the after batches (+1.00). Read: +0.25 to +1.00 after, +5.39 before.
- **No run of `true` is more than 3.5 ms above the median of `/bin/echo`:** just over half a step, and a quarter above the worst of the after batches (+2.79). Read: up to +2.79 after, +6.66 before (60 of 100 runs).
- **The median of `sleep 0.01` is within 3 ms of 10 ms plus the median of `sleep 0`,** as in ADR 0006. It is kept as the check that the wait adds nothing to a longer command, and is not counted as evidence that the step is gone.
- **The batch has 100 runs a cell.** A smaller batch reads a smaller largest run, so its figures are not compared with these limits.

ADR 0006's own text is not changed. What it said stays, and these batches show where it falls short.

The clock is not moved, as ADR 0006 decided.

## Consequences

- The criteria pass when the step is gone and fail when it is there, with room on both sides. The after batches read up to 1.0 and 2.8 ms against limits of 1.5 and 3.5 ms, and the before batch reads 5.4 and 6.7 ms. The before batch reads 5.4 and 6.7 ms.
- A busier machine moves the floor, and the criteria move with it, because both sides are measured in the same batch.
- A batch of 100 runs a cell takes about 30 seconds, against 6 for 20.

## Alternatives considered

- **Keep ADR 0006's limits, with 20 runs a cell.** A batch of 20 meets them. A batch of 100 on the same machine does not, so whether the check passes depends on the size of the batch. Rejected.
- **A share of runs above a limit, such as "at most 5 of 100 runs of `true` more than 2 ms above `echo`."** This fits the spread better than the largest run. But `ledgerbook summary` prints no shares or percentiles, so the figure would be counted outside ledgerbook. Rejected for now. It becomes the better candidate if ledgerbook learns to print one.
- **Read the step itself, as a gap in the runs of `true`.** This is the most direct test, but no ledgerbook output shows a gap. Rejected for the same reason.
- **Drop criterion 3.** It does not detect the step. But it is the only one that would catch a wait that adds time to a command that is not short. Kept, with its role stated.

## Open questions

- Which set the owner approves: the two limits above, other limits, or a share of runs once ledgerbook can print one.
