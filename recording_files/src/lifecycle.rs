//! What the recording process does with its files (docs/recording-format.md, Sealing, Recovery,
//! Retention, Which hours get a file and Which days get a file): the acquisition thread appends
//! each second to the open file through an `Appender`, and the seal thread, once a minute, turns
//! the open files the appender has left into minute files, has the builder process write the
//! hour and day files of ended hours and days, and deletes what the retention period no longer
//! keeps, through a `Sealer`. Both take every clock reading as an argument, so a test drives
//! them through any order of clock steps, reboots and crashes.
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::directory::{Directory, Listing, Synced};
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
pub(crate) mod harness;
#[cfg(test)]
mod held_build;
#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod recovery_tests;
mod reserve;
mod seal;
#[cfg(feature = "process-history")]
pub mod sensitive;
#[cfg(test)]
mod tests;

pub use append::{AppendPosition, Appender, AppenderStart, Checkpoint, CheckpointSync, Outcome};
pub use child::{
    BUILD_DEADLINE, BuilderOfAnotherBuild, ChildBuild, OTHER_BUILD_EXIT_STATUS,
    RECORDING_PATH_BYTES_MAX,
};
pub use seal::{Cleanup, Failure, Notice, PassStep, Sealer};

/// The most day directories a recording holds, entries a day directory holds, and entries
/// `open/` holds, that the process lists (docs/recording-format.md, Listing directories).
pub const DAY_DIRECTORIES_MAX: usize = 4_096;
pub const DAY_ENTRIES_MAX: usize = 65_536;
pub const OPEN_ENTRIES_MAX: usize = 4_096;
/// The most ended hours and days the process keeps waiting for their files.
pub const PENDING_HOURS_MAX: usize = 1_024;
pub const PENDING_DAYS_MAX: usize = 64;
/// The seconds from the start of one seal pass to the start of the next.
pub const PASS_PERIOD_SECONDS: u64 = 60;
/// The most open files a seal pass seals, oldest first. A part holds at least one second, since
/// a new file takes any second, and a tick comes once a second, so at most a pass period's
/// seconds of parts close between two passes, whatever the load; one more keeps up and drains a
/// backlog by one a pass (docs/recording-format.md, Which thread seals).
pub const SEALS_PER_PASS_MAX: u64 = PASS_PERIOD_SECONDS + 1;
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

impl std::error::Error for StartRefusal {}

/// Opens the recording directory at `path`, making it mode 700 with no ACL entry where it is new,
/// and checks that it is a private directory the user owns, so that whatever makes the directory
/// makes one the recording process records into.
pub fn root_open(path: &Path) -> Result<Directory, StartRefusal> {
    let made = match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => false,
        Err(error) => return Err(StartRefusal::Io(error)),
    };
    let root = Directory::open(path).map_err(|_| StartRefusal::DirectoryRefused)?;
    private_root(root, made)
}

fn private_root(root: Directory, made: bool) -> Result<Directory, StartRefusal> {
    if made {
        inherited_clear(&root)?;
    }
    if !owned_private(root.file())? {
        return Err(StartRefusal::DirectoryRefused);
    }

    Ok(root)
}

/// A recording directory the process holds the lock of.
pub struct Recording {
    root: Directory,
    open: Directory,
    path: PathBuf,
    /// `path`, NUL-ended, made at the start so that asking whether the recording was removed
    /// allocates nothing.
    path_name: CString,
    startup_sync: Synced,
    _lock: RecordingLock,
}

/// A lock its owner frees when it drops it, not when the last copy of the descriptor closes, since
/// a child forked just before holds one until it becomes its own program.
pub struct RecordingLock {
    owner: u32,
    file: File,
}

impl RecordingLock {
    /// Takes the exclusive lock of `directory`, and gives `WouldBlock` where another open of it
    /// holds it.
    pub fn directory(directory: &Directory) -> io::Result<Self> {
        let file = directory.file().try_clone()?;
        file.try_lock()?;
        Ok(Self::new(file))
    }

    fn new(file: File) -> Self {
        Self {
            owner: std::process::id(),
            file,
        }
    }
}

impl Drop for RecordingLock {
    fn drop(&mut self) {
        // A child dropping its inherited copy must leave the parent's lock held.
        if self.owner == std::process::id()
            && let Err(error) = self.file.unlock()
        {
            crate::cleanup_error("releasing the recording lock", &error);
        }
    }
}

impl Recording {
    /// Opens the recording at `path`, making it mode 700 with no ACL entry where it is new,
    /// checks that it is a private directory the user owns, takes its lock, makes `open/` where
    /// it is new, and checks `open/` and each day directory.
    pub fn open(path: &Path) -> Result<Self, StartRefusal> {
        Self::open_root(path, root_open(path)?)
    }

    /// Trials must use a fresh, private `files` directory. The desktop discovers
    /// `recording` automatically, even if it did not exist before the trial.
    pub fn create_trial(path: &Path) -> Result<Self, StartRefusal> {
        if path.file_name() != Some(std::ffi::OsStr::new("files")) {
            return Err(StartRefusal::DirectoryRefused);
        }

        Self::create_fresh(path)
    }

    /// The headless CPU trial needs the ordinary Settings layout. It must
    /// never append modeled activity to a directory it did not create.
    #[cfg(feature = "fixtures")]
    pub fn create_history_trial(path: &Path) -> Result<Self, StartRefusal> {
        if !crate::read::incident::history_trial(path) {
            return Err(StartRefusal::DirectoryRefused);
        }
        Self::create_fresh(path)
    }

    fn create_fresh(path: &Path) -> Result<Self, StartRefusal> {
        std::fs::DirBuilder::new().mode(0o700).create(path)?;
        let root = Directory::open(path).map_err(|_| StartRefusal::DirectoryRefused)?;
        Self::create_empty(path, root)
    }

