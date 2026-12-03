//! Bounded lifecycle health, independent of diagnostics and canonical history. A persister's
//! record also says how far it has saved a run, which the collector's event log acts on.
use std::ffi::{CString, c_char, c_int, c_void};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{private, read_identity, recording_identity};
use crate::programs::{self, CreationError};
use crate::ring::{Identity, ProcessCreation};

const WORDS: usize = 128;
const BYTES: usize = WORDS * size_of::<AtomicU64>();
const MAGIC: u64 = 0x6664_6374_726c_0002;
const RECORD_WORDS: usize = 16;
const RECORD_START: usize = 16;
/// The values of a health record, which follow its sequence word.
const RECORD_VALUE_COUNT: usize = 14;
const _: () = assert!(RECORD_VALUE_COUNT < RECORD_WORDS);
/// Zero until a stop is requested, then the awake clock at the request. A process compares it with
/// its own start, so the words beside it name the boot that clock belongs to.
const STOP_WORD: usize = 5;
const STOP_BOOT_WORDS: [usize; 2] = [7, 8];
/// The build that wrote the file, the last word of the header `create` writes.
const BUILD_WORD: usize = 6;
const _: () = assert!(BUILD_WORD < RECORD_START);
const _: () = assert!(RECORD_START + 3 * RECORD_WORDS <= WORDS);
const _: () = assert!(STOP_BOOT_WORDS[1] < RECORD_START);

/// The tries a stop request makes, each after a renewal replaced the file it wrote to. A renewal
/// takes a recorder's start, so more than this in one request means recorders start back to back.
const STOP_ATTEMPTS_MAX: usize = 4;

const O_RDONLY: c_int = 0;
const O_NOFOLLOW: c_int = 0x0100;
const O_CLOEXEC: c_int = 0x0100_0000;
const ENOENT: i32 = 2;
const ENOTDIR: i32 = 20;
const ELOOP: i32 = 62;

/// The mapping never owns any worker's lifetime lock and never unlinks its backing.
pub struct Control {
    words: NonNull<AtomicU64>,
    writable: bool,
    /// Where the recording keeps the file this maps, and which file that was.
    path: CString,
    file: FileIdentity,
}

/// A file as the file system names it, whatever path it is reached by.
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
}

impl FileIdentity {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }
}

/// What `create` makes of the control file it finds.
enum Judgment {
    /// The file serves the cohort this process starts.
    Keep(Control),
    /// A new file replaces the one given, if any of this build was there.
    Renew(Option<Control>),
}

/// A control file that a recorder of another build wrote, which this build refuses, since it
/// knows only its own build's layout of the file. A helper that meets one was started from a
/// program that no longer matches its recorder, as when Flightdeck is replaced while it runs, so
/// starting it again cannot help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtherBuild {
    /// The build the control file names.
    pub written: u64,
}

impl std::fmt::Display for OtherBuild {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "recorder.control is of build {:016x}, not this program's build {:016x}",
            self.written,
            super::BUILD
        )
    }
}

impl std::error::Error for OtherBuild {}

/// The error of a program that ends because it met `OtherBuild`. Its message is allocated, which
/// the memory rule allows only for an error that ends the run.
impl From<OtherBuild> for io::Error {
    fn from(other: OtherBuild) -> Self {
        Self::new(io::ErrorKind::InvalidData, other)
    }
}

/// Whether `error` is a program's end on a control file of another build.
#[must_use]
pub fn is_other_build(error: &io::Error) -> bool {
    matches!(error.get_ref(), Some(source) if source.is::<OtherBuild>())
}

/// What a control file says of its recording to a build that may not be the one that wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Written {
    pub build: u64,
    pub stopping: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Controller,
    Collector,
    Persister,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u64)]
pub enum State {
    #[default]
    Absent = 0,
    Starting = 1,
    Running = 2,
    Retrying = 3,
    Failed = 4,
    Stopping = 5,
    Stopped = 6,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Health {
    pub failure: Failure,
    pub pid: i32,
    pub creation: ProcessCreation,
    pub state: State,
    pub heartbeat_ns: u64,
    pub error: i32,
    pub retries: u64,
    pub next_attempt_ns: u64,
    pub run: Identity,
    pub publication: u64,
    /// One past the newest event of `run` a persister has saved, and zero where the role
    /// reports none. A collector's event log lets go of the events before it.
    pub events_end: u64,
}

/// What a persister has saved of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved {
    /// The newest publication saved.
    pub publication: u64,
    /// One past the newest event saved.
    pub events_end: u64,
}

/// Why the controller last delayed or refused a worker launch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Failure {
    #[default]
    None,
    Launch,
    Operating,
    Resource,
    Configuration,
    Invariant,
    Ownership,
    /// A worker of another build than its recorder, as when Flightdeck is replaced while it
    /// runs, which a restart from the same place starts again.
    OtherBuild,
}

pub struct Reporter {
    control: Control,
    role: Role,
    health: Health,
}

unsafe extern "C" {
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: c_int,
        flags: c_int,
        descriptor: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn mach_absolute_time() -> u64;
    fn mach_continuous_time() -> u64;
}

impl Control {
    /// Called under the controller lifetime lock before any managed worker is launched.
    pub fn create(root: &Path) -> io::Result<Self> {
        super::check_writer(root)?;
        let registration = private::FileLock::wait_short(&root.join("registration.lock"))?;
        let identity = recording_identity(root, &registration)?;
        let judgment = Self::create_judge(root)?;
        Self::create_settle(root, identity, judgment)
    }

    /// Gives the file `judgment` keeps, or puts a new one in place.
    fn create_settle(root: &Path, identity: Identity, judgment: Judgment) -> io::Result<Self> {
        let previous = match judgment {
            Judgment::Keep(control) => return Ok(control),
            Judgment::Renew(previous) => previous,
        };
        let control = Self::create_renew(root, identity)?;
        // A stop request takes no lock, so one may have landed on the file judged above after
        // the judgment. Its requester checks the path once it has written, so a request that
        // found the old file still in place is one this carries, and one that found the new
        // file writes it again there.
        if let Some(previous) = &previous {
            control.create_carry_stop(previous)?;
        }
        Ok(control)
    }

