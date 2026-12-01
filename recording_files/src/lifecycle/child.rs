//! The builder process (docs/recording-format.md, What the recording process allocates): the
//! sealer starts `recording_build` for each hour or day file and waits for it to exit, so a
//! build's pages go back to macOS when it ends and a build that crashes costs that build alone.
//! Its arguments are laid out in buffers taken when it is made, so a start allocates nothing.
use std::ffi::{c_char, c_int};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::{Build, BuildRequest};
use crate::names::{Name, WRITTEN_NAME_BYTES_MAX};
use crate::period::{LeftOut, Period};

/// The most bytes of a path the builder is given: the recording's path, a directory and a name.
const PATH_BYTES_MAX: usize = 1_024 + 1 + WRITTEN_NAME_BYTES_MAX + 1 + WRITTEN_NAME_BYTES_MAX;
const EINTR: c_int = 4;

unsafe extern "C" {
    static environ: *const *const c_char;
    fn posix_spawn(
        pid: *mut i32,
        path: *const c_char,
        file_actions: *const std::ffi::c_void,
        attributes: *const std::ffi::c_void,
        arguments: *const *const c_char,
        environment: *const *const c_char,
    ) -> c_int;
    fn waitpid(pid: i32, status: *mut c_int, options: c_int) -> i32;
}

/// Starts the builder program for each build and waits for it.
pub struct ChildBuild {
    program: Vec<u8>,
    arguments_max: usize,
    bytes: Vec<u8>,
    offsets: Vec<usize>,
    pointers: Vec<*const c_char>,
}

// SAFETY: the pointers point into `bytes`, which the builder owns, and are rewritten before
// each use, so moving the builder to the seal thread moves nothing it shares.
unsafe impl Send for ChildBuild {}

impl ChildBuild {
    /// A builder that runs the program at `program`, `recording_build` beside the collector.
    #[must_use]
    pub fn new(program: &Path) -> Self {
        let mut path = program.as_os_str().as_bytes().to_vec();
        assert!(path.len() <= PATH_BYTES_MAX);
        assert!(!path.contains(&0));
        path.push(0);
        // The program, four flags with their values, and each input with its flag.
        let inputs_max = Period::Hour.inputs_max().max(Period::Day.inputs_max());
        let arguments_max = inputs_max.strict_mul(2).strict_add(9);
        Self {
            program: path,
            arguments_max,
            bytes: Vec::with_capacity(arguments_max.strict_mul(PATH_BYTES_MAX.strict_add(1))),
            offsets: Vec::with_capacity(arguments_max),
            pointers: Vec::with_capacity(arguments_max.strict_add(1)),
        }
    }

    /// Adds an argument made of `parts`, joined, and ended by a NUL.
    fn argument(&mut self, parts: &[&[u8]]) -> io::Result<()> {
        let length: usize = parts
            .iter()
            .map(|part| part.len())
            .fold(0, usize::strict_add);
        let fits = length <= PATH_BYTES_MAX
            && self.offsets.len() < self.arguments_max
            && parts.iter().all(|part| !part.contains(&0));
        if !fits {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.offsets.push(self.bytes.len());
        for part in parts {
            self.bytes.extend_from_slice(part);
        }
        self.bytes.push(0);
        Ok(())
    }

    /// Lays out the arguments of `request` on the recording at `recording`.
    fn arguments(&mut self, recording: &Path, request: &BuildRequest<'_>) -> io::Result<()> {
        self.bytes.clear();
        self.offsets.clear();
        let root = recording.as_os_str().as_bytes();
        let program = std::mem::take(&mut self.program);
        let named = self.argument(&[&program[..program.len().strict_sub(1)]]);
        self.program = program;
        named?;
        let period: &[u8] = match request.period {
            Period::Hour => b"hour",
            Period::Day => b"day",
        };
        self.argument(&[b"--period"])?;
        self.argument(&[period])?;
        self.argument(&[b"--start"])?;
        self.argument(&[Name::decimal(request.name.start).as_str().as_bytes()])?;
        self.argument(&[b"--stamp"])?;
        self.argument(&[Name::decimal(request.name.stamp).as_str().as_bytes()])?;
        self.argument(&[b"--output"])?;
        self.argument(&[root, b"/open/", request.output.as_str().as_bytes()])?;
        for input in request.inputs {
            self.argument(&[b"--input"])?;
            self.argument(&[
                root,
                b"/",
                request.date.as_str().as_bytes(),
                b"/",
                input.as_str().as_bytes(),
            ])?;
        }
        // The pointers are taken once every argument is in place, so no growth moves them.
        assert!(self.bytes.len() <= self.bytes.capacity());
        self.pointers.clear();
        let base = self.bytes.as_ptr();
        for &offset in &self.offsets {
            self.pointers.push(base.wrapping_add(offset).cast());
        }
        self.pointers.push(std::ptr::null());
        Ok(())
    }
}

impl Build for ChildBuild {
    fn build(&mut self, recording: &Path, request: &BuildRequest<'_>) -> io::Result<LeftOut> {
        self.arguments(recording, request)?;
        let mut pid = 0;
        // SAFETY: the program path and every argument are NUL-ended and live in buffers the
        // builder owns until the child has started, and the argument list ends with a null.
        let status = unsafe {
            posix_spawn(
                &raw mut pid,
                self.program.as_ptr().cast(),
                std::ptr::null(),
                std::ptr::null(),
                self.pointers.as_ptr(),
                environ,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        let mut wait_status: c_int = 0;
        for _wait in 0..1_000 {
            // SAFETY: `waitpid` writes the status of our own child.
            let waited = unsafe { waitpid(pid, &raw mut wait_status, 0) };
            if waited == pid {
                // WIFEXITED and WEXITSTATUS of <sys/wait.h>.
                let exited = wait_status.trailing_zeros() >= 7;
                let code = (wait_status >> 8) & 0xff;
                return if exited && code == 0 {
                    Ok(LeftOut::default())
                } else {
                    Err(io::ErrorKind::Other.into())
                };
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(EINTR) {
                return Err(error);
            }
        }
        Err(io::ErrorKind::Interrupted.into())
    }
}
