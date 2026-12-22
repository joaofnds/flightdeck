//! Starts the child whose descriptors a test scans.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;

use crate::test_process::OwnedChild;

// sys/fcntl.h, sys/errno.h and unistd.h.
const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;
const EBADF: i32 = 9;
const STDERR_FILENO: i32 = 2;
/// Past the most descriptors the tests of one process hold at once.
const DESCRIPTORS_MAX: i32 = 1024;

unsafe extern "C" {
    fn fcntl(descriptor: i32, command: i32, ...) -> i32;
}

/// Starts `command` holding its three standard streams and no other descriptor. macOS opens a pipe
/// or a socket before a program can mark it close-on-exec, so a child another thread starts in
/// between inherits it, and the scan would list a descriptor its test never gave the child.
pub(in crate::descriptors) fn spawn_with_streams_only(command: &mut Command) -> OwnedChild {
    // SAFETY: the closure runs in the forked child, where it calls only fcntl, which is
    // async-signal-safe, and allocates nothing.
    unsafe {
        command.pre_exec(close_all_but_streams_on_exec);
    }
    OwnedChild::spawn(command)
}

fn close_all_but_streams_on_exec() -> io::Result<()> {
    for descriptor in STDERR_FILENO + 1..DESCRIPTORS_MAX {
        // SAFETY: F_SETFD takes a flag, and affects only this process's descriptor.
        if unsafe { fcntl(descriptor, F_SETFD, FD_CLOEXEC) } < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(EBADF) {
                return Err(error);
            }
        }
    }
    Ok(())
}
