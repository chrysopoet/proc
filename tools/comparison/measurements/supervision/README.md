# Service supervision comparison

One fresh, offline ARM Linux guest per Ledgerbook trial. The service
touches 8 MiB and starts a worker that touches 24 MiB, publishes its PID,
then sleeps one second. `poet-proc` and process-wrap stop the service after
a 5 ms readiness poll. Hyperfine allows natural completion to measure
peak RSS. Its RSS and the cgroup charge measure different quantities.
Guest startup is outside readiness time. Do not rank tools by outer
wall time. Only the systemd trial boots a service manager, in a nested
PID namespace. It starts the timer after boot and uses the same poll.
The transient service finishes naturally under systemd-run --wait.
Its charge is memory.peak read at readiness, before the unit disappears.
The other arms use the guest root cgroup as parent. A service with a
populated leaf cgroup may lack delegated memory accounting underneath.

From tools/comparison, use a leased scratch directory for GUEST and builds.
The guest must support delegated cgroup v2 memory accounting. With the
ARM musl target and linker configured, run

```sh
export CARGO_TARGET_DIR="$TMPDIR/build"
export GUEST="$TMPDIR/guest"
mkdir -p "$GUEST"
cp measurements/supervision/guest.sh "$GUEST/"
smolvm machine run --net --block-private -I debian:trixie-slim --init 'apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends systemd dbus >/dev/null' -- systemd-run --version
cargo install --locked --root "$TMPDIR/tools" --target aarch64-unknown-linux-musl --version 2.0.0 hyperfine
cargo build --release --locked --target aarch64-unknown-linux-musl
cp "$TMPDIR/tools/bin/hyperfine" "$CARGO_TARGET_DIR/aarch64-unknown-linux-musl/release/compare" "$GUEST/"
ledgerbook spec check measurements/supervision/spec.toml
ledgerbook spec run measurements/supervision/spec.toml
ledgerbook summary --measurement poet-proc-supervision --batch last --require-completed
```

The online command prepares the cached Debian image once. Check for
systemd 257.13 and the same cached layer before the offline trials.
Run guest.sh only inside a disposable guest. It writes a temporary unit.
The driver rejects an unknown comparator, a missing worker, a surviving
worker, a missing cgroup, partial group sums and invalid RSS units.
Check three completed trials per group and all worker_gone flags.
The signed difference is the sum of peak RSS values minus peak charge.
A short synthetic workload cannot establish general superiority.
