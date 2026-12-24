# ADR chrysopoet/sequester/zq8g: Stop descendants that leave the original process group

## Context

The work on “A process that leaves its group is stopped” needs a clear condition for completion.

## Decision

Verify shutdown with a controlled descendant that starts a separate session.

## Consequences

The fixture confirms the descendant has stopped after cancellation and that an unrelated control process remains alive.
