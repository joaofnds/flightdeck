//! Only the default launch can hand a legacy recording's policy to the files writer.
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use recording_files::directory::{Directory, Listing};
use recording_files::lifecycle;
use recording_files::names::{Name, day_of_date};
use recording_files::retention::{Clock, RetentionPeriod};

use super::{Identity, control::Control, format, private};

pub struct Upgrade {
    pub(super) older: PathBuf,
    pub(super) files: PathBuf,
    pub(super) source: Option<Source>,
    pub(super) destination: Option<[u8; 24]>,
    pub(super) checked: Option<(RetentionPeriod, std::time::Instant)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Source {
    pub identity: Identity,
    pub device: u64,
    pub inode: u64,
    pub created_ns: u128,
}

impl Upgrade {
    /// Finish policy handoff before a new writer can apply its default.
    pub fn begin(older: &Path, files: &Path) -> io::Result<Self> {
        if !older.ends_with("flightdeck.recording")
            || !files.ends_with("recording")
            || older.parent() != files.parent()
        {
            return Err(invalid());
        }

        let older = std::path::absolute(older)?;
        let files = std::path::absolute(files)?;
        let (source, destination) = if exists(&older)? {
            let (source, destination) = migrate(&older, &files)?;
            (Some(source), Some(destination))
        } else if exists(&files.join(super::receipt::NAME))? {
            let root = Directory::open(&files)?;
            files_clock(&files, &root)?;
            saved_period(&files, &root)?.ok_or_else(invalid)?;
            (None, Some(destination_id(&root)?))
        } else {
            (None, None)
        };

        Ok(Self {
            older,
            files,
            source,
            destination,
            checked: None,
        })
    }
}

pub(super) fn destination_id(directory: &Directory) -> io::Result<[u8; 24]> {
    let metadata = directory.file().metadata()?;
    let created = metadata
        .created()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| invalid())?;
    let mut id = [0; 24];
    id[..8].copy_from_slice(&metadata.dev().to_be_bytes());
    id[8..16].copy_from_slice(&metadata.ino().to_be_bytes());
    id[16..].copy_from_slice(
        &u64::try_from(created.as_nanos())
            .map_err(|_| invalid())?
            .to_be_bytes(),
    );
    Ok(id)
}

fn migrate(older: &Path, files: &Path) -> io::Result<(Source, [u8; 24])> {
    let source = Source::read(older)?;
    let period = previous_period(older)?;
    if exists(&older.join("recorder.control"))? {
        single_file(&older.join("recorder.control"))?;
        Control::request_recording_stop_across_builds(older)?;
    }

    let _locks = exclusive(older)?;
    if source != Source::read(older)? || period != previous_period(older)? {
        return Err(invalid());
    }

    super::tree::controls(older, source.identity)?;
    let root = lifecycle::root_open(files).map_err(io::Error::other)?;
    root.file().try_lock()?;
    let destination = destination_id(&root)?;
    let saved = saved_period(files, &root)?;
    // A receipt can predate the rename. Its existence proves a clock
    // and period were already saved, even with both roots present.
    if exists(&files.join(super::receipt::NAME))? {
        saved.ok_or_else(invalid)?;
        files_clock(files, &root)?;
    }
    let chosen = saved.unwrap_or(period);
    let _writer = if saved.is_none() || !exists(&files.join("clock"))? {
        Some(root.lock(&Name::text("lock"))?)
    } else {
        None
    };
    initialize_clock(files, &root)?;
    if saved.is_none() {
        private::atomic_write(files, "period", chosen.seconds().to_string().as_bytes())?;
    }
    private::full_sync(&private::open_private_file(&files.join("period"), false)?)?;
    private::full_sync(root.file())?;
    private::sync_parent(files)?;

    let reopened = Directory::open(files)?;
    if destination_id(&reopened)? != destination || saved_period(files, &reopened)? != Some(chosen)
    {
        return Err(invalid());
    }
    Ok((source, destination))
}

// The first append precedes the first seal. Leave a durable time origin
// before it can create an open part, even if the app immediately exits.
fn initialize_clock(files: &Path, root: &Directory) -> io::Result<()> {
    let path = files.join("clock");
    if exists(&path)? {
        return files_clock(files, root);
    }
    require_empty_history(files, root)?;
    let now = super::retention_reading(crate::clock::Timebase::read()?)?;
    let clock = Clock::started_at(&now);
    clock.write(root)?;
    private::full_sync(&private::open_private_file(&path, false)?)?;
    if Clock::saved(root)? != Some(clock) {
        return Err(invalid());
    }
    Ok(())
}

// The ordinary sealer can reconstruct a missing clock from wall time.
// A transition must not let a wall correction expire existing history.
pub(super) fn files_clock(files: &Path, root: &Directory) -> io::Result<()> {
    single_file(&files.join("clock"))?;
    Clock::saved(root)?.ok_or_else(invalid)?;
    Ok(())
}

fn require_empty_history(files: &Path, root: &Directory) -> io::Result<()> {
    let mut listing = Listing::new();
    let mut history = false;
    let listed = listing.list(root, 4096, |name| history |= day_of_date(name).is_ok())?;
    if listed.past_bound || listed.not_text != 0 || history {
        return Err(invalid());
    }
    if exists(&files.join("open"))? {
        let open = root.open_real_directory(&Name::text("open"))?;
        let listed = listing.list(&open, 0, |_| {})?;
        if listed.past_bound || listed.not_text != 0 {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn previous_period(older: &Path) -> io::Result<RetentionPeriod> {
    let path = older.join("retention");
    private::PrivateDirectory::open(&path)?;
    Ok(saved_period(&path, &Directory::open(&path)?)?.unwrap_or(RetentionPeriod::DEFAULT))
}

pub(super) fn saved_period(
    path: &Path,
    directory: &Directory,
) -> io::Result<Option<RetentionPeriod>> {
    let period = path.join("period");
    if exists(&period)? {
        single_file(&period)?;
        private::open_private_file(&period, false)?;
    }
    RetentionPeriod::saved(directory)
}

impl Source {
    pub(super) fn read(root: &Path) -> io::Result<Self> {
        private::PrivateDirectory::open(root)?;
        let directory = Directory::open(root)?;
        // Identity can appear before initialization finishes. Creating even
        // an empty files lock then breaks the previous writer's inventory.
        if exists(&root.join("bootstrap"))? || exists(&root.join("bootstrap.pending"))? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        single_file(&root.join("identity"))?;
        format::migration_protocol(root)?;
        for name in super::tree::DIRECTORIES {
            if name != "retired" {
                private::PrivateDirectory::open(&root.join(name))?;
            }
        }

        let metadata = directory.file().metadata()?;
        Ok(Self {
            identity: format::read_identity(root)?,
            device: metadata.dev(),
            inode: metadata.ino(),
            created_ns: metadata
                .created()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| invalid())?
                .as_nanos(),
        })
    }
}

// Both the legacy registration and role locks and the files writer's lock
// must remain held through the name change. Never wait in a reversed lock order.
pub(super) const LOCKS: [&str; 5] = [
    "registration.lock",
    "lock",
    "recorder.lock",
    "collector.lock",
    "persister.lock",
];

pub(super) fn exclusive(root: &Path) -> io::Result<Vec<private::FileLock>> {
    let mut locks = Vec::with_capacity(LOCKS.len());
    for name in LOCKS {
        let path = root.join(name);
        if exists(&path)? {
            single_file(&path)?;
        }
        locks.push(private::FileLock::try_lock(&path)?);
    }
    Ok(locks)
}

pub(super) fn single_file(path: &Path) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
