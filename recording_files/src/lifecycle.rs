//! What the recording process does with its files (docs/recording-format.md, Sealing, Recovery,
//! Retention, Which hours get a file and Which days get a file): the acquisition thread appends
//! each second to the open file through an `Appender`, and the seal thread, once a minute, has
//! the builder process turn the open files the appender has left into minute files and write the
//! hour and day files of ended hours and days, and deletes what the retention period no longer
//! keeps, through a `Sealer`. Both take every clock reading as an argument, so a test drives
//! them through any order of clock steps, reboots and crashes.
use std::fs::File;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::build_process::{MinuteSeal, Sealed, Stamping};
use crate::directory::{Directory, Listing};
use crate::names::{Name, date_name, day_of_date};
use crate::period::{LeftOut, Period, PeriodName};

mod acl;
#[cfg(test)]
mod acl_tests;
mod append;
mod child;
#[cfg(test)]
mod clock_tests;
#[cfg(test)]
mod harness;
#[cfg(test)]
mod model_tests;
mod seal;
#[cfg(test)]
mod tests;

pub use append::{Appender, AppenderStart, Outcome};
pub use child::{BUILD_DEADLINE, ChildBuild, RECORDING_PATH_BYTES_MAX, SEAL_DEADLINE};
pub use seal::{Failure, Notice, PassStep, Sealer};

/// The most day directories a recording holds, entries a day directory holds, and entries
/// `open/` holds, that the process lists (docs/recording-format.md, Listing directories).
pub const DAY_DIRECTORIES_MAX: usize = 4_096;
pub const DAY_ENTRIES_MAX: usize = 65_536;
pub const OPEN_ENTRIES_MAX: usize = 4_096;
/// The most ended hours and days the process keeps waiting for their files.
pub const PENDING_HOURS_MAX: usize = 1_024;
pub const PENDING_DAYS_MAX: usize = 64;
/// The most open files a seal pass seals, oldest first.
pub const SEALS_PER_PASS_MAX: usize = 4;
/// The most files retention deletes in one pass.
pub const DELETIONS_PER_PASS_MAX: usize = 4_096;
/// The tries a seal or a build gets: the first and the next two passes'.
pub const TRIES_MAX: u8 = 3;

/// Why a start was refused, which the process writes as the reason it stopped.
#[derive(Debug)]
pub enum StartRefusal {
    /// The recording directory, `open/` or a day directory is not a directory the user owns
    /// with mode 700 and no ACL entry, so the process changes and deletes nothing it found.
    DirectoryRefused,
    /// Another recording process holds the lock.
    LockHeld,
    Io(io::Error),
}

impl std::fmt::Display for StartRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DirectoryRefused => formatter.write_str("the data directory is refused"),
            Self::LockHeld => formatter.write_str("another recording process holds the lock"),
            Self::Io(error) => write!(formatter, "{error}"),
        }
    }
}

