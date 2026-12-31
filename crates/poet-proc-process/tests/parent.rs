//! A killed launcher cannot run cleanup code. Observe both direct children
//! through sockets they open after exec, independently of PID reuse and reaping.
#![cfg(target_os = "linux")]

use poet_proc::{Program, Start};
use poet_proc_process::System;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
use std::time::{Duration, Instant};

const PATH: &str = "POET_PROC_TEST_PARENT_SOCKET";
const LIMIT: Duration = Duration::from_secs(10);

#[test]
#[ignore = "child fixture"]
fn hold_connection() {
    let Some(path) = std::env::var_os(PATH) else {
        return;
    };
    let mut stream = UnixStream::connect(path).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    if let Ok(1) = stream.read(&mut [0]) {
        stream.write_all(b"y").unwrap();
    }
}

#[test]
#[ignore = "launcher fixture"]
fn launcher() {
    let Some(path) = std::env::var_os(PATH) else {
        return;
    };
    let start = Start::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "hold_connection"])
        .env(PATH, path);
    let system = if std::env::var("POET_PROC_TEST_OPT_IN").unwrap() == "true" {
        System::default().kill_on_parent_exit()
    } else {
        System::default()
    };
    let _service = system.start(&start).unwrap();
    system.execute(&start, Some(LIMIT)).unwrap();
}

#[test]
fn killing_the_launcher_ends_both_service_and_command() {
    check_lifetime(true);
}

#[test]
fn the_default_leaves_both_children_alive() {
    check_lifetime(false);
}

fn check_lifetime(opt_in: bool) {
    let dir = tempfile::tempdir().unwrap();
    let addr = dir.path().join("ready");
    let listener = UnixListener::bind(&addr).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut parent = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "launcher"])
        .env(PATH, &addr)
        .env("POET_PROC_TEST_OPT_IN", opt_in.to_string())
        .spawn()
        .unwrap();
    let until = Instant::now() + LIMIT;
    let mut children = Vec::new();
    while children.len() < 2 && Instant::now() < until {
        match listener.accept() {
            Ok((socket, _)) => children.push(socket),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("accept failed {e}"),
        }
    }
    parent.kill().unwrap();
    assert!(!parent.wait().unwrap().success());
    assert_eq!(children.len(), 2);
    for mut socket in children {
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        if opt_in {
            assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        } else {
            socket.write_all(b"?").unwrap();
            let mut answer = [0];
            socket.read_exact(&mut answer).unwrap();
            assert_eq!(&answer, b"y");
        }
    }
}
