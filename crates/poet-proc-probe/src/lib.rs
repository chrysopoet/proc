//! The probes of a network service (ADR process-supervision): [`NetProbe`], an adapter of
//! poet-proc's
//! `Probe` port that is ready when a TCP connection opens, or when a plain HTTP GET is answered with
//! a 2xx status. The request is written by hand over a TCP stream, so the crate needs no HTTP
//! client, and no network or crypto stack comes with it. A caller that needs more gives its own
//! `Probe`.

// Every public item is documented: a product that depends on poet-proc reads this API in rustdoc.
#![warn(missing_docs)]

use std::fmt;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use poet_proc::Probe;

/// The host a probe asks when it names none: this machine.
pub const DEFAULT_HOST: &str = "127.0.0.1";

/// The longest a probe waits for one attempt, whatever time is left: a connection, or an answer.
/// A service that is not ready is asked again on the next round, so one attempt stays short.
pub const ATTEMPT: Duration = Duration::from_secs(2);

/// The JSON Schema pattern of a probe's text: it matches exactly the texts [`NetProbe::parse`]
/// reads. A host is printable ASCII without `/`, `?`, `:`, `[` or `]`, or an IPv6 address in
/// brackets; a port is 1 to 65535 with no leading zero; a path is printable ASCII.
pub const PATTERN: &str = concat!(
    "^(tcp:((\\[[!-.0->@-Z\\\\^-~]+\\]|[!-.0-9;->@-Z\\\\^-~]+):)?",
    "([1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5])",
    "|http://(\\[[!-.0->@-Z\\\\^-~]+\\]|[!-.0-9;->@-Z\\\\^-~]+)",
    "(:([1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5]))?",
    "([/?][!-~]*)?)$"
);

/// The most bytes of an answer that are read to find its status line.
const STATUS_LINE_BYTES: usize = 1024;

/// What a probe asks, as [`NetProbe::parse`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetProbe {
    /// `tcp:PORT` or `tcp:HOST:PORT`: ready when a connection opens.
    Tcp {
        /// The host, [`DEFAULT_HOST`] when none is named. An IPv6 address is written without its
        /// brackets.
        host: String,
        /// The port.
        port: u16,
    },
    /// `http://HOST[:PORT][/PATH]`: ready when a GET of the path is answered with a 2xx status.
    Http {
        /// The host. An IPv6 address is written without its brackets.
        host: String,
        /// The port, 80 when none is named.
        port: u16,
        /// The path and query, `/` when none is named.
        path: String,
    },
}

/// Why a probe's text was refused. Each case is one a caller can act on; the text that was given
/// is kept for the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeError {
    /// What is wrong.
    pub kind: ProbeErrorKind,
    /// The text that was given.
    pub given: String,
}

/// What is wrong with a probe's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeErrorKind {
    /// It starts with neither `tcp:` nor `http://`.
    UnknownKind,
    /// It is an `https://` URL. A health endpoint on this machine is plain HTTP; a caller that
    /// needs TLS gives its own probe.
    HttpsUnsupported,
    /// It names no host.
    NoHost,
    /// Its port is missing, not a number, or not from 1 to 65535.
    BadPort,
    /// It holds a character that is not printable ASCII, such as a space, which a request line
    /// cannot carry.
    BadCharacter,
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let given = &self.given;
        match self.kind {
            ProbeErrorKind::UnknownKind => write!(
                f,
                "'{given}' is not a probe: it is tcp:PORT, tcp:HOST:PORT or http://HOST[:PORT][/PATH]"
            ),
            ProbeErrorKind::HttpsUnsupported => {
                write!(f, "'{given}' is HTTPS, and a probe asks plain HTTP only")
            }
            ProbeErrorKind::NoHost => write!(f, "'{given}' names no host"),
            ProbeErrorKind::BadPort => write!(f, "'{given}' has no port from 1 to 65535"),
            ProbeErrorKind::BadCharacter => {
                write!(f, "'{given}' holds a character that is not printable ASCII")
            }
        }
    }
}

impl std::error::Error for ProbeError {}

