//! Snapshot descendants while the root is still ours. Never signal another group.
use libc::pid_t as Pid;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
struct Process {
    pid: Pid,
    parent: Pid,
    group: Pid,
    born: u64,
}

#[cfg(target_os = "macos")]
fn read(pid: Pid) -> Option<Process> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = i32::try_from(std::mem::size_of_val(&info)).ok()?;
    // SAFETY: the buffer matches PROC_PIDTBSDINFO and is read only after a full write.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if bytes != size {
        return None;
    }
    // SAFETY: the kernel filled the entire record above.
    let info = unsafe { info.assume_init() };
    Some(Process {
        pid,
        parent: info.pbi_ppid.try_into().ok()?,
        group: info.pbi_pgid.try_into().ok()?,
        born: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
    })
}

#[cfg(target_os = "linux")]
fn read(pid: Pid) -> Option<Process> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    // The command can contain non-UTF8 bytes, spaces and closing parentheses.
    let tail = std::str::from_utf8(&stat[stat.iter().rposition(|b| *b == b')')? + 1..]).ok()?;
    let mut fields = tail.split_whitespace();
    // After state (3), take ppid (4), pgrp (5) and starttime (22).
    Some(Process {
        pid,
        parent: fields.nth(1)?.parse().ok()?,
        group: fields.next()?.parse().ok()?,
        born: fields.nth(16)?.parse().ok()?,
    })
}

impl Process {
    fn current(self) -> bool {
        read(self.pid).is_some_and(|p| p.born == self.born)
    }

    fn send(self, signal: i32) {
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
            // SAFETY: pidfd_open takes scalar arguments and returns a fresh descriptor.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, self.pid, 0) };
            if fd >= 0 {
                // SAFETY: the nonnegative descriptor above has no other owner.
                let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
                if self.current() {
                    // SAFETY: a live descriptor for this process and no siginfo payload.
                    unsafe {
                        libc::syscall(
                            libc::SYS_pidfd_send_signal,
                            fd.as_raw_fd(),
                            signal,
                            std::ptr::null::<libc::siginfo_t>(),
                            0,
                        );
                    }
                }
                return;
            }
            if std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOSYS) {
                return;
            }
        }
        // On systems without pidfds, minimize the interval between checking
        // birth time and signalling. PID reuse during that interval is possible.
        if self.current() {
            // SAFETY: only a positive individual descendant PID reaches this call.
            unsafe {
                libc::kill(self.pid, signal);
            }
        }
    }
}

pub(crate) struct Detached(Vec<Process>);

impl Detached {
    pub(crate) fn below(root: Pid) -> Self {
        let Some(first) = read(root) else {
            return Self(Vec::new());
        };
        #[cfg(target_os = "linux")]
        let children = {
            let mut map = std::collections::BTreeMap::<Pid, Vec<Pid>>::new();
            for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
                if let Some(p) = entry
                    .file_name()
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .and_then(read)
                {
                    map.entry(p.parent).or_default().push(p.pid);
                }
            }
            move |pid| map.remove(&pid).unwrap_or_default()
        };
        #[cfg(target_os = "linux")]
        let mut children = children;
        #[cfg(target_os = "macos")]
        let children = super::children_of;

        let mut pending = vec![first];
        let mut found = Vec::new();
        let mut seen = BTreeSet::from([root]);
        while let Some(parent) = pending.pop() {
            for pid in children(parent.pid) {
                if seen.len() >= super::TREE_LIMIT {
                    return Self(found);
                }
                if pid <= 1 || seen.contains(&pid) {
                    continue;
                }
                let Some(child) = read(pid) else { continue };
                if child.parent != parent.pid || !parent.current() {
                    continue;
                }
                seen.insert(pid);
                pending.push(child);
                if child.group != root {
                    found.push(child);
                }
            }
        }
        Self(found)
    }

    pub(crate) fn terminate(&self) {
        for p in self.0.iter().rev() {
            p.send(libc::SIGTERM);
        }
    }
}

// Also escalate on errors during the service grace period.
impl Drop for Detached {
    fn drop(&mut self) {
        for p in self.0.iter().rev() {
            p.send(libc::SIGKILL);
        }
    }
}
