//! Unix process groups, `wait4` reaping, exit waits (`kqueue`/`pidfd`), and memory accounting.

use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};
use std::thread;
use std::time::Duration;

use poet_proc::Reading;

use crate::{Ended, GroupPeaks};

/// Reaps the child if it has ended, with its own resource use, without waiting. With
/// `footprint`, its peak footprint is read first, on macOS.
pub(crate) fn try_reap(child: &mut Child, footprint: bool) -> io::Result<Option<Ended>> {
    wait4(child, libc::WNOHANG, footprint)
}

/// Waits until the child has ended, and reaps it with its own resource use. With `footprint`,
/// its peak footprint is read first, on macOS.
pub(crate) fn reap(child: &mut Child, footprint: bool) -> io::Result<Ended> {
    loop {
        match wait4(child, 0, footprint) {
            Ok(Some(ended)) => return Ok(ended),
            Ok(None) => continue,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

fn pid(child: &Child) -> io::Result<libc::pid_t> {
    libc::pid_t::try_from(child.id()).map_err(|_| io::Error::other("a process id out of range"))
}

fn wait4(child: &Child, options: libc::c_int, footprint: bool) -> io::Result<Option<Ended>> {
    let pid = pid(child)?;
    #[cfg(target_os = "macos")]
    let peak_footprint = if footprint {
        match footprint_at_end(pid, options)? {
            Some(bytes) => Some(bytes),
            // It has not ended.
            None => return Ok(None),
        }
    } else {
        None
    };
    // Other Unix systems keep no lifetime peak footprint.
    #[cfg(not(target_os = "macos"))]
    let peak_footprint = {
        let _ = footprint;
        None
    };
    let mut status: libc::c_int = 0;
    // SAFETY: `pid` is our own child, reaped only here; `status` and `usage` are valid for
    // writes for the duration of the call.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let reaped = unsafe { libc::wait4(pid, &mut status, options, &mut usage) };
    if reaped == pid {
        Ok(Some(Ended {
            status: ExitStatus::from_raw(status),
            peak_memory: Some(peak_bytes(&usage)),
            peak_footprint,
        }))
    } else if reaped == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(None)
    }
}

/// Waits until the child `pid` has ended (or, with `WNOHANG` in `options`, sees whether it has),
/// without reaping it, and reads the lifetime peak of its physical footprint, which the kernel
/// keeps on macOS only, while it is a zombie. `None` when it has not ended. The caller reaps it.
#[cfg(target_os = "macos")]
fn footprint_at_end(pid: libc::pid_t, options: libc::c_int) -> io::Result<Option<u64>> {
    let id =
        libc::id_t::try_from(pid).map_err(|_| io::Error::other("a process id out of range"))?;
    // SAFETY: `info` is valid for writes for the call. WNOWAIT leaves the child to be reaped by
    // `wait4`, so its process id stays ours while it is read below.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let flags = libc::WEXITED | libc::WNOWAIT | (options & libc::WNOHANG);
    if unsafe { libc::waitid(libc::P_PID, id, &mut info, flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    if info.si_pid != pid {
        return Ok(None);
    }
    Ok(Some(rusage(pid)?.ri_lifetime_max_phys_footprint))
}

/// The kernel's resource use of our child `pid`, which is running, or ended and not yet reaped.
#[cfg(target_os = "macos")]
fn rusage(pid: libc::pid_t) -> io::Result<libc::rusage_info_v4> {
    // SAFETY: `usage` is a `rusage_info_v4`, the struct the flavor RUSAGE_INFO_V4 writes, valid
    // for writes for the call; `pid` is our child, not yet reaped, so its id is still ours.
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let read = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V4,
            (&mut usage as *mut libc::rusage_info_v4).cast::<libc::rusage_info_t>(),
        )
    };
    if read != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(usage)
}

/// The most processes one sample walks, so a sample has a bound however many there are
/// (ADR execution-and-measurement).
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) const TREE_LIMIT: usize = 4096;

/// The physical footprint now of `root` and of every process below it by parent id, summed
/// (ADR execution-and-measurement). `None` when `root` cannot be read; a descendant that cannot be
/// read is left out.
#[cfg(target_os = "macos")]
pub(crate) fn tree_footprint(root: u32) -> Option<u64> {
    let root = libc::pid_t::try_from(root).ok()?;
    let mut sum = rusage(root).ok()?.ri_phys_footprint;
    let mut queue = children_of(root);
    let mut next = 0;
    while next < queue.len() && next < TREE_LIMIT {
        let pid = queue[next];
        next += 1;
        if let Ok(usage) = rusage(pid) {
            sum = sum.saturating_add(usage.ri_phys_footprint);
        }
        queue.extend(children_of(pid));
    }
    Some(sum)
}

/// The ids of the processes whose parent is `pid` now. A list that cannot be read is empty.
#[cfg(target_os = "macos")]
pub(super) fn children_of(pid: libc::pid_t) -> Vec<libc::pid_t> {
    let mut capacity = 16usize;
    loop {
        let mut pids = vec![0 as libc::pid_t; capacity];
        let Ok(bytes) = libc::c_int::try_from(capacity * std::mem::size_of::<libc::pid_t>()) else {
            return Vec::new();
        };
        // SAFETY: `pids` is valid for writes of `bytes` bytes for the call, which writes at
        // most that many. Like `proc_listpgrppids`, it returns the number of ids, not of bytes
        // (checked on macOS 27.2.1, ADR execution-and-measurement).
        let written = unsafe { libc::proc_listchildpids(pid, pids.as_mut_ptr().cast(), bytes) };
        let Ok(written) = usize::try_from(written) else {
            return Vec::new();
        };
        // A full buffer may have cut the list short: ask again with a larger one, up to the bound.
        if written < capacity || capacity >= TREE_LIMIT {
            pids.truncate(written.min(capacity));
            pids.retain(|&child| child > 0);
            return pids;
        }
        capacity *= 4;
    }
}

/// Other systems have no tree footprint: the group figures of ADR execution-and-measurement are
/// what they keep.
#[cfg(not(target_os = "macos"))]
pub(crate) fn tree_footprint(_root: u32) -> Option<u64> {
    None
}

/// The memory of a running child now: on macOS its resident size and physical footprint.
#[cfg(target_os = "macos")]
pub(crate) fn memory_now(child: &Child) -> io::Result<Option<Reading>> {
    let usage = rusage(pid(child)?)?;
    Ok(Some(Reading {
        resident: usage.ri_resident_size,
        footprint: Some(usage.ri_phys_footprint),
    }))
}

/// The memory of a running child now: on Linux its resident size, from `/proc`. `None` when the
/// process is gone, or has ended and has no memory left.
#[cfg(target_os = "linux")]
pub(crate) fn memory_now(child: &Child) -> io::Result<Option<Reading>> {
    let status = match std::fs::read_to_string(format!("/proc/{}/status", child.id())) {
        Ok(status) => status,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(resident_from_status(&status).map(|resident| Reading {
        resident,
        footprint: None,
    }))
}

/// The `VmRSS` line of a `/proc/<pid>/status` file, in bytes.
#[cfg(any(target_os = "linux", test))]
fn resident_from_status(status: &str) -> Option<u64> {
    kib_line(status, "VmRSS:")
}

/// A line of a `/proc/<pid>/status` file in kibibytes, such as `VmHWM:`, in bytes.
#[cfg(any(target_os = "linux", test))]
fn kib_line(status: &str, key: &str) -> Option<u64> {
    let line = status.lines().find(|line| line.starts_with(key))?;
    let kib: u64 = line
        .trim_start_matches(key)
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()?;
    Some(kib * 1024)
}

/// Other Unix systems are not supported, and have no reading.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn memory_now(_child: &Child) -> io::Result<Option<Reading>> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// The process group of a started program. Its id is the id of its first process.
pub(crate) struct Group(libc::pid_t);

/// The lifetime peaks of the processes of the group now, or `None` when it cannot be listed:
/// on macOS their physical footprints.
#[cfg(target_os = "macos")]
pub(crate) fn group_peaks(group: &Group) -> Option<GroupPeaks> {
    let mut peaks = GroupPeaks::empty(true);
    for pid in group_members(group.0)? {
        peaks.add(
            rusage(pid)
                .ok()
                .map(|usage| usage.ri_lifetime_max_phys_footprint),
            true,
        );
    }
    Some(peaks)
}

/// The processes of the group `pgid`, from the kernel's list.
#[cfg(target_os = "macos")]
fn group_members(pgid: libc::pid_t) -> Option<Vec<libc::pid_t>> {
    let mut capacity = 64usize;
    loop {
        let mut pids = vec![0 as libc::pid_t; capacity];
        let bytes = libc::c_int::try_from(capacity * std::mem::size_of::<libc::pid_t>()).ok()?;
        // SAFETY: `pids` is valid for writes of `bytes` bytes for the call, which writes at
        // most that many. Unlike `proc_listpids`, it returns the number of ids, not of bytes
        // (checked 2026-12-05).
        let written = unsafe { libc::proc_listpgrppids(pgid, pids.as_mut_ptr().cast(), bytes) };
        let written = usize::try_from(written).ok()?;
        // A full buffer may have cut the list short: ask again with a larger one.
        if written < capacity {
            pids.truncate(written);
            pids.retain(|&pid| pid > 0);
            return Some(pids);
        }
        capacity *= 4;
        if capacity > 1 << 20 {
            return None;
        }
    }
}

/// The lifetime peaks of the processes of the group now, or `None` when it cannot be listed:
/// on Linux the sum of their `VmHWM`.
#[cfg(target_os = "linux")]
pub(crate) fn group_peaks(group: &Group) -> Option<GroupPeaks> {
    let mut peaks = GroupPeaks::empty(false);
    for entry in std::fs::read_dir("/proc").ok()? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        // A process that ended since the listing is not a member, and not unread.
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        if group_of_stat(&stat) != Some(group.0) {
            continue;
        }
        let peak = std::fs::read_to_string(format!("/proc/{pid}/status"))
            .ok()
            .and_then(|status| kib_line(&status, "VmHWM:"));
        peaks.add(peak, false);
    }
    Some(peaks)
}

/// Other Unix systems are not supported, and have no reading.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn group_peaks(_group: &Group) -> Option<GroupPeaks> {
    None
}

