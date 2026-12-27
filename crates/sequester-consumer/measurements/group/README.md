# Two-worker counters on macOS

Use a private scratch directory as TMPDIR. From the repository root run
`cargo test -p sequester-consumer --test timeline`, build with
`cargo build -p sequester-consumer --example group_sample` and run
`ledgerbook spec run crates/sequester-consumer/measurements/group/spec.toml`.
Release the scratch directory after the run. Nine cases leave 144 MiB of
fixture files there. Each worker maps up to 16 MiB plus interpreter overhead.

Both workers touch the same file. One arm dirties a private copy in the
second process. Another alternates mappings. With both workers held at a
barrier, read current RSS and physical footprint in sequence. Report the
maximum sum across two rounds for each counter. These are sampled lower
bounds. They exclude the coordinator, include interpreter overhead and cannot
establish unique shared bytes. Check the original file stays unchanged.
