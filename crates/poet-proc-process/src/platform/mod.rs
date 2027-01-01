//! Process groups, waiting, and memory, for each system, for a command and a service alike.
//! Unix: a process group, and `wait4`, which returns the child's own resource use when it is
//! reaped. Windows: a job object that ends its processes when it closes, and the peak working set
//! read from the process handle after the process exits. Both memory figures are the largest
//! resident memory of the process. macOS also: a service's lifetime peak physical footprint, read
//! with `waitid` (`WNOWAIT`) and `proc_pid_rusage` after it has ended and before `wait4` reaps it.

#[cfg(target_os = "linux")]
pub(crate) mod account;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod detached;

#[cfg(unix)]
mod unix;
#[cfg(target_os = "linux")]
pub(crate) use unix::bind_to_parent;
#[cfg(target_os = "macos")]
use unix::children_of;
#[cfg(unix)]
use unix::ExitWait;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use unix::TREE_LIMIT;
#[cfg(unix)]
pub(crate) use unix::{group_peaks, memory_now, reap, spawn, tree_footprint, try_reap, Group};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::ExitWait;
#[cfg(windows)]
pub(crate) use windows::{group_peaks, memory_now, reap, spawn, tree_footprint, try_reap, Group};

use std::io;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::{Pace, Waited};

pub(crate) fn wait(
    child: &mut Child,
    group: &Group,
    start: Instant,
    limit: Option<Duration>,
    interrupted: &AtomicBool,
    pace: Pace,
    each_poll: &mut dyn FnMut(),
) -> io::Result<Waited> {
    let (mut timed_out, mut was_interrupted) = (false, false);
    let mut exit = ExitWait::new(child, pace.on_exit);
    loop {
        each_poll();
        exit.wait(pace.poll)?;
        // Read as the wait wakes, before the child is reaped and its memory read.
        let elapsed = start.elapsed();
        if let Some(ended) = try_reap(child, false)? {
            return Ok(Waited {
                status: ended.status,
                elapsed,
                peak_memory: ended.peak_memory,
                timed_out,
                interrupted: was_interrupted,
            });
        }
        if !timed_out && !was_interrupted {
            if interrupted.load(Ordering::SeqCst) {
                group.cancel();
                was_interrupted = true;
            } else if limit.is_some_and(|limit| start.elapsed() >= limit) {
                group.cancel();
                timed_out = true;
            }
        }
    }
}