/// The process group of a `/proc/<pid>/stat` line: the fifth field, the third after the name,
/// which is in parentheses and may hold spaces and parentheses itself.
#[cfg(any(target_os = "linux", test))]
fn group_of_stat(stat: &str) -> Option<libc::pid_t> {
    let after_name = &stat[stat.rfind(')')? + 1..];
    after_name.split_whitespace().nth(2)?.parse().ok()
}

#[cfg(target_os = "linux")]
pub(crate) fn bind_to_parent(command: &mut Command) {
    let parent = std::process::id();
    // SAFETY: the child performs Linux system calls with scalar arguments only.
    // No allocation or locks between fork and exec. Check after arming since
    // Linux does not send the signal retroactively if the parent already died.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Group)> {
    command.process_group(0);
    let child = command.spawn()?;
    let pid = pid(&child)?;
    Ok((child, Group(pid)))
}

impl Group {
    // Only before reaping. After the wait the root PID may belong to a stranger.
    pub(super) fn cancel(&self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        drop(super::detached::Detached::below(self.0));
        self.kill();
    }

    /// Asks every process of the group to end.
    pub(crate) fn terminate(&self) {
        self.signal(libc::SIGTERM);
    }

    /// Ends every process of the group at once. A group with no process left is not an error.
    pub(crate) fn kill(&self) {
        self.signal(libc::SIGKILL);
    }

