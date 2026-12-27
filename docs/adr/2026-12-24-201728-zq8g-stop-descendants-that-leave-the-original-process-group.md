# ADR chrysopoet/sequester/zq8g: Stop descendants that leave the original process group

## Context

The work on “A process that leaves its group is stopped” needs a clear condition for completion.

## Decision

On macOS and Linux, before cancelling a live command or stopping a live service, follow parent links to find descendants outside its group. Check birth times and signal only individual processes. Verify interruption and service escalation with a child in a new session and an unrelated control. A descendant already reparented before the scan can escape.

## Consequences

The fixture confirms the descendant has stopped after cancellation and that an unrelated control process remains alive.
