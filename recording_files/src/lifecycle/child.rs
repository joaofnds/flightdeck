//! The builder process (docs/recording-format.md, What the recording process allocates): the
//! sealer starts `recording_build` for each seal of an open file and each hour or day file and
//! waits for it to exit, at most until a deadline, so a seal's or a build's pages go back to
//! macOS when it ends, one that crashes costs that seal or build alone, and one that hangs is
//! killed. Its arguments are laid out in buffers taken when it is made, and its report comes
//! back through a pipe made then, so starting one allocates nothing.
use std::ffi::{c_char, c_int, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use super::{Build, BuildRequest, SealRequest};
use crate::build_process::{Sealed, Stamping};
use crate::directory::Synced;
use crate::names::{Name, WRITTEN_NAME_BYTES_MAX};
use crate::period::{LeftOut, Period};

/// The most bytes of the recording's path the builder is given.
pub const RECORDING_PATH_BYTES_MAX: usize = 1_024;
/// The most bytes of a path the builder is given: the recording's path, a directory and a name.
const PATH_BYTES_MAX: usize =
    RECORDING_PATH_BYTES_MAX + 1 + WRITTEN_NAME_BYTES_MAX + 1 + WRITTEN_NAME_BYTES_MAX;
/// How long a build may take before it is killed: about ten times the slowest build measured,
/// a day of 18,500 processes a second in 12.5 s (docs/recording-format.md, Building one).
pub const BUILD_DEADLINE: Duration = Duration::from_secs(120);
/// How long a seal may take before it is killed, whether or not the run has stopped: within the
/// 5 s an app's quit waits for the process, which seals its last file then (docs/recording-
/// format.md, How the app runs the recording process), and a seal cut short is finished by the
/// next start.
pub const SEAL_DEADLINE: Duration = Duration::from_secs(4);
/// How often the sealer looks whether the builder has exited.
const EXIT_LOOK: Duration = Duration::from_millis(10);
/// The most bytes of the builder's report kept: one line of four counts.
const REPORT_BYTES_MAX: usize = 256;
/// The bytes a read of the pipe takes at a time, and the most reads a drain makes, enough for a
/// pipe's 64 KiB.
const DRAIN_BYTES: usize = 1_024;
const DRAIN_READS_MAX: usize = 65;

// <errno.h>, <sys/wait.h>, <signal.h> and <sys/fcntl.h> of the macOS 27.2 SDK.
const EINTR: c_int = 4;
const WNOHANG: c_int = 1;
const SIGKILL: c_int = 9;
const F_SETFD: c_int = 2;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const FD_CLOEXEC: c_int = 1;
const O_NONBLOCK: c_int = 0x0004;
const STDOUT_FILENO: c_int = 1;

unsafe extern "C" {
    static environ: *const *const c_char;
    fn posix_spawn(
        pid: *mut i32,
        path: *const c_char,
        file_actions: *const *mut c_void,
        attributes: *const c_void,
        arguments: *const *const c_char,
        environment: *const *const c_char,
    ) -> c_int;
    fn posix_spawn_file_actions_init(file_actions: *mut *mut c_void) -> c_int;
    fn posix_spawn_file_actions_adddup2(
        file_actions: *mut *mut c_void,
        descriptor: c_int,
        new_descriptor: c_int,
    ) -> c_int;
    fn posix_spawn_file_actions_destroy(file_actions: *mut *mut c_void) -> c_int;
    fn pipe(descriptors: *mut c_int) -> c_int;
    fn fcntl(descriptor: c_int, command: c_int, ...) -> c_int;
    fn waitpid(pid: i32, status: *mut c_int, options: c_int) -> i32;
    fn kill(pid: i32, signal: c_int) -> c_int;
}

/// Starts the builder program for each build and waits for it.
pub struct ChildBuild {
    program: Vec<u8>,
    deadline: Duration,
    /// Whether the run has stopped, which ends a build under way and starts none, so a stop
    /// waits for no build. A function rather than a flag, since a signal handler sets the stop.
    stopped: fn() -> bool,
    arguments_max: usize,
    bytes: Vec<u8>,
    bytes_capacity: usize,
    offsets: Vec<usize>,
    pointers: Vec<*const c_char>,
    /// The file actions that put the pipe's write end in place of the builder's standard
    /// output, made once.
    file_actions: *mut c_void,
    report_reader: File,
    /// Kept open, so every builder writes to the same pipe.
    _report_writer: File,
    report: [u8; REPORT_BYTES_MAX],
    report_length: usize,
    report_past_bound: bool,
}

// SAFETY: the pointers point into `bytes`, which the builder owns, and are rewritten before
// each use, and the file actions are the builder's alone, so moving the builder to the seal
// thread moves nothing it shares.
unsafe impl Send for ChildBuild {}

impl ChildBuild {
    /// A builder that runs the program at `program`, `recording_build` beside the collector,
    /// and kills a build that takes longer than `deadline`, or that is under way when `stopped`
    /// says the run has stopped.
    pub fn new(program: &Path, deadline: Duration, stopped: fn() -> bool) -> io::Result<Self> {
        let mut path = program.as_os_str().as_bytes().to_vec();
        if path.len() > PATH_BYTES_MAX || path.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        path.push(0);
        // The program, five flags with their values, and each input with its flag.
        let inputs_max = Period::Hour.inputs_max().max(Period::Day.inputs_max());
        let arguments_max = inputs_max.strict_mul(2).strict_add(11);
        let bytes_capacity = arguments_max.strict_mul(PATH_BYTES_MAX.strict_add(1));
        let (report_reader, report_writer) = report_pipe()?;
        let mut file_actions = std::ptr::null_mut();
        // SAFETY: `posix_spawn_file_actions_init` writes the actions it makes into ours.
        spawn_checked(unsafe { posix_spawn_file_actions_init(&raw mut file_actions) })?;
        // SAFETY: the actions were made above, and may be moved by the call, which writes their
        // new place into ours, and the descriptor is the pipe's, open while the builder is.
        let added = spawn_checked(unsafe {
            posix_spawn_file_actions_adddup2(
                &raw mut file_actions,
                report_writer.as_raw_fd(),
                STDOUT_FILENO,
            )
        });
        if let Err(error) = added {
            // SAFETY: the actions were made above and are destroyed once.
            unsafe { posix_spawn_file_actions_destroy(&raw mut file_actions) };
            return Err(error);
        }
        Ok(Self {
            program: path,
            deadline,
            stopped,
            arguments_max,
            bytes: Vec::with_capacity(bytes_capacity),
            bytes_capacity,
            offsets: Vec::with_capacity(arguments_max),
            pointers: Vec::with_capacity(arguments_max.strict_add(1)),
            file_actions,
            report_reader,
            _report_writer: report_writer,
            report: [0; REPORT_BYTES_MAX],
            report_length: 0,
            report_past_bound: false,
        })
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
        self.argument(&[b"--inputs-past-bound"])?;
        self.argument(&[Name::decimal(request.inputs_past_bound).as_str().as_bytes()])?;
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
        self.pointers_take();
        Ok(())
    }

    /// Waits for the builder `pid` until `deadline`, or where `stop_ends` a stop of the run,
    /// reading its report as it comes, and kills it there, giving its wait status.
    fn wait(&mut self, pid: i32, deadline: Duration, stop_ends: bool) -> io::Result<c_int> {
        let started = Instant::now();
        let looks = deadline
            .as_millis()
            .div_ceil(EXIT_LOOK.as_millis())
            .strict_add(1);
        let mut status: c_int = 0;
        for _look in 0..looks {
            // SAFETY: `waitpid` writes the status of our own child.
            let waited = unsafe { waitpid(pid, &raw mut status, WNOHANG) };
            if waited == pid {
                self.report_read();
                return Ok(status);
            }
            if waited < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(EINTR) {
                    return Err(error);
                }
            }
            self.report_read();
            if started.elapsed() >= deadline || (stop_ends && (self.stopped)()) {
                break;
            }
            std::thread::sleep(EXIT_LOOK);
        }
        // SAFETY: `kill` signals our own child, which has not been waited for, so its pid is
        // still its own. It fails only where the child exited since the last look.
        let killed = unsafe { kill(pid, SIGKILL) } == 0;
        let status = wait_blocking(pid)?;
        self.report_read();
        match (killed, stop_ends && (self.stopped)()) {
            (true, true) => Err(io::ErrorKind::Interrupted.into()),
            (true, false) => Err(io::ErrorKind::TimedOut.into()),
            (false, _) => Ok(status),
        }
    }

    /// Reads what the pipe holds into the report, as far as it has room, and drops the rest.
    fn report_read(&mut self) {
        let mut drained = [0_u8; DRAIN_BYTES];
        for _read in 0..DRAIN_READS_MAX {
            let room = &mut self.report[self.report_length..];
            let target = if room.is_empty() {
                &mut drained[..]
            } else {
                room
            };
            match self.report_reader.read(target) {
                Ok(count) if count > 0 && self.report_length < REPORT_BYTES_MAX => {
                    self.report_length = self.report_length.strict_add(count);
                }
                Ok(count) if count > 0 => self.report_past_bound = true,
                // The pipe is empty, or a signal came, so a later look reads the rest. The write
                // end stays open, so a read never meets the pipe's end.
                Ok(_) | Err(_) => return,
            }
        }
    }

    /// Empties the pipe of anything a builder before this one left, and the report.
    fn report_clear(&mut self) {
        self.report_read();
        self.report_length = 0;
        self.report_past_bound = false;
    }
}