    fn signal(&self, signal: libc::c_int) {
        // SAFETY: kill(2) with a negative id signals the process group of that id, which this
        // program created in `spawn`. An ended group returns ESRCH, which is ignored. The id
        // could only be reused by a new group after every process of ours has ended and the
        // first one was reaped, a window of microseconds in which a stray signal needs a new
        // group with exactly this id.
        unsafe {
            libc::kill(-self.0, signal);
        }
    }
}

/// A wait for a child's exit (ADR execution-and-measurement): it wakes as soon as the child ends,
/// or after its timeout. Where the system has no such wait, or a test turns it off, it only sleeps
/// for the timeout, and the caller polls.
pub(super) struct ExitWait(Inner);

enum Inner {
    /// No wait on the exit: sleep.
    Sleep,
    /// The child had ended already when the wait was set up (macOS reports it so).
    #[cfg(target_os = "macos")]
    Ended,
    /// A descriptor that becomes ready when the child ends: a kqueue with `NOTE_EXIT` on macOS,
    /// a pidfd on Linux.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Ready(std::os::fd::OwnedFd),
}

impl ExitWait {
    /// Sets up the wait for `child`. When it cannot be, the wait sleeps.
    pub(super) fn new(child: &Child, on_exit: bool) -> ExitWait {
        if !on_exit {
            return ExitWait(Inner::Sleep);
        }
        ExitWait(watch(child).unwrap_or(Inner::Sleep))
    }