    /// Whether the control file at `root` serves the cohort this process starts, or gives way to a
    /// new one, with the file it replaces where that file is of this build.
    fn create_judge(root: &Path) -> io::Result<Judgment> {
        let previous = match Self::open_writable(root) {
            Ok(control) => Some(control),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        if let Some(control) = previous {
            // Locks survive controller loss and remain authoritative even if a writer died
            // between the odd and even sequence stores in its health record.
            if !control.stopping()
                || private::FileLock::held(&root.join("collector.lock"))?
                || private::FileLock::held(&root.join("persister.lock"))?
                || control.stop_follows_this_process()?
            {
                return Ok(Judgment::Keep(control));
            }
            Self::create_judge_idle(root)?;
            return Ok(Judgment::Renew(Some(control)));
        }
        Self::create_judge_idle(root)?;
        Ok(Judgment::Renew(None))
    }

    /// Refuses a renewal while a worker holds its lock, since a live worker maps the file a
    /// renewal would replace.
    fn create_judge_idle(root: &Path) -> io::Result<()> {
        if private::FileLock::held(&root.join("collector.lock"))?
            || private::FileLock::held(&root.join("persister.lock"))?
        {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        Ok(())
    }

    /// Puts a new control file for the recording `identity` names in place at `root`, with a new
    /// authority and no stop.
    fn create_renew(root: &Path, identity: Identity) -> io::Result<Self> {
        let path = root.join("recorder.control");
        let authority = super::random_identity()?;
        let mut bytes = [0_u8; BYTES];
        let header: [u64; BUILD_WORD + 1] = [
            MAGIC,
            identity.0[0],
            identity.0[1],
            authority.0[0],
            authority.0[1],
            0,
            super::BUILD,
        ];
        for (index, word) in header.iter().enumerate() {
            bytes[index * 8..(index + 1) * 8].copy_from_slice(&word.to_ne_bytes());
        }
        private::atomic_write(root, "recorder.control", &bytes)?;
        let control = Self::map(&path, &private::open_private_file_writable(&path)?, true)?;
        control.validate(identity)?.map_err(refused)?;
        Ok(control)
    }

    /// Copies onto this new file a stop that reached `previous` after this process started, with
    /// its boot. A stop older than that is the finished one the renewal leaves behind. A request
    /// caught part-way reads as no stop here, since it clears the stop before it changes the
    /// boot, and its requester, which checks the path only after it has written, finds this file
    /// and writes the stop again.
    fn create_carry_stop(&self, previous: &Self) -> io::Result<()> {
        if !previous.stop_follows_this_process()? {
            return Ok(());
        }
        for word in STOP_BOOT_WORDS {
            self.word(word)
                .store(previous.word(word).load(Ordering::SeqCst), Ordering::SeqCst);
        }
        self.word(STOP_WORD).store(
            previous.word(STOP_WORD).load(Ordering::SeqCst),
            Ordering::SeqCst,
        );
        Ok(())
    }

    /// Opens the recording's control file to read. A file of another build is refused as
    /// `InvalidData`, which allocates nothing, since a reader that polls goes on from it.
    pub fn open(root: &Path) -> io::Result<Self> {
        let path = root.join("recorder.control");
        let file = private::open_private_file(&path, false)?;
        let control = Self::map(&path, &file, false)?;
        control.validate(read_identity(root)?)?.map_err(refused)?;
        Ok(control)
    }

    /// Opens the recording's control file to write, refusing a file of another build as `open`
    /// does.
    pub fn open_writable(root: &Path) -> io::Result<Self> {
        Self::open_writable_checked(root)?.map_err(refused)
    }

    /// Opens the recording's control file as a worker the recorder of `authority` started, or
    /// gives the build of a file another build wrote, which the worker ends on.
    pub fn open_worker(root: &Path, authority: Identity) -> io::Result<Result<Self, OtherBuild>> {
        let opened = Self::open_writable_checked(root)?;
        if let Ok(control) = &opened {
            if control.authority() != authority {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
        }
        Ok(opened)
    }

    fn open_writable_checked(root: &Path) -> io::Result<Result<Self, OtherBuild>> {
        let path = root.join("recorder.control");
        let control = Self::map(&path, &private::open_private_file_writable(&path)?, true)?;
        Ok(control.validate(read_identity(root)?)?.map(|()| control))
    }

    /// Reads which build wrote the recording's control file and whether a stop was asked there,
    /// from a file any build with this MAGIC wrote. An absent file stays `NotFound`, apart from a
    /// file that fails the checks, which is `InvalidData`.
    pub fn read_across_builds(root: &Path) -> io::Result<Written> {
        let control = Self::open_across_builds(root, false)?;
        Ok(Written {
            build: control.word(BUILD_WORD).load(Ordering::SeqCst),
            stopping: control.stopping(),
        })
    }

    /// Opens a control file any build with this MAGIC wrote, checking all but the build word, so
    /// only the words every such build keeps in place may be used through it.
    fn open_across_builds(root: &Path, writable: bool) -> io::Result<Self> {
        let path = root.join("recorder.control");
        let file = if writable {
            private::open_private_file_writable(&path)?
        } else {
            private::open_private_file(&path, false)?
        };
        let control = Self::map(&path, &file, writable)?;
        control.validate_recording(read_identity(root)?)?;
        Ok(control)
    }

    /// Maps `file`, which was opened at `path`.
    fn map(path: &Path, file: &File, writable: bool) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if metadata.len() != u64::try_from(BYTES).map_err(io::Error::other)? {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let path = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
        let protection = if writable { 3 } else { 1 };
        let pointer = unsafe {
            mmap(
                std::ptr::null_mut(),
                BYTES,
                protection,
                1,
                file.as_raw_fd(),
                0,
            )
        };
        if pointer == std::ptr::with_exposed_provenance_mut(usize::MAX) {
            return Err(io::Error::last_os_error());
        }
        let words =
            NonNull::new(pointer.cast()).ok_or_else(|| io::Error::from(io::ErrorKind::Other))?;
        Ok(Self {
            words,
            writable,
            path,
            file: FileIdentity::of(&metadata),
        })
    }

    /// Whether the recording no longer keeps the file this maps, as when it was deleted, moved to
    /// the Trash or made again, or a link was put in its place, so that no stop request and no
    /// recorder can reach a process through this file again. Allocates nothing, so the collector
    /// asks after every tick.
    pub fn removed(&self) -> io::Result<bool> {
        let descriptor = unsafe { open(self.path.as_ptr(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC) };
        if descriptor < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(ENOENT | ENOTDIR | ELOOP) => Ok(true),
                _ => Err(error),
            };
        }
        let file = unsafe { File::from_raw_fd(descriptor) };

        Ok(FileIdentity::of(&file.metadata()?) != self.file)
    }

    /// Checks that the file keeps this layout, belongs to the recording `identity` names and
    /// was written by this build, giving the build of a file another build wrote.
    fn validate(&self, identity: Identity) -> io::Result<Result<(), OtherBuild>> {
        self.validate_recording(identity)?;
        let written = self.word(BUILD_WORD).load(Ordering::SeqCst);
        if written == super::BUILD {
            Ok(Ok(()))
        } else {
            Ok(Err(OtherBuild { written }))
        }
    }

    /// Checks that the file keeps this layout and belongs to the recording `identity` names.
    fn validate_recording(&self, identity: Identity) -> io::Result<()> {
        if self.word(0).load(Ordering::SeqCst) != MAGIC
            || self.word(1).load(Ordering::SeqCst) != identity.0[0]
            || self.word(2).load(Ordering::SeqCst) != identity.0[1]
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(())
    }

    fn word(&self, index: usize) -> &AtomicU64 {
        assert!(index < WORDS);
        unsafe { &*self.words.as_ptr().add(index) }
    }

    #[must_use]
    pub fn authority(&self) -> Identity {
        Identity([
            self.word(3).load(Ordering::SeqCst),
            self.word(4).load(Ordering::SeqCst),
        ])
    }

    #[must_use]
    pub fn stopping(&self) -> bool {
        self.word(STOP_WORD).load(Ordering::SeqCst) != 0
    }

    /// Asks a recording to stop from outside its controller, waiting for no lock, since the app
    /// asks on its main thread as it quits.
    pub fn request_recording_stop(root: &Path) -> io::Result<()> {
        Self::request_recording_stop_through(root, Self::open_writable)
    }

    /// Asks a recording another build may run to stop, as `request_recording_stop` does but
    /// skipping the build word, since the stop and its boot keep their words while MAGIC stands. A
    /// recording that needs a newer writer is refused, since this build could not start the
    /// recorder that replaces the one it stops.
    pub fn request_recording_stop_across_builds(root: &Path) -> io::Result<()> {
        Self::request_recording_stop_through(root, Self::request_recording_stop_across_builds_open)
    }

    /// Opens the control file a stop across builds writes to. The recording's writer is read
    /// after the file is opened, and the path is checked after the stop, so a newer build that
    /// replaces the recording at `root` in between is met on the next attempt.
    fn request_recording_stop_across_builds_open(root: &Path) -> io::Result<Self> {
        let control = Self::open_across_builds(root, true)?;
        if super::format::requires_newer_writer(root)? {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        Ok(control)
    }

    /// Writes the stop to the file `open` finds at `root`, then checks that the path still keeps
    /// that file. A renewal that replaced it before the check is asked again through the new
    /// file, and one that replaces it after the check carries the stop over (`create`), so the
    /// stop reaches whichever file survives.
    fn request_recording_stop_through(
        root: &Path,
        open: impl Fn(&Path) -> io::Result<Self>,
    ) -> io::Result<()> {
        for _attempt in 0..STOP_ATTEMPTS_MAX {
            let control = open(root)?;
            control.request_stop()?;
            if !control.removed()? {
                return Ok(());
            }
        }
        Err(io::Error::from(io::ErrorKind::WouldBlock))
    }

    pub fn request_stop(&self) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let boot = super::boot_identity()?;
        let requested_ns =
            crate::clock::Timebase::read()?.nanoseconds(unsafe { mach_absolute_time() })?;
        if !self.stop_names_boot(boot) {
            // Clearing first keeps a death between these stores from pairing the other boot's time
            // with this boot's words. No cohort can be reading it, since a boot ends every cohort.
            self.word(STOP_WORD).store(0, Ordering::SeqCst);
            for (word, value) in STOP_BOOT_WORDS.into_iter().zip(boot.0) {
                self.word(word).store(value, Ordering::SeqCst);
            }
        }
        // Zero means no stop, so a clock reading zero still has to read as a request.
        self.word(STOP_WORD)
            .store(requested_ns.max(1), Ordering::SeqCst);
        Ok(())
    }

    fn stop_names_boot(&self, boot: Identity) -> bool {
        STOP_BOOT_WORDS
            .into_iter()
            .zip(boot.0)
            .all(|(word, value)| self.word(word).load(Ordering::SeqCst) == value)
    }

    /// Whether the stop on this file came after this process started. A start that began first
    /// still has to serve it, however far it has got, while a start that began after it comes from
    /// someone who asked for recording again, so the finished stop must not reach the new cohort.
    /// The start is the process's, and an `exec` keeps it.
    fn stop_follows_this_process(&self) -> io::Result<bool> {
        if !self.stop_names_boot(super::boot_identity()?) {
            return Ok(false);
        }
        let timebase = crate::clock::Timebase::read()?;
        let own = crate::processes::read_usage(timebase, crate::processes::own_pid()?)?
            .map_err(own_start_error)?;
        Ok(self.word(STOP_WORD).load(Ordering::SeqCst) >= own.awake_ns_at_start)
    }

    pub fn read(&self, role: Role) -> io::Result<Health> {
        let base = role.start();
        for _attempt in 0..8 {
            let sequence = self.word(base).load(Ordering::SeqCst);
            if !sequence.is_multiple_of(2) {
                continue;
            }
            let mut values = [0; RECORD_VALUE_COUNT];
            for (index, value) in values.iter_mut().enumerate() {
                *value = self.word(base + index + 1).load(Ordering::SeqCst);
            }
            if self.word(base).load(Ordering::SeqCst) != sequence {
                continue;
            }
            return Health::decode(&values);
        }
        Err(io::Error::from(io::ErrorKind::WouldBlock))
    }

    fn publish(&self, role: Role, health: &Health) {
        assert!(self.writable);
        let base = role.start();
        let before = self.word(base).load(Ordering::SeqCst);
        // A successor may recover the odd sequence left by a dead writer under its role lock.
        let Some(sequence) = before.checked_add(2 - before % 2) else {
            unreachable!("lifecycle sequence exhausted")
        };
        self.word(base).store(sequence - 1, Ordering::SeqCst);
        for (index, value) in health.encode().iter().enumerate() {
            self.word(base + index + 1).store(*value, Ordering::SeqCst);
        }
        self.word(base).store(sequence, Ordering::SeqCst);
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        if unsafe { munmap(self.words.as_ptr().cast(), BYTES) } != 0 {
            crate::diagnostics::error(format_args!(
                "recorder control unmap: {}",
                io::Error::last_os_error()
            ));
        }
    }
}

impl Role {
    fn start(self) -> usize {
        RECORD_START
            + match self {
                Self::Controller => 0,
                Self::Collector => RECORD_WORDS,
                Self::Persister => 2 * RECORD_WORDS,
            }
    }
}

impl Health {
    pub fn own() -> io::Result<Self> {
        let pid = crate::processes::own_pid()?;
        let creation = creation(pid)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        Ok(Self {
            failure: Failure::None,
            pid,
            creation,
            state: State::Starting,
            heartbeat_ns: now()?,
            error: 0,
            retries: 0,
            next_attempt_ns: 0,
            run: Identity([0; 2]),
            publication: 0,
            events_end: 0,
        })
    }

    pub fn alive(&self) -> io::Result<bool> {
        if self.pid == 0 {
            return Ok(false);
        }
        Ok(creation(self.pid)?.is_some_and(|creation| creation == self.creation))
    }

    fn encode(&self) -> [u64; RECORD_VALUE_COUNT] {
        [
            u64::from(self.pid.cast_unsigned()),
            self.creation.unique_id,
            u64::from(self.creation.pid_version.cast_unsigned()),
            self.state.number(),
            self.heartbeat_ns,
            u64::from(self.error.cast_unsigned()),
            self.retries,
            self.next_attempt_ns,
            self.run.0[0],
            self.run.0[1],
            self.publication,
            super::BUILD,
            self.failure.number(),
            self.events_end,
        ]
    }

    fn decode(values: &[u64; RECORD_VALUE_COUNT]) -> io::Result<Self> {
        if values[0] != 0 && values[11] != super::BUILD {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let state = match values[3] {
            0 => State::Absent,
            1 => State::Starting,
            2 => State::Running,
            3 => State::Retrying,
            4 => State::Failed,
            5 => State::Stopping,
            6 => State::Stopped,
            _ => return Err(io::Error::from(io::ErrorKind::InvalidData)),
        };
        let narrow = |value| {
            u32::try_from(value)
                .map(u32::cast_signed)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
        };
        Ok(Self {
            failure: Failure::decode(values[12])?,
            pid: narrow(values[0])?,
            creation: ProcessCreation {
                unique_id: values[1],
                pid_version: narrow(values[2])?,
            },
            state,
            heartbeat_ns: values[4],
            error: narrow(values[5])?,
            retries: values[6],
            next_attempt_ns: values[7],
            run: Identity([values[8], values[9]]),
            publication: values[10],
            events_end: values[13],
        })
    }
}

impl Reporter {
    /// The caller holds this role's lifetime lock before publishing or replacing its record.
    pub fn new(control: Control, role: Role) -> io::Result<Self> {
        let health = Health::own()?;
        control.publish(role, &health);
        Ok(Self {
            control,
            role,
            health,
        })
    }

    #[must_use]
    pub fn control(&self) -> &Control {
        &self.control
    }

    pub fn set_state(&mut self, state: State) -> io::Result<()> {
        self.health.state = state;
        self.refresh()
    }

    /// Reports `run` with none of its events saved, so that a record never names a run beside
    /// the events saved of the run reported before it.
    pub fn update(&mut self, state: State, run: Identity, publication: u64) -> io::Result<()> {
        let saved = Saved {
            publication,
            events_end: 0,
        };
        self.update_run(state, run, saved)
    }

    /// Reports what a persister has saved of `run`, which it calls only once the save is
    /// durable, since the collector's event log lets go of the events reported here.
    pub fn update_saved(&mut self, state: State, run: Identity, saved: Saved) -> io::Result<()> {
        assert_eq!(self.role, Role::Persister);

        self.update_run(state, run, saved)
    }

    fn update_run(&mut self, state: State, run: Identity, saved: Saved) -> io::Result<()> {
        self.health.state = state;
        self.health.run = run;
        self.health.publication = saved.publication;
        self.health.events_end = saved.events_end;
        self.refresh()
    }

    pub fn retry(
        &mut self,
        failure: Failure,
        error: i32,
        retries: u64,
        next_attempt_ns: u64,
    ) -> io::Result<()> {
        self.health.failure = failure;
        self.health.state = State::Retrying;
        self.health.error = error;
        self.health.retries = retries;
        self.health.next_attempt_ns = next_attempt_ns;
        self.refresh()
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.health.heartbeat_ns = now()?;
        self.control.publish(self.role, &self.health);
        Ok(())
    }
}

/// The bare refusal of a control file of another build, which allocates nothing.
fn refused(_: OtherBuild) -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

pub fn now() -> io::Result<u64> {
    crate::clock::Timebase::read()?.nanoseconds(unsafe { mach_continuous_time() })
}

/// Nanoseconds on the clock that stops while the Mac sleeps, as the app's deadlines count.
pub fn awake_now() -> io::Result<u64> {
    crate::clock::Timebase::read()?.nanoseconds(unsafe { mach_absolute_time() })
}

fn own_start_error(unreadable: crate::processes::Unreadable) -> io::Error {
    io::Error::from(match unreadable {
        crate::processes::Unreadable::Refused => io::ErrorKind::PermissionDenied,
        crate::processes::Unreadable::Gone => io::ErrorKind::NotFound,
    })
}

fn creation(pid: i32) -> io::Result<Option<ProcessCreation>> {
    let mut result = Err(CreationError::NotRead);
    programs::read_creation(pid, false, &mut result);
    match result {
        Ok(value) => Ok(Some(value)),
        Err(CreationError::Gone(_)) => Ok(None),
        Err(
            CreationError::Refused(code)
            | CreationError::Unsupported(code)
            | CreationError::Syscall(code),
        ) => Err(io::Error::from_raw_os_error(code)),
        Err(CreationError::Size(_) | CreationError::NotRead) => {
            Err(io::Error::from(io::ErrorKind::InvalidData))
        }
    }
}

impl State {
    fn number(self) -> u64 {
        match self {
            Self::Absent => 0,
            Self::Starting => 1,
            Self::Running => 2,
            Self::Retrying => 3,
            Self::Failed => 4,
            Self::Stopping => 5,
            Self::Stopped => 6,
        }
    }
}

impl Failure {
    fn number(self) -> u64 {
        match self {
            Self::None => 0,
            Self::Launch => 1,
            Self::Operating => 2,
            Self::Resource => 3,
            Self::Configuration => 4,
            Self::Invariant => 5,
            Self::Ownership => 6,
            Self::OtherBuild => 7,
        }
    }

    fn decode(value: u64) -> io::Result<Self> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::Launch),
            2 => Ok(Self::Operating),
            3 => Ok(Self::Resource),
            4 => Ok(Self::Configuration),
            5 => Ok(Self::Invariant),
            6 => Ok(Self::Ownership),
            7 => Ok(Self::OtherBuild),
            _ => Err(io::Error::from(io::ErrorKind::InvalidData)),
        }
    }
}