impl Drop for ChildBuild {
    fn drop(&mut self) {
        // SAFETY: the actions were made by `posix_spawn_file_actions_init` and are destroyed
        // once.
        unsafe { posix_spawn_file_actions_destroy(&raw mut self.file_actions) };
    }
}

impl ChildBuild {
    /// Lays out the arguments of the seal `request` on the recording at `recording`.
    fn seal_arguments(&mut self, recording: &Path, request: &SealRequest<'_>) -> io::Result<()> {
        self.bytes.clear();
        self.offsets.clear();
        let root = recording.as_os_str().as_bytes();
        let program = std::mem::take(&mut self.program);
        let named = self.argument(&[&program[..program.len().strict_sub(1)]]);
        self.program = program;
        named?;
        let Stamping { boot, clock_stamp } = request.stamping;
        self.argument(&[b"--period"])?;
        self.argument(&[b"minute"])?;
        self.argument(&[b"--boot"])?;
        self.argument(&[Name::hexadecimal(boot).as_str().as_bytes()])?;
        self.argument(&[b"--clock-stamp"])?;
        self.argument(&[Name::decimal(clock_stamp).as_str().as_bytes()])?;
        self.argument(&[b"--input"])?;
        self.argument(&[root, b"/open/", request.name.as_str().as_bytes()])?;
        self.pointers_take();
        Ok(())
    }

