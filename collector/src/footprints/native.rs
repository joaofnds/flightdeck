//! Runs `/usr/bin/top` for its listing of every process's footprint.
use std::ffi::{CStr, c_char, c_int, c_short, c_void};
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::AsRawFd;
use std::ptr;
use std::time::Duration;

use super::{Error, ListingProgram};
use crate::recording::child::{self, Finished};

const PATH: &CStr = c"/usr/bin/top";
/// Zero listings asks for a series without an end, since starting top costs more than a listing.
/// `-F` leaves out what the shared libraries take, which nothing here reads and which adds a tenth
/// to a start.
pub(super) const ARGUMENTS: [&CStr; 10] = [
    PATH,
    c"-l",
    c"0",
    c"-s",
    c"62",
    c"-F",
    c"-o",
    c"pid",
    c"-stats",
    c"pid,mem,time",
];
const NOWHERE: &CStr = c"/dev/null";

const INTERRUPTS_MAX: usize = 8;
/// How often a drop looks whether the program it stopped is gone, and how many times.
pub(super) const DROP_WAIT: Duration = Duration::from_millis(1);
pub(super) const DROP_WAITS_MAX: usize = 200;

/// One pipe serves every run, opened with what a start needs, so a run allocates nothing.
pub(super) struct Top {
    output: PipeReader,
    /// Kept open so the setup's descriptor stays the pipe's.
    #[expect(dead_code, reason = "held for the descriptor the setup names")]
    input: PipeWriter,
    setup: Setup,
    /// The program under way, until it is reaped.
    pid: Option<i32>,
}

impl Top {
    pub(super) fn open() -> Result<Self, Error> {
        let (output, input) = io::pipe().map_err(|error| Error::Open(error.raw_os_error()))?;
        // SAFETY: `fcntl` reads and sets the status flags of a descriptor `output` owns.
        let flags = unsafe { fcntl(output.as_raw_fd(), F_GETFL) };
        if flags < 0 || unsafe { fcntl(output.as_raw_fd(), F_SETFL, flags | O_NONBLOCK) } != 0 {
            return Err(Error::Open(io::Error::last_os_error().raw_os_error()));
        }
        let setup = Setup::new(input.as_raw_fd())?;

        Ok(Self {
            output,
            input,
            setup,
            pid: None,
        })
    }
}

impl ListingProgram for Top {
    fn start(&mut self) -> Result<i32, Error> {
        assert!(self.pid.is_none());
        let mut arguments = [ptr::null(); ARGUMENTS.len() + 1];
        for (argument, word) in arguments.iter_mut().zip(ARGUMENTS) {
            *argument = word.as_ptr();
        }
        let environment = [ptr::null()];

        let mut pid = 0;
        // SAFETY: both lists end with a null pointer, and `setup` holds what it was opened with.
        let returned = unsafe {
            posix_spawn(
                &raw mut pid,
                PATH.as_ptr(),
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

impl Drop for Top {
    /// Leaves no program behind and no ended one unreaped. The wait is bounded, since launchd
    /// takes over a child this process leaves.
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            crate::diagnostics::error(format_args!(
                "collector: stopping the footprint listing failed: {error:?}"
            ));
            return;
        }
        for _wait in 0..DROP_WAITS_MAX {
            if let Err(error) = self.ended() {
                crate::diagnostics::error(format_args!(
                    "collector: ending the footprint listing failed: {error:?}"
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
    fn new(output: c_int) -> Result<Self, Error> {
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
            opened(posix_spawn_file_actions_addopen(
                actions, 0, nowhere, O_RDONLY, 0,
            ))?;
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
                "collector: letting go of the footprint listing's setup failed: {returned:?}"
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
mod tests;
