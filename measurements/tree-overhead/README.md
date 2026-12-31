# Process-tree sampling overhead

Measures the overhead of sampling the process tree every 5 ms during `poet-proc run` wait loops on macOS.

## Inputs

- A baseline `poet-proc` release binary (built before the change under test) passed via `POET_PROC_BEFORE`.
- The candidate release binary built from this checkout at `target/release/poet-proc`.
- Two workloads: `true` (short process lifetime) and `sleep 0.5` (sustained 5 ms polling).

## Execution

Run from the `poet-proc` checkout root with `ledgerbook` on `PATH`:

```sh
cargo build --release --offline --locked -p poet-proc-cli
POET_PROC_BEFORE=/path/to/baseline/poet-proc ledgerbook spec check measurements/tree-overhead/spec.toml
POET_PROC_BEFORE=/path/to/baseline/poet-proc ledgerbook spec run measurements/tree-overhead/spec.toml
```

## Validation

The spec runs 2 warmup iterations and 30 interleaved repeats across all four cells (`before-true`, `after-true`, `before-sleep`, `after-sleep`) with a 1-minute per-cell timeout. Verify both binaries exit 0 on `true` and `sleep 0.5` before comparing median wall-clock duration and peak memory between matched `before-*` and `after-*` cells.