    fn create_empty(path: &Path, root: Directory) -> Result<Self, StartRefusal> {
        // A directory substituted between mkdir and open must keep its permissions.
        // Refuse even inherited ACLs on the trial path.
        if Listing::new()
            .list(&root, 0, |_| unreachable!())?
            .past_bound
        {
            return Err(StartRefusal::DirectoryRefused);
        }

        Self::open_root(path, private_root(root, false)?)
    }

    fn open_root(path: &Path, root: Directory) -> Result<Self, StartRefusal> {
        let lock = match root.lock(&Name::text("lock")) {
            Ok(file) => RecordingLock::new(file),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                return Err(StartRefusal::LockHeld);
            }
            Err(error) => return Err(StartRefusal::Io(error)),
        };
        Self::open_locked(path, root, lock)
    }

    fn open_locked(
        path: &Path,
        root: Directory,
        lock: RecordingLock,
    ) -> Result<Self, StartRefusal> {
        let open_name = Name::text("open");
        let open_made = match root.make_directory(&open_name) {
            Ok(()) => true,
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
        // A retry can find both directories after a previous start failed to sync either.
        let parent = root.open_directory(&Name::text(".."))?;
        // Also finish a previous unlink whose final directory sync failed.
        let open_sync = open.sync()?;
        let root_sync = root.sync()?;
        let parent_sync = parent.sync()?;
        let startup_sync = if [open_sync, root_sync, parent_sync].contains(&Synced::Plain) {
            Synced::Plain
        } else {
            Synced::Full
        };
        let path_name = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
        if !root.is_at(&path_name)? {
            return Err(StartRefusal::DirectoryRefused);
        }
        Ok(Self {
            root,
            open,
            path: path.to_path_buf(),
            path_name,
            startup_sync,
            _lock: lock,
        })
    }

    /// The weakest sync that made the recording and open directories reachable.
    #[must_use]
    pub fn startup_sync(&self) -> Synced {
        self.startup_sync
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the recording's path no longer names the directory this process records into,
    /// as when it was deleted, moved to the Trash or made again, so that nothing this process
    /// writes reaches the app that reads that path. Allocates nothing.
    pub fn removed(&self) -> io::Result<bool> {
        Ok(!self.root.is_at(&self.path_name)?)
    }

    /// The private trial must use the directory whose lock it holds, even if it moves.
    #[cfg(feature = "fixtures")]
    #[must_use]
    pub fn trial_directory(&self) -> &Directory {
        self.root()
    }

    /// Keep the writer on the locked directory even if its path moves.
    #[must_use]
    pub fn event_directory(&self) -> &Directory {
        self.root()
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
pub fn owned_private(directory: &File) -> io::Result<bool> {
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
    events_queued: AtomicU32,
    events_finished: AtomicU32,
    current_minute: AtomicU64,
    /// Once the sealer spends the reserve, appends wait until it has been restored.
    reserve: reserve::Reserve,
    /// Whether the run has ended, so the appender opens no more files and `closed_below` is
    /// past its last.
    ended: AtomicBool,
}

impl Shared {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            closed_below: AtomicU32::new(0),
            events_queued: AtomicU32::new(0),
            events_finished: AtomicU32::new(0),
            current_minute: AtomicU64::new(u64::MAX),
            reserve: reserve::Reserve::default(),
            ended: AtomicBool::new(false),
        })
    }

    /// Whether something waits for the sealer to finish its pass, so that it rests no more. The
    /// appender holds no file once its run ended, whose stop waits for a pass, and while it waits
    /// for the room a pass's deletions make. It also holds none for an instant between two files,
    /// which can cut one rest short.
    #[must_use]
    pub fn sealer_awaited(&self) -> bool {
        self.current_minute.load(Ordering::Acquire) == u64::MAX
    }

    fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Pin only queued publications. An idle writer must never prevent a
    /// full disk from recovering through expiry of its last closed sample.
    fn queue_events(&self, part: u32) {
        self.events_queued
            .store(part.strict_add(1), Ordering::Release);
    }

    /// The single publisher finishes in part order. None ends the writer.
    pub fn events_finished(&self, part: Option<u32>) {
        self.events_finished.store(
            part.map_or(u32::MAX, |p| p.strict_add(1)),
            Ordering::Release,
        );
    }

    fn events_pending(&self, part: u32) -> bool {
        part < self.events_queued.load(Ordering::Acquire)
            && part >= self.events_finished.load(Ordering::Acquire)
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

/// Builds one hour or day file at a time: in production a builder process (`ChildBuild`), which
/// exits after the build, and in a test the same build in the test's process.
pub trait Build {
    /// Starts the build of `request`, and gives what it left out where it ends in the call, or
    /// `None` where it runs on and `ended` tells.
    fn build(
        &mut self,
        recording: &Path,
        request: &BuildRequest<'_>,
    ) -> io::Result<Option<LeftOut>>;

    /// How the build that ran on ended, or `None` while it runs.
    fn ended(&mut self) -> Option<io::Result<LeftOut>> {
        unreachable!("every build of this builder ends in its call")
    }

    /// Ends the build that runs on, and leaves its output to the caller to delete.
    fn cancel(&mut self) {
        unreachable!("every build of this builder ends in its call")
    }
}

/// The build in this process, so a test runs a pass without the builder program.
#[cfg(any(test, feature = "fixtures"))]
pub struct InProcessBuild;

#[cfg(any(test, feature = "fixtures"))]
impl Build for InProcessBuild {
    fn build(
        &mut self,
        recording: &Path,
        request: &BuildRequest<'_>,
    ) -> io::Result<Option<LeftOut>> {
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
            None,
        )
        .map(Some)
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