impl NetProbe {
    /// Reads a probe from its text: `tcp:PORT`, `tcp:HOST:PORT`, or `http://HOST[:PORT][/PATH]`.
    /// An IPv6 host is written in brackets, as in `tcp:[::1]:8080`.
    pub fn parse(text: &str) -> Result<NetProbe, ProbeError> {
        let refuse = |kind| ProbeError {
            kind,
            given: text.to_string(),
        };
        if !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(refuse(ProbeErrorKind::BadCharacter));
        }
        if let Some(rest) = text.strip_prefix("tcp:") {
            let (host, port) = match rest.rsplit_once(':') {
                // A bare IPv6 address without a port has colons too; it needs its brackets.
                Some((host, port)) if !host.is_empty() => (host, port),
                Some(_) => return Err(refuse(ProbeErrorKind::NoHost)),
                None => (DEFAULT_HOST, rest),
            };
            return Ok(NetProbe::Tcp {
                host: host_of(host).ok_or_else(|| refuse(ProbeErrorKind::NoHost))?,
                port: port_of(port).ok_or_else(|| refuse(ProbeErrorKind::BadPort))?,
            });
        }
        if text.starts_with("https://") {
            return Err(refuse(ProbeErrorKind::HttpsUnsupported));
        }
        let Some(rest) = text.strip_prefix("http://") else {
            return Err(refuse(ProbeErrorKind::UnknownKind));
        };
        let (authority, path) = match rest.find(['/', '?']) {
            Some(at) if rest[at..].starts_with('/') => (&rest[..at], rest[at..].to_string()),
            Some(at) => (&rest[..at], format!("/{}", &rest[at..])),
            None => (rest, "/".to_string()),
        };
        let (host, port) = if authority.ends_with(']') || !authority.contains(':') {
            (authority, 80)
        } else {
            let (host, port) = authority.rsplit_once(':').expect("a colon was found");
            (
                host,
                port_of(port).ok_or_else(|| refuse(ProbeErrorKind::BadPort))?,
            )
        };
        Ok(NetProbe::Http {
            host: host_of(host).ok_or_else(|| refuse(ProbeErrorKind::NoHost))?,
            port,
            path,
        })
    }

    /// The host and the port this probe connects to.
    fn address(&self) -> (&str, u16) {
        match self {
            NetProbe::Tcp { host, port } | NetProbe::Http { host, port, .. } => (host, *port),
        }
    }

    /// One attempt: a connection, and for HTTP a request and its status. Never longer than
    /// `within`, nor than [`ATTEMPT`].
    fn attempt(&self, within: Duration) -> bool {
        let until = Instant::now() + within.min(ATTEMPT);
        let (host, port) = self.address();
        let Some(mut stream) = connect(host, port, until) else {
            return false;
        };
        match self {
            NetProbe::Tcp { .. } => true,
            NetProbe::Http { host, port, path } => {
                let host = if host.contains(':') {
                    format!("[{host}]")
                } else {
                    host.clone()
                };
                let request = format!(
                    "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: poet-proc\r\nAccept: */*\r\nConnection: close\r\n\r\n"
                );
                let Some(left) = until.checked_duration_since(Instant::now()) else {
                    return false;
                };
                if stream.set_write_timeout(Some(left)).is_err()
                    || stream.write_all(request.as_bytes()).is_err()
                {
                    return false;
                }
                read_status(&mut stream, until).is_some_and(|code| (200..300).contains(&code))
            }
        }
    }
}

impl fmt::Display for NetProbe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bracket = |host: &str| {
            if host.contains(':') {
                format!("[{host}]")
            } else {
                host.to_string()
            }
        };
        match self {
            NetProbe::Tcp { host, port } => write!(f, "tcp:{}:{port}", bracket(host)),
            NetProbe::Http { host, port, path } => {
                write!(f, "http://{}:{port}{path}", bracket(host))
            }
        }
    }
}

impl Probe for NetProbe {
    fn ready(&mut self, within: Duration) -> bool {
        self.attempt(within)
    }
}

/// A host as written: a name or an IPv4 address with no `/`, `?`, `:`, `[` or `]`, or an IPv6
/// address in brackets, which it loses. `None` for anything else, an empty one included.
fn host_of(text: &str) -> Option<String> {
    let (host, also_refused) = match text.strip_prefix('[') {
        Some(inner) => (inner.strip_suffix(']')?, &['/', '?', '[', ']'][..]),
        None => (text, &['/', '?', '[', ']', ':'][..]),
    };
    (!host.is_empty() && !host.contains(also_refused)).then(|| host.to_string())
}

/// A port from 1 to 65535, written in digits with no leading zero.
fn port_of(text: &str) -> Option<u16> {
    if text.starts_with('0') || text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u16>().ok()
}

/// A connection to the first address of `host` that answers before `until`.
fn connect(host: &str, port: u16, until: Instant) -> Option<TcpStream> {
    let addresses: Vec<SocketAddr> = (host, port).to_socket_addrs().ok()?.collect();
    for address in addresses {
        let left = until.checked_duration_since(Instant::now())?;
        if left.is_zero() {
            return None;
        }
        if let Ok(stream) = TcpStream::connect_timeout(&address, left) {
            return Some(stream);
        }
    }
    None
}

/// Reads the status code of an HTTP answer, before `until`. `None` when none arrives in time or
/// the first line is not a status line.
fn read_status(stream: &mut TcpStream, until: Instant) -> Option<u16> {
    let mut read = Vec::with_capacity(STATUS_LINE_BYTES);
    let mut buffer = [0u8; 256];
    while !read.contains(&b'\n') && read.len() < STATUS_LINE_BYTES {
        let left = until.checked_duration_since(Instant::now())?;
        if left.is_zero() {
            return None;
        }
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => read.extend_from_slice(&buffer[..count]),
            Err(_) => return None,
        }
    }
    status_of(&read)
}

