# sequester-testkit

Test support for the [`sequester`](../sequester/README.md) `Program` port. It depends on `sequester` only.

## `Fake`

A `Program` that runs nothing. The program name says what it does, so a test can make it fail on demand:

| Program | As a command | As a service |
|---|---|---|
| `exit CODE [STDOUT [STDERR]]` | exits with the code | has exited with the code |
| `crash` | killed by a signal | has been killed by a signal |
| `sleep` | runs until its limit, or until interrupted | runs until stopped |
| `say STDERR` | exits 0 | runs, with the text in its tail |
| `talk TEXT` | writes the text on standard output, then as `sleep`; streamed, the text is handed before the limit | as `sleep` |
| `stubborn` | as `sleep` | runs; its stop fails |
| `hold MEGABYTES FILE` | as `sleep` | creates the file, runs until stopped, and reports the megabytes as its group's memory |
| `forgets` | exits 0 with no peak memory, as when the system no longer gives it | runs until stopped; its stop reports no peak memory |
| `denied` | not allowed to start | not allowed to start |
| anything else | not found | not found |

## The contract

`contract::Subject` describes, for one `Program`, how to make each kind of program the cases need. `contract!(subject)` writes one test for each case:

```rust
sequester_testkit::contract!(MySubject);
```

Every implementation passes the same cases, the fake and [`sequester-process`](../sequester-process/README.md) alike: exit code and output, the tail of standard error, a program that is not found, a time limit, a service's state, memory and stop, the memory of a service's child in its group's figure, a service that exits, waiting until ready, interruption, a streamed command's output handed whole and handed up to its time limit ([ADR k6dh](../../docs/adr/2026-12-07-215625-k6dh-how-a-program-is-run-stopped-and-measured.md)), and serving: a ready service watched until its limit, one that exits first reported as not ready, and a command run while a ready service is kept ([ADR s4fz](../../docs/adr/2026-12-07-145946-s4fz-sequester-the-process-supervisor.md)).
