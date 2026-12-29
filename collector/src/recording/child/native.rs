//! Native reaping of a child; every byte of kernel output starts zeroed.
use super::Finished;
use crate::kernel::EINTR;
use std::ffi::c_int;
use std::io;
use std::mem::offset_of;

const WAIT_INTERRUPTS_MAX: usize = 8;
// <sys/wait.h>
const WNOHANG: c_int = 1;

pub(super) struct Reaped {
    status: c_int,
    usage: Rusage,
}

impl Reaped {
    pub(super) fn finished(&self) -> io::Result<Finished> {
        let user_ns = timeval_ns(&self.usage.utime)?;
        let system_ns = timeval_ns(&self.usage.stime)?;
        let cpu_ns = user_ns
            .checked_add(system_ns)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        Ok(Finished {
            cpu_ns,
            status: self.status,
        })
    }
}

/// Waits for the child `pid` to end and reaps it.
pub(super) fn wait(pid: i32) -> io::Result<Reaped> {
    match wait_with(pid, 0)? {
        Some(reaped) => Ok(reaped),
        // Without `WNOHANG` the call returns no pid of zero.
        None => Err(io::Error::from(io::ErrorKind::InvalidData)),
    }
}

/// Reaps the child `pid` where it has ended.
pub(super) fn wait_ended(pid: i32) -> io::Result<Option<Reaped>> {
    wait_with(pid, WNOHANG)
}

fn wait_with(pid: i32, options: c_int) -> io::Result<Option<Reaped>> {
    let mut reaped = Reaped {
        status: 0,
        usage: Rusage::default(),
    };
    for _interruption in 0..WAIT_INTERRUPTS_MAX {
        let returned =
            unsafe { wait4(pid, &raw mut reaped.status, options, &raw mut reaped.usage) };
        if returned == pid {
            return Ok(Some(reaped));
        }
        if returned == 0 {
            return Ok(None);
        }
        if returned == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(error);
        }
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Err(io::Error::from(io::ErrorKind::Interrupted))
}

fn timeval_ns(time: &Timeval) -> io::Result<u64> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let seconds = u64::try_from(time.tv_sec).map_err(|_| invalid())?;
    let microseconds = u64::try_from(time.tv_usec).map_err(|_| invalid())?;
    if microseconds >= 1_000_000 {
        return Err(invalid());
    }
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|seconds_ns| seconds_ns.checked_add(microseconds * 1_000))
        .ok_or_else(invalid)
}

#[derive(Default)]
#[repr(C)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i32,
    padding: u32,
}

#[derive(Default)]
#[repr(C)]
struct Rusage {
    utime: Timeval,
    stime: Timeval,
    maxrss: i64,
    ixrss: i64,
    idrss: i64,
    isrss: i64,
    minflt: i64,
    majflt: i64,
    nswap: i64,
    inblock: i64,
    oublock: i64,
    msgsnd: i64,
    msgrcv: i64,
    nsignals: i64,
    nvcsw: i64,
    nivcsw: i64,
}

const _: () = assert!(size_of::<Timeval>() == 16);
const _: () = assert!(offset_of!(Timeval, tv_usec) == 8);
const _: () = assert!(size_of::<Rusage>() == 144);
const _: () = assert!(offset_of!(Rusage, stime) == 16);
const _: () = assert!(offset_of!(Rusage, maxrss) == 32);

unsafe extern "C" {
    fn wait4(pid: c_int, status: *mut c_int, options: c_int, usage: *mut Rusage) -> c_int;
}
