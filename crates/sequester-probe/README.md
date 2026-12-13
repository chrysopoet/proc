# sequester-probe

The probes of a network service: `NetProbe`, an adapter of the [`sequester`](../sequester/README.md) `Probe` port ([ADR s4fz](../../docs/adr/2026-12-07-145946-s4fz-sequester-the-process-supervisor.md)). It depends on `sequester` only, and on nothing outside: the HTTP request is written by hand over a TCP stream.

## Interface

| Item | Is |
|---|---|
| `NetProbe::parse(text)` | Reads a probe: `tcp:PORT`, `tcp:HOST:PORT` or `http://HOST[:PORT][/PATH]`. An IPv6 host is in brackets |
| `NetProbe` | `Tcp { host, port }`: ready when a connection opens. `Http { host, port, path }`: ready when a GET of the path is answered with a 2xx status. It implements `Probe` |
| `ProbeError` | Why a text was refused: its `kind` (`UnknownKind`, `HttpsUnsupported`, `NoHost`, `BadPort`, `BadCharacter`) and the text `given` |
| `PATTERN` | The JSON Schema pattern of a probe's text, which matches exactly what `parse` reads; a property test keeps the two equal |
| `status_of(answer)` | The status code of an HTTP answer's first line |

## Rules

- The host is `127.0.0.1` unless named, and HTTP's port is 80. A text is printable ASCII only.
- No redirects and no TLS: a health endpoint on this machine is plain HTTP. A caller that needs more gives its own `Probe`.
- One attempt takes no longer than the time the wait has left, nor than `ATTEMPT` (2 s), so a service that accepts and never answers does not hold the wait.

## Example

```rust
use sequester::Probe;
use sequester_probe::NetProbe;

let mut probe = NetProbe::parse("http://127.0.0.1:8080/health")?;
let ready = probe.ready(std::time::Duration::from_secs(1));
# Ok::<(), sequester_probe::ProbeError>(())
```
