# sequester

Supervisor. Keeps watch over a program while it runs: starts it, waits until it is ready, stops it and everything it started at a time limit, and reports how it ended, how long it took and its peak memory.

Part of the [chrysopoet](https://github.com/chrysopoet) family. Stage: incubating ([ADR 0001](docs/adr/0001-sequester-product.md)).

## Golden path

```sh
sequester run --timeout 10s -- sh -c 'echo hello'      # its output, then the report on standard error
sequester run --json --timeout 1s -- sleep 5           # stopped at its limit: "timed_out": true
```

A server is watched with `run --ready tcp:PORT`, and kept for as long as a command runs with `with`: see `sequester --help`. `sequester schema` prints the shape of every `--json` output and every error code. Another product uses the libraries, not the command: see [`sequester-consumer`](crates/sequester-consumer/README.md).

## Parts

| Component | Is |
|---|---|
| [`sequester`](crates/sequester/README.md) | The core: what to run, the `Program` port, waiting until a service is ready, serving, the errors |
| [`sequester-process`](crates/sequester-process/README.md) | The adapter that starts, watches and stops programs on this machine |
| [`sequester-probe`](crates/sequester-probe/README.md) | The probes of the command: a TCP connection, or a plain HTTP GET |
| [`sequester-testkit`](crates/sequester-testkit/README.md) | A fake program that fails on demand, and the contract every `Program` passes |
| [`sequester-cli`](crates/sequester-cli/README.md) | The `sequester` command |
| [`sequester-consumer`](crates/sequester-consumer/README.md) | A test of using sequester as another product would |

## Decisions

The design is recorded in [`docs/adr/`](docs/adr/). Start with [ADR 0001](docs/adr/0001-sequester-product.md).

## Build and test

```sh
cargo install --path crates/sequester-cli    # puts `sequester` on your PATH
cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

Every test needs only the machine, and none needs a model or the internet.
