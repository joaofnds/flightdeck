//! Runs a program of macOS that prints readings the collector has no call for, and reads what it
//! prints at the collector's own pace.
use std::ffi::{CStr, c_char, c_int, c_short, c_void};
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::AsRawFd;
use std::ptr;
use std::time::Duration;

use crate::recording::child::{self, Finished};

/// A program that prints readings until it is stopped.
pub trait PrintingProgram {
    /// Starts the program, giving its pid.
    fn start(&mut self) -> Result<i32, Error>;
    /// How the program finished, none while it runs.
    fn ended(&mut self) -> Result<Option<Finished>, Error>;
    /// Moves what the program printed since the last call into `room`, giving its length, zero
    /// where there is nothing more yet.
    fn read(&mut self, room: &mut [u8]) -> Result<usize, Error>;
    /// Tells the program to stop, without waiting for it.
    fn stop(&mut self) -> Result<(), Error>;
}

/// Every failure keeps its native status, so reporting one allocates nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Open(Option<i32>),
    Start(i32),
    Read(Option<i32>),
    Wait(Option<i32>),
    Stop(Option<i32>),
}

/// How a program is run.
pub(crate) struct Command {
    /// What the program gives the collector, as its failures name it.
    pub(crate) purpose: &'static str,
    pub(crate) path: &'static CStr,
    /// The words after the path.
    pub(crate) arguments: &'static [&'static CStr],
    pub(crate) environment: &'static [&'static CStr],
    pub(crate) input: Input,
}

/// What the program reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Input {
    Ended,
    /// An input that stays open and gives nothing, for a program that reads an ended one again and
    /// again.
    Silent,
}

const NOWHERE: &CStr = c"/dev/null";

/// The most words a program is given, its path among them, and the most variables.
const WORDS_MAX: usize = 16;
const INTERRUPTS_MAX: usize = 8;
/// How often a drop looks whether the program it stopped is gone, and how many times.
pub(crate) const DROP_WAIT: Duration = Duration::from_millis(1);
pub(crate) const DROP_WAITS_MAX: usize = 200;

/// One pipe serves every run, opened with what a start needs, so a run allocates nothing.
pub(crate) struct ChildProgram {
    command: Command,
    output: PipeReader,
    /// Kept open so the setup's descriptors stay the pipes'.
    #[expect(dead_code, reason = "held for the descriptor the setup names")]
    output_writer: PipeWriter,
    #[expect(dead_code, reason = "held for the descriptor the setup names")]
    silence: Option<(PipeReader, PipeWriter)>,
    setup: Setup,
    /// The program under way, until it is reaped.
    pid: Option<i32>,
}

impl ChildProgram {
    pub(crate) fn open(command: Command) -> Result<Self, Error> {
        assert!(command.arguments.len() < WORDS_MAX);
        assert!(command.environment.len() <= WORDS_MAX);

        let (output, output_writer) = pipe()?;
        // SAFETY: `fcntl` reads and sets the status flags of a descriptor `output` owns.
        let flags = unsafe { fcntl(output.as_raw_fd(), F_GETFL) };
        if flags < 0 || unsafe { fcntl(output.as_raw_fd(), F_SETFL, flags | O_NONBLOCK) } != 0 {
            return Err(Error::Open(io::Error::last_os_error().raw_os_error()));
        }
        let silence = match command.input {
            Input::Ended => None,
            Input::Silent => Some(pipe()?),
        };
        let input = silence.as_ref().map(|(reader, _writer)| reader.as_raw_fd());
        let setup = Setup::new(input, output_writer.as_raw_fd())?;

        Ok(Self {
            command,
            output,
            output_writer,
            silence,
            setup,
            pid: None,
        })
    }
}

fn pipe() -> Result<(PipeReader, PipeWriter), Error> {
    io::pipe().map_err(|error| Error::Open(error.raw_os_error()))
}

impl PrintingProgram for ChildProgram {
    fn start(&mut self) -> Result<i32, Error> {
        assert!(self.pid.is_none());
        let mut arguments = [ptr::null(); WORDS_MAX + 1];
        arguments[0] = self.command.path.as_ptr();
        for (argument, word) in arguments[1..].iter_mut().zip(self.command.arguments) {
            *argument = word.as_ptr();
        }
        let mut environment = [ptr::null(); WORDS_MAX + 1];
        for (variable, word) in environment.iter_mut().zip(self.command.environment) {
            *variable = word.as_ptr();
        }

        let mut pid = 0;
        // SAFETY: both lists end with a null pointer, and `setup` holds what it was opened with.
        let returned = unsafe {
            posix_spawn(
                &raw mut pid,
                self.command.path.as_ptr(),
                &raw const self.setup.actions,
                &raw const self.setup.attributes,
                arguments.as_ptr(),
                environment.as_ptr(),
            )
        };
        if returned != 0 {
            return Err(Error::Start(returned));
        }
        self.pid = Some(pid);
        Ok(pid)
    }

    fn ended(&mut self) -> Result<Option<Finished>, Error> {
        let Some(pid) = self.pid else {
            return Ok(None);
        };
        let ended = child::reap_ended(pid);
        if !matches!(ended, Ok(None)) {
            self.pid = None;
        }
        ended.map_err(|error| Error::Wait(error.raw_os_error()))
    }

    fn read(&mut self, room: &mut [u8]) -> Result<usize, Error> {
        for _interruption in 0..INTERRUPTS_MAX {
            match self.output.read(room) {
                Ok(length) => return Ok(length),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(0),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(Error::Read(error.raw_os_error())),
            }
        }
        Ok(0)
    }