/// The status code of an answer's first line, `HTTP/1.x NNN ...`. `None` when it is not one.
pub fn status_of(answer: &[u8]) -> Option<u16> {
    let line = answer.split(|b| *b == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?.trim_end_matches('\r');
    let mut parts = line.splitn(3, ' ');
    let version = parts.next()?;
    if !version.starts_with("HTTP/1.") {
        return None;
    }
    let code = parts.next()?;
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    code.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tcp(host: &str, port: u16) -> NetProbe {
        NetProbe::Tcp {
            host: host.into(),
            port,
        }
    }

    fn http(host: &str, port: u16, path: &str) -> NetProbe {
        NetProbe::Http {
            host: host.into(),
            port,
            path: path.into(),
        }
    }

    #[test]
    fn a_tcp_probe_names_a_port_and_maybe_a_host() {
        assert_eq!(NetProbe::parse("tcp:8080"), Ok(tcp(DEFAULT_HOST, 8080)));
        assert_eq!(NetProbe::parse("tcp:localhost:1"), Ok(tcp("localhost", 1)));
        assert_eq!(NetProbe::parse("tcp:[::1]:65535"), Ok(tcp("::1", 65535)));
    }

    #[test]
    fn an_http_probe_has_a_default_port_and_path() {
        assert_eq!(
            NetProbe::parse("http://127.0.0.1"),
            Ok(http("127.0.0.1", 80, "/"))
        );
        assert_eq!(
            NetProbe::parse("http://localhost:8080/health"),
            Ok(http("localhost", 8080, "/health"))
        );
        assert_eq!(
            NetProbe::parse("http://[::1]:9/v1/models?x=1"),
            Ok(http("::1", 9, "/v1/models?x=1"))
        );
        assert_eq!(
            NetProbe::parse("http://h?ready"),
            Ok(http("h", 80, "/?ready"))
        );
        assert_eq!(NetProbe::parse("http://[::1]"), Ok(http("::1", 80, "/")));
    }

    #[test]
    fn each_wrong_text_has_its_own_kind() {
        let kind = |text| NetProbe::parse(text).unwrap_err().kind;
        assert_eq!(kind("8080"), ProbeErrorKind::UnknownKind);
        assert_eq!(kind("udp:53"), ProbeErrorKind::UnknownKind);
        assert_eq!(kind("https://h/health"), ProbeErrorKind::HttpsUnsupported);
        assert_eq!(kind("http://"), ProbeErrorKind::NoHost);
        assert_eq!(kind("http:///health"), ProbeErrorKind::NoHost);
        assert_eq!(kind("tcp::80"), ProbeErrorKind::NoHost);
        assert_eq!(kind("tcp:[]:80"), ProbeErrorKind::NoHost);
        assert_eq!(kind("tcp:"), ProbeErrorKind::BadPort);
        assert_eq!(kind("tcp:0"), ProbeErrorKind::BadPort);
        assert_eq!(kind("tcp:65536"), ProbeErrorKind::BadPort);
        assert_eq!(kind("tcp:+80"), ProbeErrorKind::BadPort);
        assert_eq!(kind("tcp:080"), ProbeErrorKind::BadPort);
        assert_eq!(kind("tcp:a:b:80"), ProbeErrorKind::NoHost);
        assert_eq!(kind("tcp:a/b:80"), ProbeErrorKind::NoHost);
        assert_eq!(kind("http://h\u{e9}/"), ProbeErrorKind::BadCharacter);
        assert_eq!(kind("http://h:x/"), ProbeErrorKind::BadPort);
        assert_eq!(kind("http://h/a b"), ProbeErrorKind::BadCharacter);
        assert_eq!(kind("http://h/\r\nX: y"), ProbeErrorKind::BadCharacter);
    }

    #[test]
    fn a_probe_is_written_back_as_text_it_reads() {
        for text in [
            "tcp:8080",
            "tcp:[::1]:9",
            "http://h/health",
            "http://[::1]:8/",
        ] {
            let probe = NetProbe::parse(text).unwrap();
            assert_eq!(NetProbe::parse(&probe.to_string()), Ok(probe));
        }
    }

    #[test]
    fn a_status_line_gives_its_code() {
        assert_eq!(status_of(b"HTTP/1.1 200 OK\r\n"), Some(200));
        assert_eq!(
            status_of(b"HTTP/1.0 503 Service Unavailable\r\n\r\n"),
            Some(503)
        );
        assert_eq!(status_of(b"HTTP/1.1 204"), Some(204));
        assert_eq!(status_of(b"SSH-2.0-OpenSSH\r\n"), None);
        assert_eq!(status_of(b"HTTP/1.1 20 OK\r\n"), None);
        assert_eq!(status_of(b"HTTP/2 200\r\n"), None);
        assert_eq!(status_of(b""), None);
    }
}