impl From<io::Error> for StartRefusal {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A recording directory the process holds the lock of.
pub struct Recording {
    root: Directory,
    open: Directory,
    path: PathBuf,
    _lock: File,
}

impl Recording {
    /// Opens the recording at `path`, making it mode 700 with no ACL entry where it is new,
    /// checks that it is a private directory the user owns, takes its lock, makes `open/` where
    /// it is new, and checks `open/` and each day directory.
    pub fn open(path: &Path) -> Result<Self, StartRefusal> {
        let made = match std::fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(StartRefusal::Io(error)),
        };
        let root = Directory::open(path).map_err(|_| StartRefusal::DirectoryRefused)?;
        if made {
            inherited_clear(&root)?;
        }
        if !owned_private(root.file())? {
            return Err(StartRefusal::DirectoryRefused);
        }
        let lock = match root.lock(&Name::text("lock")) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Err(StartRefusal::LockHeld);
            }
            Err(error) => return Err(StartRefusal::Io(error)),
        };
        let open_name = Name::text("open");
        let open_made = match root.make_directory(&open_name) {
            Ok(()) => {
                root.sync()?;
                true
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(StartRefusal::Io(error)),
        };
        let open = root
            .open_directory(&open_name)
            .map_err(|_| StartRefusal::DirectoryRefused)?;
        if open_made {
            inherited_clear(&open)?;
        }
        if !owned_private(open.file())? {
            return Err(StartRefusal::DirectoryRefused);
        }
        if !days_private(&root)? {
            return Err(StartRefusal::DirectoryRefused);
        }
        Ok(Self {
            root,
            open,
            path: path.to_path_buf(),
            _lock: lock,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn root(&self) -> &Directory {
        &self.root
    }

    pub(crate) fn open_directory(&self) -> &Directory {
        &self.open
    }
}

/// Whether `directory` belongs to this user and no one else may enter it, by its mode or by an
/// ACL entry.
fn owned_private(directory: &File) -> io::Result<bool> {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    let metadata = directory.metadata()?;
    // SAFETY: `getuid` takes nothing and always succeeds.
    let user = unsafe { getuid() };
    let by_mode = metadata.is_dir() && metadata.uid() == user && metadata.mode() & 0o777 == 0o700;
    Ok(by_mode && !acl::acl_carried(directory)?)
}

/// Removes the ACL entries a directory the process just made inherited from its parent, so a
/// folder that shares its contents does not share the recording.
fn inherited_clear(directory: &Directory) -> io::Result<()> {
    if acl::acl_carried(directory.file())? {
        acl::acl_clear(directory.file())?;
    }
    Ok(())
}

/// Whether every day directory of `root` is private, as `owned_private` says, so a start
/// refuses a recording whose sealed files another user may read. A listing past its bound
/// checks the days it read, as the sealer's listing does.
fn days_private(root: &Directory) -> io::Result<bool> {
    let mut days = Vec::with_capacity(DAY_DIRECTORIES_MAX);
    Listing::new().list(root, DAY_DIRECTORIES_MAX, |name| {
        if let Ok(day) = day_of_date(name) {
            days.push(day);
        }
    })?;
    for day in days {
        let directory = match root.open_directory(&date_name(day)) {
            Ok(directory) => directory,
            // A day directory retention deleted since the listing is no longer a question, and
            // a file named as a date is a name the process did not write, which it leaves alone.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        };
        if !owned_private(directory.file())? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Who a run is, and what its appender tells its sealer: the one value both take, so the two
/// never disagree on whose files are the run's.
#[derive(Clone, Debug)]
pub struct Run {
    pub identity: [u8; 16],
    /// The boot the run reads in, as the 128 bits of its session UUID.
    pub boot: u128,
    pub shared: Arc<Shared>,
}

/// What the appender tells the sealer: the parts below which every open file of the run is
/// closed, and the wall minute of the file it appends to, `u64::MAX` where it holds none.
#[derive(Debug)]
pub struct Shared {
    closed_below: AtomicU32,
    current_minute: AtomicU64,
}

impl Shared {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            closed_below: AtomicU32::new(0),
            current_minute: AtomicU64::new(u64::MAX),
        })
    }

    fn closed_below(&self) -> u32 {
        self.closed_below.load(Ordering::Acquire)
    }

    fn current_minute(&self) -> Option<u64> {
        let minute = self.current_minute.load(Ordering::Acquire);
        (minute != u64::MAX).then_some(minute)
    }
}

/// A build of one hour or day file, which the sealer asks of the builder process.
pub struct BuildRequest<'names> {
    pub period: Period,
    pub name: PeriodName,
    /// The day directory the inputs are in.
    pub date: &'names Name,
    pub inputs: &'names [Name],
    /// The inputs the listing left out past the build's bound, which the file counts.
    pub inputs_past_bound: u64,
    /// The temporary name in `open/` the build writes, synced, and the sealer renames in.
    pub output: &'names Name,
}

/// A seal of one open file of `open/`, which the sealer asks of the builder process.
#[derive(Clone, Copy)]
pub struct SealRequest<'names> {
    /// The recording's `open/`, which the sealer holds open.
    pub open: &'names Directory,
    /// The open file's name in `open/`, beside which the seal writes the minute's temporary file.
    pub name: &'names Name,
    pub stamping: Stamping,
}

/// Seals one open file and builds one hour or day file: in production a builder process
/// (`ChildBuild`), which exits after the seal or the build, and in a test the same work in the
/// test's process.
pub trait Build {
    fn build(&mut self, recording: &Path, request: &BuildRequest<'_>) -> io::Result<LeftOut>;
    fn seal(&mut self, recording: &Path, request: &SealRequest<'_>) -> io::Result<Sealed>;
}

/// The seals and builds in this process, for tests and tools, through a seal's room taken when
/// it is made, so a seal allocates nothing after.
pub struct InProcessBuild {
    seal: MinuteSeal,
}

impl InProcessBuild {
    #[must_use]
    pub fn new() -> Self {
        Self {
            seal: MinuteSeal::new(),
        }
    }
}

impl Default for InProcessBuild {
    fn default() -> Self {
        Self::new()
    }
}

impl Build for InProcessBuild {
    fn build(&mut self, recording: &Path, request: &BuildRequest<'_>) -> io::Result<LeftOut> {
        let directory = recording.join(request.date.as_str());
        let inputs: Vec<PathBuf> = request
            .inputs
            .iter()
            .map(|input| directory.join(input.as_str()))
            .collect();
        let output = recording.join("open").join(request.output.as_str());
        crate::build_process::build_file(
            request.period,
            &inputs,
            request.name,
            request.inputs_past_bound,
            &output,
        )
    }

    fn seal(&mut self, _recording: &Path, request: &SealRequest<'_>) -> io::Result<Sealed> {
        self.seal.seal(request.open, request.name, request.stamping)
    }
}

/// The steps of a seal and a build, after each of which a test may stop the pass as a crash
/// would, or read the recording as a reader would.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    MinuteWritten,
    MinuteRenamed,
    MinuteDirectorySynced,
    OpenDeleted,
    PeriodWritten(Period),
    PeriodRenamed(Period),
    PeriodReplacedDeleted(Period),
    RetentionDeleted,
}

/// A test's stop of a pass between two of its steps, as a crash there would stop it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crash;

/// The test's hold on a pass between its steps. Production passes `no_steps`.
pub type Steps<'hook> = &'hook mut dyn FnMut(Step) -> Result<(), Crash>;

/// The steps of a pass that nothing watches.
pub fn no_steps(_: Step) -> Result<(), Crash> {
    Ok(())
}
