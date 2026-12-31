# State: src

Stage: public.

## Architecture
- `chrysopoet/sequester/execution-and-measurement` [design]: Process execution, event-driven exit waits, shutdown and memory measurement — `sequester-process` (the sole crate permitted `unsafe`) implements the `Program` port defined in `chrysopoet/sequester/process-supervision`:
- `chrysopoet/sequester/process-supervision` [product]: sequester: cross-platform process supervision library and CLI — `sequester` is a standalone, zero-internal-dependency process supervisor for macOS, Linux, and Windows. It starts commands and foreground services in isolated process groups (Un...

## Open Questions
- Q1

