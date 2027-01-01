# State: src

Stage: public.

## Architecture
- `chrysopoet/proc/execution-and-measurement` [design]: Process execution, event-driven exit waits, shutdown and memory measurement — `poet-proc-process` (the sole crate permitted `unsafe`) implements the `Program` port defined in `chrysopoet/proc/process-supervision`:
- `chrysopoet/proc/process-supervision` [product]: poet-proc: cross-platform process supervision library and CLI — `poet-proc` is a standalone, zero-internal-dependency process supervisor for macOS, Linux, and Windows. It starts commands and foreground services in isolated process groups (Un...

## Plan
- Blocked: chrysopoet/proc/weak-ordering-queue-audit

## Open Questions
- Q1

