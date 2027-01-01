//! Windows job objects, `WaitForSingleObject` exit waits, and working-set memory accounting.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

use poet_proc::Reading;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{
    OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

use crate::{Ended, GroupPeaks};

/// Windows keeps no tree footprint (ADR execution-and-measurement).
pub(crate) fn tree_footprint(_root: u32) -> Option<u64> {
    None
}

/// The largest number of processes of a job that are read at a stop.
const MAX_MEMBERS: usize = 4096;

/// The lifetime peaks of the processes of the job now, or `None` when it cannot be listed:
/// the sum of their peak working sets.
pub(crate) fn group_peaks(group: &Group) -> Option<GroupPeaks> {
    // The list is a header of two counts followed by the ids, each the size of a `usize`.
    let mut buffer = vec![0usize; 2 + MAX_MEMBERS];
    let bytes = u32::try_from(buffer.len() * std::mem::size_of::<usize>()).ok()?;
    // SAFETY: the job handle is open; `buffer` is valid for writes of `bytes` bytes, and is
    // aligned for the list's header and ids.
    let listed = unsafe {
        QueryInformationJobObject(
            group.0,
            JobObjectBasicProcessIdList,
            buffer.as_mut_ptr().cast::<c_void>(),
            bytes,
            std::ptr::null_mut(),
        )
    };
    if listed == 0 {
        return None;
    }
    // SAFETY: the call wrote a JOBOBJECT_BASIC_PROCESS_ID_LIST at the start of `buffer`.
    let list = unsafe { &*(buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()) };
    let count = (list.NumberOfProcessIdsInList as usize).min(MAX_MEMBERS);
    let mut peaks = GroupPeaks::empty(false);
    for &pid in &buffer[2..2 + count] {
        peaks.add(peak_working_set(pid), false);
    }
    Some(peaks)
}

/// The peak working set of a process by its id, or `None` when it cannot be opened or read.
fn peak_working_set(pid: usize) -> Option<u64> {
    let pid = u32::try_from(pid).ok()?;
    // SAFETY: no handle is inherited; the returned handle is checked, and closed below.
    let handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS>()).unwrap_or(0);
    counters.cb = size;
    // SAFETY: the handle is open; the counters struct is written by the call, and its size is
    // passed. The handle is closed once, after the call.
    let ok = unsafe { GetProcessMemoryInfo(handle, &mut counters, size) };
    unsafe {
        CloseHandle(handle);
    }
    (ok != 0).then_some(counters.PeakWorkingSetSize as u64)
}

/// Reaps the child if it has ended, with its peak working set, without waiting. Windows keeps
/// no lifetime peak footprint, so none is read.
pub(crate) fn try_reap(child: &mut Child, _footprint: bool) -> io::Result<Option<Ended>> {
    match child.try_wait()? {
        Some(status) => Ok(Some(Ended {
            status,
            peak_memory: peak_after_end(child),
            peak_footprint: None,
        })),
        None => Ok(None),
    }
}

/// Waits until the child has ended, with its peak working set.
pub(crate) fn reap(child: &mut Child, _footprint: bool) -> io::Result<Ended> {
    let status = child.wait()?;
    Ok(Ended {
        status,
        peak_memory: peak_after_end(child),
        peak_footprint: None,
    })
}

/// The memory of a running child now: its working set.
pub(crate) fn memory_now(child: &Child) -> io::Result<Option<Reading>> {
    Ok(Some(Reading {
        resident: counters(child)?.WorkingSetSize as u64,
        footprint: None,
    }))
}

/// A job object that holds a started program and everything it starts. Closing it ends them.
pub(crate) struct Group(HANDLE);

pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, Group)> {
    let group = Group::new()?;
    let mut child = command.spawn()?;
    // SAFETY: both handles are open and ours; the child's stays open while `child` lives.
    let assigned = unsafe { AssignProcessToJobObject(group.0, child.as_raw_handle()) };
    if assigned == 0 {
        let error = io::Error::last_os_error();
        let _ = child.kill();
        return Err(error);
    }
    Ok((child, group))
}

impl Group {
    fn new() -> io::Result<Group> {
        // SAFETY: no attributes and no name; the returned handle is checked before use.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let group = Group(job);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size =
            u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0);
        // SAFETY: `info` is a valid struct of the class and size given, for the call.
        let set = unsafe {
            SetInformationJobObject(
                group.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                size,
            )
        };
        if set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(group)
    }

    pub(super) fn cancel(&self) {
        self.kill();
    }

    /// Windows has no gentle request for a process to end; the job is ended at once.
    pub(crate) fn terminate(&self) {
        self.kill();
    }

    pub(crate) fn kill(&self) {
        // SAFETY: the job handle is open. Ending a job with no process left is harmless.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: the handle is open and closed once; the job kills what remains on close.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// A wait for a child's exit (ADR execution-and-measurement): it wakes as soon as the child ends,
/// or after its timeout. A test can turn it off, and the wait then only sleeps for the timeout.
pub(super) struct ExitWait {
    on_exit: bool,
    handle: HANDLE,
}

impl ExitWait {
    /// Sets up the wait for `child`.
    pub(super) fn new(child: &Child, on_exit: bool) -> ExitWait {
        ExitWait {
            on_exit,
            handle: child.as_raw_handle(),
        }
    }

    /// Waits for the child to end, for at most `timeout`. Whether it ended is for the caller
    /// to see.
    pub(super) fn wait(&mut self, timeout: Duration) -> io::Result<()> {
        if !self.on_exit {
            thread::sleep(timeout);
            return Ok(());
        }
        // Rounded up, so a short timeout does not become a busy loop.
        let millis = u32::try_from(timeout.as_nanos().div_ceil(1_000_000)).unwrap_or(u32::MAX);
        // SAFETY: the handle belongs to our child, and stays open while `child` lives, which
        // outlives this wait.
        let waited = unsafe { WaitForSingleObject(self.handle, millis) };
        if waited == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// The peak working set of a child that has ended, or `None` when the system no longer gives
/// it. Windows keeps the counters while the handle is open; Wine loses them once it has reaped
/// the process, and then refuses them or gives zero, which is no figure
/// (ADR execution-and-measurement).
fn peak_after_end(child: &Child) -> Option<u64> {
    counters(child)
        .ok()
        .map(|counters| counters.PeakWorkingSetSize as u64)
        .filter(|&peak| peak > 0)
}

/// The memory counters of the process.
fn counters(child: &Child) -> io::Result<PROCESS_MEMORY_COUNTERS> {
    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    let size = u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS>()).unwrap_or(0);
    counters.cb = size;
    // SAFETY: the handle belongs to our child and stays open while `child` lives; the counters
    // struct is written by the call, and its size is passed.
    let ok = unsafe { GetProcessMemoryInfo(child.as_raw_handle(), &mut counters, size) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(counters)
}