    fn stop(&mut self) -> Result<(), Error> {
        let Some(pid) = self.pid else {
            return Ok(());
        };
        // SAFETY: `pid` is a child nobody has reaped, so no other process can have it.
        if unsafe { kill(pid, SIGKILL) } != 0 {
            return Err(Error::Stop(io::Error::last_os_error().raw_os_error()));
        }
        Ok(())
    }
}

impl Drop for ChildProgram {
    /// Leaves no program behind and no ended one unreaped. The wait is bounded, since launchd
    /// takes over a child this process leaves.
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            crate::diagnostics::error(format_args!(
                "collector: stopping the {} failed: {error:?}",
                self.command.purpose
            ));
            return;
        }
        for _wait in 0..DROP_WAITS_MAX {
            if let Err(error) = self.ended() {
                crate::diagnostics::error(format_args!(
                    "collector: ending the {} failed: {error:?}",
                    self.command.purpose
                ));
            }
            if self.pid.is_none() {
                return;
            }
            std::thread::sleep(DROP_WAIT);
        }
    }
}

/// Where the program's standard streams go, that it takes no other descriptor, and that a write
/// nobody can read ends it, since Rust ignores SIGPIPE and a child inherits that.
struct Setup {
    actions: *mut c_void,
    attributes: *mut c_void,
}

impl Setup {
    /// The program reads `input`, or nothing where none is given, and prints to `output`.
    fn new(input: Option<c_int>, output: c_int) -> Result<Self, Error> {
        let mut setup = Self {
            actions: ptr::null_mut(),
            attributes: ptr::null_mut(),
        };
        let actions = &raw mut setup.actions;
        let attributes = &raw mut setup.attributes;
        let signals: u32 = 1 << (SIGPIPE - 1);
        // SAFETY: each call after the two that open them takes what they opened. The drop
        // destroys only what was opened.
        unsafe {
            opened(posix_spawn_file_actions_init(actions))?;
            opened(posix_spawnattr_init(attributes))?;
            opened(posix_spawnattr_setflags(
                attributes,
                POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSIGDEF,
            ))?;
            opened(posix_spawnattr_setsigdefault(
                attributes,
                &raw const signals,
            ))?;
            let nowhere = NOWHERE.as_ptr();
            opened(match input {
                Some(input) => posix_spawn_file_actions_adddup2(actions, input, 0),
                None => posix_spawn_file_actions_addopen(actions, 0, nowhere, O_RDONLY, 0),
            })?;
            opened(posix_spawn_file_actions_adddup2(actions, output, 1))?;
            opened(posix_spawn_file_actions_addopen(
                actions, 2, nowhere, O_WRONLY, 0,
            ))?;
        }
        Ok(setup)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let mut returned = [0; 2];
        // SAFETY: a pointer that is not null was opened by `new`, and nothing uses it after this.
        unsafe {
            if !self.actions.is_null() {
                returned[0] = posix_spawn_file_actions_destroy(&raw mut self.actions);
            }
            if !self.attributes.is_null() {
                returned[1] = posix_spawnattr_destroy(&raw mut self.attributes);
            }
        }
        if returned != [0; 2] {
            crate::diagnostics::error(format_args!(
                "collector: letting go of a child program's setup failed: {returned:?}"
            ));
        }
    }
}

fn opened(returned: c_int) -> Result<(), Error> {
    if returned == 0 {
        Ok(())
    } else {
        Err(Error::Open(Some(returned)))
    }
}

// <sys/fcntl.h>, <sys/signal.h> and <sys/spawn.h> of the macOS 27.3 SDK.
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const O_RDONLY: c_int = 0;
const O_WRONLY: c_int = 1;
const O_NONBLOCK: c_int = 4;
const POSIX_SPAWN_SETSIGDEF: c_short = 0x0004;
const POSIX_SPAWN_CLOEXEC_DEFAULT: c_short = 0x4000;
const SIGKILL: c_int = 9;
const SIGPIPE: c_int = 13;

unsafe extern "C" {
    fn fcntl(descriptor: c_int, command: c_int, ...) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
    fn posix_spawn(
        pid: *mut c_int,
        path: *const c_char,
        file_actions: *const *mut c_void,
        attributes: *const *mut c_void,
        arguments: *const *const c_char,
        environment: *const *const c_char,
    ) -> c_int;
    fn posix_spawnattr_init(attributes: *mut *mut c_void) -> c_int;
    fn posix_spawnattr_destroy(attributes: *mut *mut c_void) -> c_int;
    fn posix_spawnattr_setflags(attributes: *mut *mut c_void, flags: c_short) -> c_int;
    fn posix_spawnattr_setsigdefault(attributes: *mut *mut c_void, signals: *const u32) -> c_int;
    fn posix_spawn_file_actions_init(actions: *mut *mut c_void) -> c_int;
    fn posix_spawn_file_actions_destroy(actions: *mut *mut c_void) -> c_int;
    fn posix_spawn_file_actions_adddup2(
        actions: *mut *mut c_void,
        descriptor: c_int,
        new_descriptor: c_int,
    ) -> c_int;
    fn posix_spawn_file_actions_addopen(
        actions: *mut *mut c_void,
        descriptor: c_int,
        path: *const c_char,
        flags: c_int,
        mode: u16,
    ) -> c_int;
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
pub(crate) mod tests;
