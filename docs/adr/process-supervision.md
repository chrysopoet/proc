+++
id = "chrysopoet/sequester/process-supervision"
area = "product"

[[claim]]
id = "c1"
text = "A library consumer waits for readiness, reads positive resident memory and stops the running service."
check = "test crates/sequester-consumer/tests/consumer.rs::a_server_is_started_waited_for_watched_and_stopped"
+++
# sequester: cross-platform process supervision library and CLI

## Current State

`sequester` is a standalone, zero-internal-dependency process supervisor for macOS, Linux, and Windows. It starts commands and foreground services in isolated process groups (Unix) or job objects (Windows), waits for readiness via caller-supplied probes, measures elapsed wall time and memory, and terminates the process tree cleanly without acting as a restart daemon or sandbox.

- **Library-first core (`sequester`):** zero dependencies; defines the `Program` (`execute`, `execute_streaming`, `start`) and `Probe` ports, `Service` handle, `wait_ready`, `serve`, `serve_while`, `Watch`, and typed errors without CLI wording. Interruptions before readiness return `Interrupted`; during `serve` after readiness they return `Served::Ran` with `End::Interrupted` so resource usage is preserved; during `serve_while`'s command they return `Interrupted` and drop/stop the service.
- **Foreground CLI (`sequester-cli`):**
  - `sequester run [--ready PROBE] [--timeout D] [--json] -- PROGRAM [ARGS...]`
  - `sequester with --ready PROBE [--timeout D] [--server-argc N] [--json] -- SERVER... -- COMMAND...`
  - `sequester schema` prints every JSON output schema, error code table, and exact `input.ready_probe` regex synchronized by property tests with the parser.
  - Exit code `3` (`not_ready`) distinguishes a server that never came up from machine/launch errors (`1`), invalid usage/probes (`2`), and Ctrl-C (`130`); a child command's non-zero exit status is reported in output rather than becoming sequester's exit code.
- **Dependency-free readiness probes (`sequester-probe`):** implements `Probe` for `tcp:[HOST:]PORT` (default `127.0.0.1`) and plain `http://HOST:PORT/PATH` (2xx status line, first line capped at 1 KiB, no redirects/TLS/HTTP-client dependency), bounding each attempt to `min(remaining, 2s)`.
- **Crate boundaries:** `sequester` (pure core), `sequester-process` (OS adapter, the only crate permitted `unsafe`), `sequester-probe` (TCP/HTTP probes), `sequester-testkit` (controllable fake `Program` and shared port contract), `sequester-cli` (thin CLI adapter), and `sequester-consumer` (library-only integration tests). Execution, shutdown, exit-wait timing, and memory accounting are specified in [execution-and-measurement.md](execution-and-measurement.md).

## Rationale & Trade-offs

Keeping process supervision independent of any sandbox lets measurement runners and tools supervise processes and services with one tested platform adapter and shared `unsafe` boundary without inheriting sandbox stage or dependency weight.

- **Foreground-only commands (`run`, `with`) instead of detached `start`/`stop` or a daemon** avoid background watcher state on disk and restart/scheduling complexity; library callers retain full lifecycle control via `Service`.
- **Hand-written TCP/HTTP probes in a separate crate** keep crypto/HTTP client stacks out of the CLI and library core while allowing library callers to supply custom `Probe` implementations.
- **Dedicated exit code 3 (`not_ready`) and reporting child exit codes in output** let automation distinguish readiness failures from launch failures or supervisor usage errors.
- **Cross-platform coverage:** macOS and Linux run full contract suites; Windows builds and runs under Wine (native Windows behavior remains unverified).

## Verification

- `c1`: `cargo test --locked -p sequester-consumer --test consumer a_server_is_started_waited_for_watched_and_stopped`
- Shared `Program`/`serve`/`serve_while` contract tests, probe parser/schema parity property tests, CLI schema snapshot tests, and crate dependency tests run via `cargo test --locked --workspace`.