    /// Waits for the child to end, for at most `timeout`. Whether it ended is for the caller
    /// to see: a wake for another reason, such as a signal, is not an error.
    pub(super) fn wait(&mut self, timeout: Duration) -> io::Result<()> {
        match &self.0 {
            Inner::Sleep => thread::sleep(timeout),
            #[cfg(target_os = "macos")]
            Inner::Ended => {}
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Inner::Ready(fd) => ready(fd, timeout)?,
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn watch(child: &Child) -> Option<Inner> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let pid = pid(child).ok()?;
    // SAFETY: `kqueue` returns a new descriptor or -1; the descriptor is owned from here, and
    // closed once, when `OwnedFd` drops. `change` is valid for the call, which reads one.
    let queue = unsafe { libc::kqueue() };
    if queue < 0 {
        return None;
    }
    let queue = unsafe { OwnedFd::from_raw_fd(queue) };
    unsafe {
        libc::fcntl(queue.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
    }
    let change = libc::kevent {
        ident: usize::try_from(pid).ok()?,
        filter: libc::EVFILT_PROC,
        flags: libc::EV_ADD | libc::EV_ONESHOT,
        fflags: libc::NOTE_EXIT,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    let set = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if set == 0 {
        return Some(Inner::Ready(queue));
    }
    // The child has ended already, and is not yet reaped: there is nothing to wait for.
    if io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
        return Some(Inner::Ended);
    }
    None
}

#[cfg(target_os = "macos")]
fn ready(queue: &std::os::fd::OwnedFd, timeout: Duration) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let timeout = libc::timespec {
        tv_sec: libc::time_t::try_from(timeout.as_secs()).unwrap_or(libc::time_t::MAX),
        tv_nsec: libc::c_long::from(timeout.subsec_nanos()),
    };
    // SAFETY: `event` is valid for one write for the call, and `timeout` for a read.
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    let got = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            std::ptr::null(),
            0,
            &mut event,
            1,
            &timeout,
        )
    };
    interrupted_is_a_wake(got)
}

#[cfg(target_os = "linux")]
fn watch(child: &Child) -> Option<Inner> {
    use std::os::fd::FromRawFd;
    let pid = pid(child).ok()?;
    // SAFETY: `pidfd_open` returns a new descriptor or -1 (`ENOSYS` before Linux 5.3), which
    // is close-on-exec; the descriptor is owned from here, and closed once, when `OwnedFd` drops.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    let fd = libc::c_int::try_from(fd).ok().filter(|fd| *fd >= 0)?;
    Some(Inner::Ready(unsafe {
        std::os::fd::OwnedFd::from_raw_fd(fd)
    }))
}

#[cfg(target_os = "linux")]
fn ready(pidfd: &std::os::fd::OwnedFd, timeout: Duration) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut wanted = libc::pollfd {
        fd: pidfd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // Rounded up, so a short timeout does not become a busy loop.
    let millis =
        libc::c_int::try_from(timeout.as_nanos().div_ceil(1_000_000)).unwrap_or(libc::c_int::MAX);
    // SAFETY: `wanted` is valid for reads and writes for the call, which uses one.
    let got = unsafe { libc::poll(&mut wanted, 1, millis) };
    interrupted_is_a_wake(got)
}

/// A wait cut short by a signal wakes the caller, which looks again; any other failure is one.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn interrupted_is_a_wake(got: libc::c_int) -> io::Result<()> {
    if got >= 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted {
        Ok(())
    } else {
        Err(error)
    }
}

/// Other Unix systems have no wait on an exit: they sleep.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn watch(_child: &Child) -> Option<Inner> {
    None
}

/// `ru_maxrss` is in bytes on macOS and in kibibytes elsewhere.
fn peak_bytes(usage: &libc::rusage) -> u64 {
    let maxrss = u64::try_from(usage.ru_maxrss).unwrap_or(0);
    if cfg!(target_os = "macos") {
        maxrss
    } else {
        maxrss * 1024
    }
}

#[cfg(test)]
mod tests {
    use super::{group_of_stat, kib_line, resident_from_status};

    #[test]
    fn the_resident_size_is_read_from_a_status_file_in_bytes() {
        let status = "Name:\tsleep\nVmPeak:\t  8000 kB\nVmRSS:\t    1234 kB\nThreads:\t1\n";
        assert_eq!(resident_from_status(status), Some(1234 * 1024));
        assert_eq!(resident_from_status("Name:\tzombie\nState:\tZ\n"), None);
    }

    #[test]
    fn the_peak_resident_size_is_read_from_a_status_file_in_bytes() {
        let status = "Name:\tsh\nVmHWM:\t   41000 kB\nVmRSS:\t    1234 kB\n";
        assert_eq!(kib_line(status, "VmHWM:"), Some(41000 * 1024));
        assert_eq!(kib_line("Name:\tzombie\n", "VmHWM:"), None);
    }

    #[test]
    fn the_group_is_read_from_a_stat_line_whatever_the_name_holds() {
        assert_eq!(group_of_stat("42 (sh) S 1 4242 4242 0 -1"), Some(4242));
        assert_eq!(group_of_stat("42 (a) b (c) S 7 99 99 0"), Some(99));
        assert_eq!(group_of_stat("42 (sh"), None);
        assert_eq!(group_of_stat("42 (sh) S 1"), None);
    }
}
