+++
id = "chrysopoet/sequester/execution-and-measurement"
area = "design"
needs = ["chrysopoet/sequester/process-supervision"]

[[claim]]
id = "c1"
text = "A sampling round sums current worker readings, rejects incomplete resident totals and leaves unavailable sharing and footprint counters unknown."
check = "test crates/sequester-consumer/tests/timeline.rs::staggered_peaks_do_not_add_and_sharing_is_not_inferred"

[[claim]]
id = "c2"
text = "The host timeline distinguishes parent exit, last child exit, confirmed group release and final sample coverage."
check = "test crates/sequester-consumer/tests/timeline.rs::parent_exit_does_not_release_a_live_or_unobserved_child"

[[claim]]
id = "c3"
text = "The fixture confirms the descendant has stopped after cancellation and that an unrelated control process remains alive."
check = "test crates/sequester-process/tests/system.rs::separate_session_shutdown"
+++
# Process execution, event-driven exit waits, shutdown and memory measurement

## Current State

`sequester-process` (the sole crate permitted `unsafe`) implements the `Program` port defined in `chrysopoet/sequester/process-supervision`:

- **Direct execution and pipe-free I/O:** commands start directly without a shell, with empty stdin, in their own process group (Unix) or job object (Windows). Output goes to files rather than pipes so lingering descendants cannot block reads: stdout supports `Keep`, `Inherit`, or `Discard` (`/dev/null` or `NUL`); stderr supports `Inherit`, `Tail` (last 64 KiB), or `Append(path)` (owner-only file, last 64 KiB readable). `execute_streaming` reads the stdout file through a second handle every 5 ms and delivers all written bytes before returning.
- **Event-driven exit wait:** command completion sleeps on OS exit events rather than polling timers — `kqueue` (`EVFILT_PROC` / `NOTE_EXIT`) on macOS, `poll` on `pidfd_open` on Linux 5.3+, and `WaitForSingleObject` on Windows — with a 5 ms timeout to drive streaming, deadline checks, interruption checks, and macOS tree sampling. `elapsed` is recorded immediately upon exit wakeup (including spawn overhead) before reaping. Older Linux kernels without `pidfd_open` (`ENOSYS`) fall back to 5 ms polling (exercised in tests via a forced switch).
- **Shutdown and escaped descendants:** normal command exit cleans up its process group; timeout/interruption kills immediately. Service stop sends `SIGTERM` and escalates to `SIGKILL` after root exit or grace expiry; Windows terminates the job object immediately. Before cancellation or service stop on macOS and Linux, the supervisor walks up to 4,096 descendants from the live root via parent links, checks birth times (and uses Linux pidfds when available), and individually signals descendants that left the original process group (already-reparented descendants can still escape). Linux callers can opt into `System::kill_on_parent_exit()` (`PR_SET_PDEATHSIG` with `SIGKILL` and pre-exec reparenting check).
- **Memory accounting (absent, never zero):**
  - Process `peak_memory` is `Option<u64>` (`None` when unreadable or zero after reaping, e.g., under Wine; `null` in JSON, `unknown` in text). Unix uses `wait4` `ru_maxrss`; macOS services also read lifetime peak physical footprint (`ri_phys_footprint`, including GPU memory).
  - Linux services attempt attachment to a dedicated cgroup v2 child and prefer `memory.peak` (`cgroup_v2`); fallback sums readable group members (`resident_sum` on Linux/Windows, `footprint_sum` on macOS) alongside `group_unread` counts.
  - macOS commands report `tree_peak_footprint` (`tree_peak_footprint_bytes` in JSON), sampled every 5 ms via breadth-first `proc_listchildpids` (capped at 4,096 processes) and `proc_pid_rusage` physical footprint; documented explicitly as a sampled lower bound that misses sub-5 ms or reparented descendants.
  - Host timeline accounting distinguishes parent exit, last child exit, confirmed group release, and final sample coverage without adding staggered peaks or inferring unavailable sharing counters.

## Rationale & Trade-offs

- **File-backed output instead of pipes** guarantees a leaking child holding stdout/stderr open cannot hang the supervisor, even without a timeout.
- **OS exit notifications (`kqueue`/`pidfd`/`WaitForSingleObject`)** eliminate the ~6 ms quantization steps observed under 5 ms timer polling while keeping 5 ms wakeups for streaming and timeout handling without spinning a CPU core or spawning extra wait threads. Measured floor criteria (`exit-wait-floor`, 100 interleaved runs/cell): `true` median within 1.5 ms of `/bin/echo` median, max `true` within 3.5 ms above `/bin/echo` median, and `sleep 0.01` median within 3 ms of `10 ms + median(sleep 0)`.
- **Optional `peak_memory` (`None` on refused/zero post-exit reads)** upholds "absent, never zero" under Wine where `TerminateJobObject` drops counters (observed in 40/90 reads), avoiding silent bogus zeros or spurious machine errors (resolves question `Q1`).
- **Bounded descendant walk with birth-time/pidfd checks** cleans up processes that call `setsid` to leave the group without risking PID-reuse kills of unrelated processes.

## Verification

- `c1`: `cargo test --locked -p sequester-consumer --test timeline staggered_peaks_do_not_add_and_sharing_is_not_inferred`
- `c2`: `cargo test --locked -p sequester-consumer --test timeline parent_exit_does_not_release_a_live_or_unobserved_child`
- `c3`: `cargo test --locked -p sequester-process --test system separate_session_shutdown`
- Additional coverage: exit-wait 10 s timeout wakeup test, forced polling-fallback test, Linux `PR_SET_PDEATHSIG` contract (`crates/sequester-process/tests/parent.rs`), and macOS tree footprint bounds tests.
