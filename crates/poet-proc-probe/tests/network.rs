//! The probes against real listeners on the loopback: what each answer means, and that an attempt
//! never takes longer than it is given.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use poet_proc::Probe;
use poet_proc_probe::NetProbe;

/// A listener on a free port of the loopback, and its port.
fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind the loopback");
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

/// A port of the loopback where nothing listens. Port 1 is privileged, so no test can bind it, and
/// a port that was bound and let go could be handed to a listener of a test running beside it.
fn free_port() -> u16 {
    1
}

/// Answers every connection with `answer`, after reading its request, and records the request.
fn serve(answer: &'static str) -> (u16, std::sync::mpsc::Receiver<String>) {
    let (listener, port) = listener();
    let (sent, requests) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = vec![0u8; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let _ = sent.send(String::from_utf8_lossy(&request[..read]).into_owned());
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (port, requests)
}

fn probe(text: &str) -> NetProbe {
    NetProbe::parse(text).expect("a valid probe")
}

const WITHIN: Duration = Duration::from_secs(5);

#[test]
fn a_tcp_probe_is_ready_when_something_listens() {
    let (_listener, port) = listener();
    assert!(probe(&format!("tcp:{port}")).ready(WITHIN));
}

#[test]
fn a_tcp_probe_is_not_ready_when_nothing_listens() {
    assert!(!probe(&format!("tcp:{}", free_port())).ready(WITHIN));
}

#[test]
fn an_http_probe_is_ready_on_a_2xx_answer_and_sends_a_get_of_its_path() {
    let (port, requests) = serve("HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n");
    assert!(probe(&format!("http://127.0.0.1:{port}/health?deep=1")).ready(WITHIN));
    let request = requests.recv().unwrap();
    assert!(
        request.starts_with("GET /health?deep=1 HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.contains(&format!("Host: 127.0.0.1:{port}\r\n")),
        "{request}"
    );
}

#[test]
fn an_http_probe_is_not_ready_on_any_other_answer() {
    for answer in [
        "HTTP/1.1 503 Service Unavailable\r\n\r\n",
        "HTTP/1.1 301 Moved Permanently\r\nLocation: /x\r\n\r\n",
        "HTTP/1.1 404 Not Found\r\n\r\n",
        "SSH-2.0-OpenSSH_9.0\r\n",
        "",
    ] {
        let (port, _requests) = serve(answer);
        assert!(
            !probe(&format!("http://127.0.0.1:{port}/")).ready(WITHIN),
            "{answer:?}"
        );
    }
}

#[test]
fn an_http_probe_is_not_ready_when_nothing_listens() {
    assert!(!probe(&format!("http://127.0.0.1:{}/", free_port())).ready(WITHIN));
}

#[test]
fn a_service_that_never_answers_holds_an_attempt_no_longer_than_it_is_given() {
    // The listener's backlog accepts the connection; nothing reads or answers it.
    let (_listener, port) = listener();
    let started = Instant::now();
    assert!(!probe(&format!("http://127.0.0.1:{port}/")).ready(Duration::from_millis(200)));
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
}