impl Default for Health {
    fn default() -> Self {
        Self {
            failure: Failure::None,
            pid: 0,
            creation: ProcessCreation {
                unique_id: 0,
                pid_version: 0,
            },
            state: State::Absent,
            heartbeat_ns: 0,
            error: 0,
            retries: 0,
            next_attempt_ns: 0,
            run: Identity([0; 2]),
            publication: 0,
            events_end: 0,
        }
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        if matches!(
            self.health.state,
            State::Starting | State::Running | State::Retrying | State::Stopping
        ) {
            self.health.state = State::Failed;
            self.control.publish(self.role, &self.health);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocator_count::allocator_calls_in;
    use std::path::PathBuf;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            let path = scratch::directory().join(format!(
                "fd-control-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            private::create_private_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn publishes_exact_health_without_allocating_after_startup() {
        // Goal: the collector's structured status costs no continuing Rust allocation.
        // Method: publish/read a complete role record through independent mappings.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let mut reporter = Reporter::new(control, Role::Collector).unwrap();
        let reader = Control::open(&directory.0).unwrap();
        let calls = allocator_calls_in(|| {
            reporter
                .update(State::Running, Identity([11, 12]), 9_007_199_254_740_993)
                .unwrap();
            let health = reader.read(Role::Collector).unwrap();
            assert_eq!(health.run, Identity([11, 12]));
            assert_eq!(health.publication, 9_007_199_254_740_993);
            assert!(health.alive().unwrap());
        });
        assert_eq!(calls, 0);
    }

    #[test]
    fn a_control_file_still_at_its_path_is_not_removed_and_asking_allocates_nothing() {
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();

        let mut removed = None;
        let calls = allocator_calls_in(|| removed = Some(control.removed().unwrap()));

        assert_eq!(removed, Some(false));
        assert_eq!(calls, 0);
    }

    #[test]
    fn a_control_file_whose_recording_was_deleted_is_removed() {
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();

        std::fs::remove_file(directory.0.join("recorder.control")).unwrap();

        assert!(control.removed().unwrap());
    }

    #[test]
    fn a_control_file_made_again_at_its_path_is_removed() {
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let bytes = std::fs::read(directory.0.join("recorder.control")).unwrap();

        private::atomic_write(&directory.0, "recorder.control", &bytes).unwrap();

        assert!(control.removed().unwrap());
    }

    #[test]
    fn reads_the_saved_tick_and_the_saved_events_end_a_persister_reported() {
        // Goal: a reader of the control file learns how far a persister saved a run's ticks
        // and how far it saved the run's events, each as the persister reported it.
        // Method: report two ends that differ through one mapping and read the persister's
        // record through another.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let mut reporter = Reporter::new(control, Role::Persister).unwrap();
        let reader = Control::open(&directory.0).unwrap();

        reporter
            .update_saved(
                State::Running,
                Identity([11, 12]),
                Saved {
                    publication: 7,
                    events_end: 4_097,
                },
            )
            .unwrap();

        let health = reader.read(Role::Persister).unwrap();
        assert_eq!(health.publication, 7);
        assert_eq!(health.events_end, 4_097);
    }

    #[test]
    fn reports_no_saved_events_of_a_run_reported_without_them() {
        // Goal: the saved events a record names are those of the run it names, so a reader
        // never takes the events saved of one run as saved of the run reported after it.
        // Method: report the saved events of one run, report another run with none, and read
        // the record through another mapping.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let mut reporter = Reporter::new(control, Role::Persister).unwrap();
        let reader = Control::open(&directory.0).unwrap();
        let saved = Saved {
            publication: 7,
            events_end: 4_097,
        };
        reporter
            .update_saved(State::Running, Identity([11, 12]), saved)
            .unwrap();

        reporter
            .update(State::Running, Identity([13, 14]), 1)
            .unwrap();

        let health = reader.read(Role::Persister).unwrap();
        assert_eq!(health.run, Identity([13, 14]));
        assert_eq!(health.events_end, 0);
    }

    #[test]
    fn refuses_torn_health_after_a_bounded_number_of_reads() {
        // Goal: a crashed writer cannot leave a reader spinning indefinitely.
        // Method: leave an odd publication sequence and read the role through production.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        control
            .word(Role::Persister.start())
            .store(1, Ordering::SeqCst);
        assert_eq!(
            control.read(Role::Persister).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn repairs_interrupted_initialization_only_without_worker_owners() {
        // Goal: an initialization crash can recover without replacing live shared backing.
        // Method: leave an invalid private file, first with a role lock and then without it.
        let directory = Directory::new();
        {
            let registration =
                private::FileLock::wait_short(&directory.0.join("registration.lock")).unwrap();
            recording_identity(&directory.0, &registration).unwrap();
        }
        private::atomic_write(&directory.0, "recorder.control", &[0; BYTES]).unwrap();
        let owner = private::FileLock::try_lock(&directory.0.join("collector.lock")).unwrap();
        assert_eq!(
            Control::create(&directory.0).err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(owner);
        let control = Control::create(&directory.0).unwrap();
        assert!(!control.stopping());
        assert_eq!(control.read(Role::Collector).unwrap().state, State::Absent);
    }

    /// Moves a requested stop to before this process started, as a stop that had finished long
    /// before this start would be.
    fn age_stop(control: &Control) {
        control.word(STOP_WORD).store(1, Ordering::SeqCst);
    }

    #[test]
    fn a_stop_reaches_the_file_that_survives_in_every_order_of_its_steps_and_a_renewal() {
        // Goal: a stop request, which takes no lock, is never lost to a renewal that replaces the
        // file it writes to, whatever order the two take their steps in.
        // Method: leave a finished stop, then run the request's open, stop and path check and
        // the renewal's judgment, replacement and carry in each of the 20 orders that keep each
        // side's own order, asking again as the request does where its check finds the file
        // replaced, and read the file that survives.
        let orders = (0..1_u32 << 6).filter(|order| order.count_ones() == 3);
        for order in orders {
            let directory = Directory::new();
            let root = directory.0.as_path();
            let finished = Control::create(root).unwrap();
            finished.request_stop().unwrap();
            age_stop(&finished);
            let identity = read_identity(root).unwrap();
            let mut request = None;
            let mut judgment = None;
            let mut renewed = None;
            let (mut request_step, mut renewal_step) = (0, 0);

            for position in 0..6 {
                if order & (1 << position) != 0 {
                    match request_step {
                        0 => request = Some(Control::open_writable(root).unwrap()),
                        1 => request.as_ref().unwrap().request_stop().unwrap(),
                        _ => {
                            if request.as_ref().unwrap().removed().unwrap() {
                                Control::request_recording_stop(root).unwrap();
                            }
                        }
                    }
                    request_step += 1;
                } else {
                    match (renewal_step, &judgment) {
                        (0, _) => judgment = Some(Control::create_judge(root).unwrap()),
                        (1, Some(Judgment::Renew(_))) => {
                            renewed = Some(Control::create_renew(root, identity).unwrap());
                        }
                        (2, Some(Judgment::Renew(Some(previous)))) => {
                            renewed
                                .as_ref()
                                .unwrap()
                                .create_carry_stop(previous)
                                .unwrap();
                        }
                        _ => {}
                    }
                    renewal_step += 1;
                }
            }

            assert!(
                Control::open(root).unwrap().stopping(),
                "the order {order:06b}, a set bit for each of the request's steps, lost the stop"
            );
        }
    }

    #[test]
    fn a_stop_that_lands_after_a_renewal_judged_the_file_reaches_the_renewal() {
        // Goal: a stop request finished on a file the renewal has judged but not yet replaced is
        // carried to the file that replaces it.
        // Method: leave a finished stop, judge the file as a relaunch does, ask for the stop
        // through the request, then let the renewal replace the file.
        let directory = Directory::new();
        let root = directory.0.as_path();
        let finished = Control::create(root).unwrap();
        finished.request_stop().unwrap();
        age_stop(&finished);
        let judgment = Control::create_judge(root).unwrap();

        Control::request_recording_stop(root).unwrap();
        let renewed = Control::create_settle(root, read_identity(root).unwrap(), judgment).unwrap();

        assert_ne!(renewed.authority(), finished.authority());
        assert!(renewed.stopping());
    }

    /// Renews the recording at `root` as a relaunch would, its finished stop aged first so the
    /// renewal replaces the file.
    fn renew_after_a_finished_stop(root: &Path) {
        age_stop(&Control::open_writable(root).unwrap());
        let Judgment::Renew(Some(previous)) = Control::create_judge(root).unwrap() else {
            panic!("a finished stop with no worker is renewed");
        };
        let renewed = Control::create_renew(root, read_identity(root).unwrap()).unwrap();
        renewed.create_carry_stop(&previous).unwrap();
    }

    #[test]
    fn a_stop_written_to_a_file_a_renewal_replaced_after_it_was_opened_reaches_the_renewal() {
        // Goal: a stop that lands on a file already replaced, after the renewal carried what it
        // found, is asked again through the file that replaced it.
        // Method: open the file as the request does, then renew the recording completely before
        // the request writes, and read the file that survives.
        let directory = Directory::new();
        let root = directory.0.as_path();
        drop(Control::create(root).unwrap());
        let opened = std::cell::Cell::new(false);

        Control::request_recording_stop_through(root, |root| {
            let control = Control::open_writable(root)?;
            if !opened.replace(true) {
                renew_after_a_finished_stop(root);
            }
            Ok(control)
        })
        .unwrap();

        assert!(Control::open(root).unwrap().stopping());
    }

    #[test]
    fn a_stop_whose_file_is_replaced_at_every_attempt_gives_up() {
        // Goal: a request ends when recorders renew the file faster than it can write a stop.
        // Method: renew the recording after every open the request makes.
        let directory = Directory::new();
        let root = directory.0.as_path();
        drop(Control::create(root).unwrap());
        let opens = std::cell::Cell::new(0);

        let result = Control::request_recording_stop_through(root, |root| {
            let control = Control::open_writable(root)?;
            opens.set(opens.get() + 1);
            renew_after_a_finished_stop(root);
            Ok(control)
        });

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(opens.get(), STOP_ATTEMPTS_MAX);
    }

    #[test]
    fn a_stop_racing_a_renewal_reaches_the_file_that_survives() {
        // Goal: a stop after this process started is not stored on a file about to be replaced.
        // Method: leave a finished stop, then race a renewal against a stop at stepped delays that
        // land before, inside and after the renewal's sync, and read whichever file survives.
        let directory = Directory::new();
        let root = directory.0.as_path();
        drop(Control::create(root).unwrap());
        for delay_us in (0..2_400).step_by(100) {
            let previous = Control::open_writable(root).unwrap();
            previous.request_stop().unwrap();
            age_stop(&previous);

            std::thread::scope(|scope| {
                let renewal = scope.spawn(|| drop(Control::create(root).unwrap()));
                std::thread::sleep(std::time::Duration::from_micros(delay_us));
                Control::request_recording_stop(root).unwrap();
                renewal.join().unwrap();
            });

            assert!(
                Control::open(root).unwrap().stopping(),
                "a stop {delay_us} us after the renewal began was lost"
            );
        }
    }

    #[test]
    fn a_stop_reaches_the_recording_while_another_process_holds_its_registration() {
        // Goal: a stop request, which the app makes on its main thread as it quits, waits for no
        // registration, such as a recorder creating the recording through many full syncs.
        // Method: hold the registration lock through another open for the whole request.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let _registration =
            private::FileLock::try_lock(&directory.0.join("registration.lock")).unwrap();

        Control::request_recording_stop(&directory.0).unwrap();

        assert!(control.stopping());
    }

    #[test]
    fn a_stop_across_builds_reaches_the_recording_while_another_process_holds_its_registration() {
        // Goal: the app's step that stops another build's helpers waits for no registration.
        // Method: hold the registration lock through another open for the whole request.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        control.word(BUILD_WORD).fetch_xor(1, Ordering::SeqCst);
        let _registration =
            private::FileLock::try_lock(&directory.0.join("registration.lock")).unwrap();

        Control::request_recording_stop_across_builds(&directory.0).unwrap();

        assert!(control.stopping());
    }

    #[test]
    fn a_stop_on_a_file_stopped_in_another_boot_reaches_the_next_cohort_this_boot() {
        // Goal: a stop names this boot even on a file whose previous stop named another.
        // Method: leave a stop from another boot, stop again, then create as a relaunch would.
        let directory = Directory::new();
        let old = Control::create(&directory.0).unwrap();
        old.request_stop().unwrap();
        old.word(STOP_BOOT_WORDS[0]).fetch_xor(1, Ordering::SeqCst);
        old.request_stop().unwrap();

        let next = Control::create(&directory.0).unwrap();

        assert_eq!(next.authority(), old.authority());
        assert!(next.stopping());
    }

    #[test]
    fn a_stop_after_this_process_started_reaches_the_cohort_it_starts() {
        // Goal: a stop landing while a relaunch is still starting is not taken for a finished one.
        // Method: stop on the old file after this process began, with no worker lock held, then
        // create as the relaunch would.
        let directory = Directory::new();
        let old = Control::create(&directory.0).unwrap();
        let authority = old.authority();
        old.request_stop().unwrap();

        let next = Control::create(&directory.0).unwrap();

        assert_eq!(next.authority(), authority);
        assert!(next.stopping());
    }

    #[test]
    fn a_stop_from_another_boot_cannot_reach_the_cohort_this_process_starts() {
        // Goal: a stop from another boot is discarded, though its time can read later than this
        // start because the awake clock restarts at boot.
        // Method: leave the stop's time ahead of this process and change only its boot words.
        let directory = Directory::new();
        let old = Control::create(&directory.0).unwrap();
        old.request_stop().unwrap();
        old.word(STOP_BOOT_WORDS[0]).fetch_xor(1, Ordering::SeqCst);

        let next = Control::create(&directory.0).unwrap();

        assert_ne!(next.authority(), old.authority());
        assert!(!next.stopping());
    }

    #[test]
    fn an_old_stop_cannot_target_a_replacement_cohort() {
        // Goal: a stale client's mapped stop request cannot stop the next recording cohort.
        // Method: stop an empty cohort before this process began, renew it, then issue another
        // stop on the old mapping.
        let directory = Directory::new();
        let old = Control::create(&directory.0).unwrap();
        old.request_stop().unwrap();
        age_stop(&old);
        let next = Control::create(&directory.0).unwrap();
        old.request_stop().unwrap();
        assert_ne!(old.authority(), next.authority());
        assert!(!next.stopping());
    }

    #[test]
    fn retains_authority_and_backing_for_a_surviving_worker() {
        // Goal: controller relaunch does not orphan the active worker's control mapping.
        // Method: keep a real process identity in the worker record while opening a controller.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let authority = control.authority();
        let _lock = private::FileLock::try_lock(&directory.0.join("collector.lock")).unwrap();
        let mut worker = Reporter::new(control, Role::Collector).unwrap();
        worker.update(State::Running, Identity([1, 2]), 3).unwrap();
        let replacement = Control::create(&directory.0).unwrap();
        replacement.request_stop().unwrap();
        assert_eq!(replacement.authority(), authority);
        assert!(worker.control().stopping());
    }

    #[test]
    fn a_read_only_observer_cannot_request_shutdown() {
        // Goal: health inspection alone grants no write mapping.
        // Method: open the reader API and try its explicit stop operation.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let reader = Control::open(&directory.0).unwrap();
        assert_eq!(
            reader.request_stop().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!control.stopping());
    }

    #[test]
    fn incompatible_protocol_or_build_cannot_replace_a_worker_owned_mapping() {
        // Goal: a live foreign cohort cannot be adopted or replaced through a matching PID.
        // Method: corrupt each compatibility field while the worker retains its role lock.
        for field in [0, 6] {
            let directory = Directory::new();
            let control = Control::create(&directory.0).unwrap();
            let authority = control.authority();
            let _owner = private::FileLock::try_lock(&directory.0.join("collector.lock")).unwrap();
            control.word(field).fetch_xor(1, Ordering::SeqCst);
            assert_eq!(
                Control::open(&directory.0).err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
            assert_eq!(
                Control::create(&directory.0).err().unwrap().kind(),
                io::ErrorKind::WouldBlock
            );
            assert_eq!(control.authority(), authority);
            assert!(!control.stopping());
        }
    }

    #[test]
    fn a_worker_names_the_build_of_a_control_file_another_build_wrote() {
        // Goal: a worker that a recorder of another build started learns which build that is,
        // as its own outcome, so it can end rather than be started again.
        // Method: stamp another build into a real control file's build word, as a recorder of
        // another build leaves it, then open it as a worker under the file's authority.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let written = super::super::BUILD ^ 1;
        control.word(BUILD_WORD).store(written, Ordering::SeqCst);

        let opened = Control::open_worker(&directory.0, control.authority());

        assert_eq!(opened.unwrap().err(), Some(OtherBuild { written }));
    }

    #[test]
    fn a_worker_opens_a_control_file_of_its_own_build() {
        // Goal: a worker the recorder of its own build started opens the recording's control
        // file. Method: open a control file this build made, under its authority.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();

        let opened = Control::open_worker(&directory.0, control.authority());

        assert!(opened.unwrap().is_ok());
    }

    #[test]
    fn a_worker_of_another_recorder_is_refused() {
        // Goal: a worker started under another recorder's authority is refused as before.
        // Method: open a control file this build made under an authority it does not hold.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let other = Identity([control.authority().0[0] ^ 1, control.authority().0[1]]);

        let opened = Control::open_worker(&directory.0, other);

        assert_eq!(
            opened.err().map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
    }

    #[test]
    fn a_role_record_must_match_the_worker_cohort_build() {
        // Goal: coherent health from a different worker build never establishes adoption.
        // Method: keep a valid control header while changing only the role's build word.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let _owner = private::FileLock::try_lock(&directory.0.join("collector.lock")).unwrap();
        let worker = Reporter::new(control, Role::Collector).unwrap();
        worker
            .control()
            .word(Role::Collector.start() + 12)
            .fetch_xor(1, Ordering::SeqCst);
        assert_eq!(
            worker.control().read(Role::Collector).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn reads_the_build_and_the_stop_of_a_control_file_another_build_wrote() {
        // Goal: a build learns which build wrote a control file it cannot open, and whether a
        // stop was asked there.
        // Method: change only the build word of a real control file and read it across builds.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        control.word(BUILD_WORD).fetch_xor(1, Ordering::SeqCst);

        let written = Control::read_across_builds(&directory.0).unwrap();

        let expected = Written {
            build: super::super::BUILD ^ 1,
            stopping: false,
        };
        assert_eq!(written, expected);
    }

    #[test]
    fn a_read_across_builds_refuses_another_magic_or_recording() {
        // Goal: a file of another layout or another recording never passes for another build's.
        // Method: change the MAGIC and each identity word of a real control file in turn.
        for field in [0, 1, 2] {
            let directory = Directory::new();
            let control = Control::create(&directory.0).unwrap();
            control.word(field).fetch_xor(1, Ordering::SeqCst);

            let result = Control::read_across_builds(&directory.0);

            assert_eq!(
                result.unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "{field}"
            );
        }
    }

    #[test]
    fn a_read_across_builds_refuses_a_control_file_of_another_size() {
        // Goal: a file of another size never passes for another build's control file.
        // Method: lengthen a real control file by one word and read it across builds.
        let directory = Directory::new();
        drop(Control::create(&directory.0).unwrap());
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(directory.0.join("recorder.control"))
            .unwrap();
        file.set_len(u64::try_from(BYTES + 8).unwrap()).unwrap();

        let result = Control::read_across_builds(&directory.0);

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_read_across_builds_of_a_recording_without_a_control_file_finds_none() {
        // Goal: an absent control file stays apart from one that fails the checks.
        // Method: read across builds in a directory that holds no control file.
        let directory = Directory::new();

        let result = Control::read_across_builds(&directory.0);

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_stop_across_builds_reaches_a_control_file_another_build_wrote() {
        // Goal: this build can ask another build's recording to stop.
        // Method: change only the build word of a real control file and ask across builds.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        control.word(BUILD_WORD).fetch_xor(1, Ordering::SeqCst);

        Control::request_recording_stop_across_builds(&directory.0).unwrap();

        assert!(control.stopping());
    }

    #[test]
    fn a_stop_across_builds_refuses_a_file_of_another_magic() {
        // Goal: a stop across builds writes nothing into a file of another layout.
        // Method: change the MAGIC of a real control file and ask across builds.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        control.word(0).fetch_xor(1, Ordering::SeqCst);

        let result = Control::request_recording_stop_across_builds(&directory.0);

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(!control.stopping());
    }

    #[test]
    fn a_stop_across_builds_refuses_a_recording_that_needs_a_newer_writer() {
        // Goal: an older app never stops a recording whose writer it could not replace.
        // Method: raise the writer the recording's identity requires past this build's, then ask
        // across builds.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let identity = std::fs::read_to_string(directory.0.join("identity")).unwrap();
        let mut lines: Vec<&str> = identity.lines().collect();
        let newer = format!("{:08x}", super::super::format::WRITER_PROTOCOL + 1);
        lines[2] = &newer;
        let raised = format!("{}\n", lines.join("\n"));
        private::atomic_write(&directory.0, "identity", raised.as_bytes()).unwrap();

        let result = Control::request_recording_stop_across_builds(&directory.0);

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Unsupported);
        assert!(!control.stopping());
    }

    #[test]
    fn a_stop_across_builds_reaches_a_recording_that_needs_an_older_writer() {
        // Goal: a newer app stops the helpers an older build left, whose recording it replaces.
        // Method: lower the writer the recording's identity requires below this build's, then ask
        // across builds and read the stop.
        let directory = Directory::new();
        let control = Control::create(&directory.0).unwrap();
        let identity = std::fs::read_to_string(directory.0.join("identity")).unwrap();
        let mut lines: Vec<&str> = identity.lines().collect();
        let older = format!("{:08x}", super::super::format::WRITER_PROTOCOL - 1);
        lines[2] = &older;
        let lowered = format!("{}\n", lines.join("\n"));
        private::atomic_write(&directory.0, "identity", lowered.as_bytes()).unwrap();

        Control::request_recording_stop_across_builds(&directory.0).unwrap();

        assert!(control.stopping());
    }

    #[test]
    fn the_stop_and_its_boot_keep_their_words_while_the_magic_stands() {
        // Goal: a build reading another build's control file finds the build, the stop and its
        // boot where that build wrote them, so moving one of them needs a new MAGIC.
        // Method: pin the MAGIC, ask for a stop across builds, and read the words from the file's
        // bytes at their fixed places.
        assert_eq!(
            MAGIC, 0x6664_6374_726c_0002,
            "Moving a word of the header needs a new MAGIC"
        );
        let directory = Directory::new();
        drop(Control::create(&directory.0).unwrap());

        Control::request_recording_stop_across_builds(&directory.0).unwrap();

        let bytes = std::fs::read(directory.0.join("recorder.control")).unwrap();
        let word = |index: usize| {
            u64::from_ne_bytes(bytes[index * 8..(index + 1) * 8].try_into().unwrap())
        };
        assert_eq!(word(6), super::super::BUILD);
        assert_ne!(word(5), 0);
        assert_eq!([word(7), word(8)], super::super::boot_identity().unwrap().0);
    }
}
