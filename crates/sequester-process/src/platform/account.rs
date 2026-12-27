//! A fresh cgroup per Linux service. Never reset a shared peak or change controllers.
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct Account {
    dir: PathBuf,
    attached: UnixDatagram,
}

fn parent(membership: &str) -> Option<PathBuf> {
    let path = membership.lines().find_map(|s| s.strip_prefix("0::/"))?;
    let relative = Path::new(path);
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    Some(Path::new("/sys/fs/cgroup").join(relative))
}

impl Account {
    pub(crate) fn prepare(command: &mut Command) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = parent(&fs::read_to_string("/proc/self/cgroup").ok()?)?;
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = root.join(format!("sequester-{}-{n}", std::process::id()));
        let (attached, notify) = UnixDatagram::pair().ok()?;
        attached.set_nonblocking(true).ok()?;
        fs::create_dir(&dir).ok()?;
        let account = Self { dir, attached };
        fs::File::open(account.dir.join("memory.peak")).ok()?;
        let procs = fs::OpenOptions::new()
            .write(true)
            .open(account.dir.join("cgroup.procs"))
            .ok()?;
        // SAFETY: between fork and exec only async-signal-safe writes run.
        // Writing zero migrates the calling child before it can create workers.
        // Both descriptors are owned by the closure and close on exec.
        unsafe {
            command.pre_exec(move || {
                let byte = b"0".as_ptr().cast();
                if libc::write(procs.as_raw_fd(), byte, 1) == 1 {
                    libc::write(notify.as_raw_fd(), byte, 1);
                }
                Ok(())
            });
        }
        Some(account)
    }

    pub(crate) fn peak(&self) -> Option<u64> {
        if self.attached.recv(&mut [0]).ok()? != 1 {
            return None;
        }
        fs::read_to_string(self.dir.join("memory.peak"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        // A killed worker can still be exiting. Never remove another subtree.
        for _ in 0..10 {
            match fs::remove_dir(&self.dir) {
                Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                _ => return,
            }
        }
        let _ = fs::remove_dir(&self.dir);
    }
}

#[test]
fn accepts_only_relative_unified_membership() {
    assert_eq!(
        parent("0::/test.slice").unwrap(),
        Path::new("/sys/fs/cgroup/test.slice")
    );
    for line in ["0::/../foreign", "0:://tmp", "1:cpu:/old"] {
        assert_eq!(parent(line), None);
    }
}