    /// Takes the pointers to the arguments once every argument is in place. The buffer never
    /// grew past the room taken at the start, so none moved.
    fn pointers_take(&mut self) {
        assert_eq!(self.bytes.capacity(), self.bytes_capacity);
        self.pointers.clear();
        let base = self.bytes.as_ptr();
        for &offset in &self.offsets {
            self.pointers.push(base.wrapping_add(offset).cast());
        }
        self.pointers.push(std::ptr::null());
    }

    /// Starts the builder with the arguments laid out, waits for it as `wait` does, and gives
    /// its report where it exited 0.
    fn run(&mut self, deadline: Duration, stop_ends: bool) -> io::Result<&[u8]> {
        self.report_clear();
        let mut pid = 0;
        // SAFETY: the program path and every argument are NUL-ended and live in buffers the
        // builder owns until the child has started, the argument list ends with a null, and the
        // file actions were made when the builder was.
        let status = unsafe {
            posix_spawn(
                &raw mut pid,
                self.program.as_ptr().cast(),
                &raw const self.file_actions,
                std::ptr::null(),
                self.pointers.as_ptr(),
                environ,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        let wait_status = self.wait(pid, deadline, stop_ends)?;
        // WIFEXITED and WEXITSTATUS of <sys/wait.h>.
        let exited = wait_status.trailing_zeros() >= 7;
        let code = (wait_status >> 8) & 0xff;
        if !(exited && code == 0) {
            return Err(io::ErrorKind::Other.into());
        }
        if self.report_past_bound {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(&self.report[..self.report_length])
    }
}

impl Build for ChildBuild {
    fn build(&mut self, recording: &Path, request: &BuildRequest<'_>) -> io::Result<LeftOut> {
        if (self.stopped)() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.arguments(recording, request)?;
        let deadline = self.deadline;
        let report = self.run(deadline, true)?;
        report_parse(report).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    /// Seals even where the run has stopped, since a stop seals the run's last file, within
    /// `SEAL_DEADLINE`.
    fn seal(&mut self, recording: &Path, request: &SealRequest<'_>) -> io::Result<Sealed> {
        self.seal_arguments(recording, request)?;
        let report = self.run(SEAL_DEADLINE, false)?;
        seal_report_parse(report).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }
}

/// What a builder's seal report says: `sealed: empty`, `sealed: past range`, or `sealed: stamp N
/// place N sync full` or `plain`.
fn seal_report_parse(report: &[u8]) -> Option<Sealed> {
    let text = std::str::from_utf8(report).ok()?.strip_suffix('\n')?;
    let rest = text.strip_prefix("sealed: ")?;
    match rest {
        "empty" => return Some(Sealed::Empty),
        "past range" => return Some(Sealed::PastRange),
        _ => {}
    }
    let mut words = rest.split(' ');
    let mut values = [0_u64; 2];
    for (label, value) in ["stamp", "place"].into_iter().zip(&mut values) {
        if words.next()? != label {
            return None;
        }
        *value = words.next()?.parse().ok()?;
    }
    let synced = match (words.next()?, words.next()?) {
        ("sync", "full") => Synced::Full,
        ("sync", "plain") => Synced::Plain,
        _ => return None,
    };
    if words.next().is_some() {
        return None;
    }
    let [stamp, place] = values;
    Some(Sealed::Written {
        stamp,
        place,
        synced,
    })
}

/// What a builder's report, `left out: inputs N columns N apps N groups N`, says it left out.
fn report_parse(report: &[u8]) -> Option<LeftOut> {
    let text = std::str::from_utf8(report).ok()?.strip_suffix('\n')?;
    let mut words = text.split(' ');
    if (words.next(), words.next()) != (Some("left"), Some("out:")) {
        return None;
    }
    let mut values = [0_u64; 4];
    for (label, value) in ["inputs", "columns", "apps", "groups"]
        .into_iter()
        .zip(&mut values)
    {
        if words.next()? != label {
            return None;
        }
        *value = words.next()?.parse().ok()?;
    }
    if words.next().is_some() {
        return None;
    }
    let [inputs, columns, apps, groups] = values;
    Some(LeftOut {
        inputs,
        columns,
        apps,
        groups,
    })
}

/// A pipe whose descriptors close in any program the process starts but where the builder's
/// file actions put the write end, and whose read end never waits.
fn report_pipe() -> io::Result<(File, File)> {
    let mut descriptors: [c_int; 2] = [-1; 2];
    // SAFETY: `pipe` writes two descriptors into our array.
    if unsafe { pipe(descriptors.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are new and ours alone.
    let (reader, writer) = unsafe {
        (
            File::from_raw_fd(descriptors[0]),
            File::from_raw_fd(descriptors[1]),
        )
    };
    for descriptor in descriptors {
        // SAFETY: `fcntl` sets a flag of a descriptor we own.
        if unsafe { fcntl(descriptor, F_SETFD, FD_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: `fcntl` reads and sets the status flags of a descriptor we own.
    let flags = unsafe { fcntl(descriptors[0], F_GETFL) };
    if flags < 0 || unsafe { fcntl(descriptors[0], F_SETFL, flags | O_NONBLOCK) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((reader, writer))
}

/// Waits for the builder `pid`, which was killed or has exited, so it ends at once, giving its
/// wait status.
fn wait_blocking(pid: i32) -> io::Result<c_int> {
    let mut status: c_int = 0;
    for _wait in 0..1_000 {
        // SAFETY: `waitpid` writes the status of our own child.
        if unsafe { waitpid(pid, &raw mut status, 0) } == pid {
            return Ok(status);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(EINTR) {
            return Err(error);
        }
    }
    Err(io::ErrorKind::Interrupted.into())
}

fn spawn_checked(status: c_int) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status))
    }
}
