# sequester-consumer

A stand-in for a product that starts programs. It has no code: its tests are the code. They use the library crates [`sequester`](../sequester/README.md), [`sequester-process`](../sequester-process/README.md) and [`sequester-probe`](../sequester-probe/README.md) only, never the command, so anything that only the command knows shows up as a test that cannot be written.

## What the tests do

1. Run a command with a time limit, and read its exit code, its output and its peak memory.
2. Start a server, wait with their own probe until it is ready, read its memory now and the tail of its standard error, and stop it.
3. Keep a server, found ready by the library's TCP probe, for as long as a command runs against it, and read when it was ready, how the command ended and what the server used.

It is also the shortest example of how a product uses sequester: read `tests/consumer.rs`.
