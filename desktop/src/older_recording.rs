//! The recording an older version kept, `flightdeck.recording`, which the switch to the files
//! recording leaves behind.
use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use collector::recording::control::Control;
use recording_files::directory::Directory;
use recording_files::lifecycle;
use recording_files::retention::RetentionPeriod;

#[cfg(test)]
#[path = "older_recording_tests.rs"]
mod tests;

/// The file the older recording's recorder reads a stop from.
const CONTROL_NAME: &str = "recorder.control";

/// Saves the period the user saved to the older recording at `older` to the files recording at
/// `files`, making it where it is new, so the switch keeps the period the user chose. A files
/// recording that holds a period keeps it, since the user chose it there, and an older recording
/// without a saved period carries nothing. The older recording keeps its period in
/// `retention/period`, in the decimal seconds the files recording reads.
pub(super) fn period_carry(older: &Path, files: &Path) -> Result<(), Box<dyn Error>> {
    let retention = match Directory::open(&older.join("retention")) {
        Ok(retention) => retention,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let Some(period) = RetentionPeriod::saved(&retention)? else {
        return Ok(());
    };

    let root = lifecycle::root_open(files)?;
    if RetentionPeriod::saved(&root)?.is_none() {
        period.write(&root)?;
    }
    Ok(())
}

/// Asks the recorder of the older recording at `older` to stop, through its control file, which
/// a recorder of the version before the switch reads, since it outlives an app killed without a
/// Quit. A Mac with no older recording has nothing to ask.
pub(super) fn recorder_stop(older: &Path) -> io::Result<()> {
    match Control::request_recording_stop_across_builds(older) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        asked => asked,
    }
}

/// Deletes the older recording once its newest second is older than the files recording's
/// period, checked as the app runs, since the period the user chose may pass weeks after the
/// switch and may shorten in Settings.
pub(super) struct Expiry {
    older: PathBuf,
    files: PathBuf,
    walk: Option<Walk>,
}

/// The time between two checks of the older recording, the time between two seals of the files
/// recording, so a shortened period deletes the older recording about when it deletes the files
/// recording's minutes. A check without a walk reads one small file.
const CHECK_INTERVAL: Duration = Duration::from_mins(1);

/// Checks the older recording `expiry` deletes now and every check interval while the app runs,
/// until it is gone. A check that fails is reported and ends the checks until the next launch,
/// so a failure that lasts writes one line rather than one a minute.
pub(super) fn expiry_keep(
    mut expiry: Expiry,
    now: Box<dyn Fn() -> SystemTime + Send>,
    cx: &gpui::App,
) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            loop {
                match expiry.check(now()) {
                    Ok(Older::Kept) => {}
                    Ok(Older::Gone) => return,
                    Err(error) => {
                        eprintln!(
                            "Could not delete {} by the retention period: {error}",
                            expiry.older.display()
                        );
                        return;
                    }
                }
                executor.timer(CHECK_INTERVAL).await;
            }
        })
        .detach();
}

/// What the last walk of the older recording found, and when it was made.
#[derive(Clone, Copy)]
struct Walk {
    newest: Option<SystemTime>,
    at: SystemTime,
}

/// What a check left of the older recording.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Older {
    Kept,
    Gone,
}

/// The least time between two walks of the older recording, whose 116,000 files a walk takes
/// two seconds of CPU time to read, so a recorder that goes on writing to it costs at most that
/// an hour.
const WALK_INTERVAL: Duration = Duration::from_hours(1);

impl Expiry {
    pub(super) fn new(older: &Path, files: &Path) -> Self {
        Self {
            older: older.to_owned(),
            files: files.to_owned(),
            walk: None,
        }
    }

    /// Deletes the older recording where its newest second at `now` is older than the files
    /// recording's period. It walks the older recording at the first check, and again only once
    /// the last walk's newest second has left the period and the walk interval has passed, so
    /// that a recorder that wrote since then keeps what it wrote. A files recording without a
    /// period to read keeps the older recording, since nothing then says how long the user meant.
    pub(super) fn check(&mut self, now: SystemTime) -> io::Result<Older> {
        let Some(period) = files_period(&self.files)? else {
            return Ok(Older::Kept);
        };
        if let Some(walk) = self.walk
            && (!expired(walk.newest, period, now) || now < walk.at + WALK_INTERVAL)
        {
            return Ok(Older::Kept);
        }

        let newest = newest_modification(&self.older)?;
        self.walk = Some(Walk { newest, at: now });
        if !expired(newest, period, now) {
            return Ok(Older::Kept);
        }

        if collector::recording::delete(&self.older)? {
            eprintln!(
                "Deleted the older recording at {}, whose newest second left the retention period",
                self.older.display()
            );
            Ok(Older::Gone)
        } else if exists(&self.older)? {
            Ok(Older::Kept)
        } else {
            Ok(Older::Gone)
        }
    }
}

/// Whether a recording whose newest second is `newest` keeps none the period covers at `now`. A
/// recording with no second keeps none, and a clock set back before its newest second keeps them
/// all.
fn expired(newest: Option<SystemTime>, period: RetentionPeriod, now: SystemTime) -> bool {
    let Some(newest) = newest else {
        return true;
    };

    match now.duration_since(newest) {
        Ok(age) => age > Duration::from_secs(period.seconds()),
        Err(_) => false,
    }
}

/// The period the files recording at `files` deletes by, none where it is not made yet.
fn files_period(files: &Path) -> io::Result<Option<RetentionPeriod>> {
    match Directory::open(files) {
        Ok(root) => RetentionPeriod::read(&root).map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether anything is at `path`, a link included.
fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The most entries `newest_modification` reads, far past the 116,000 a month of the older
/// recording held, so a recording damaged into a loop fails rather than runs on.
const ENTRIES_MAX: usize = 8_000_000;

/// The newest time a file of the older recording at `older` was written, which no second it
/// recorded passes, since a second is written into a file. None where it holds no file or is
/// gone, since it then keeps no second. The control file is left out, since the stop the switch
/// asks through it at every launch records no second, and so is each directory, whose time moves
/// when its recorder deletes a file. Only names and times are read, never a reading.
pub(super) fn newest_modification(older: &Path) -> io::Result<Option<SystemTime>> {
    match fs::symlink_metadata(older) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} is not a directory",
                older.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }

    let mut directories = vec![older.to_owned()];
    let mut newest = None;
    let mut entries_count = 0_usize;
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(&directory)? {
            entries_count += 1;
            if entries_count > ENTRIES_MAX {
                return Err(io::Error::other(format!(
                    "{} holds more than {ENTRIES_MAX} entries",
                    older.display()
                )));
            }
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                directories.push(entry.path());
            } else if directory != older || entry.file_name() != CONTROL_NAME {
                newest = newest.max(Some(entry.metadata()?.modified()?));
            }
        }
    }
    Ok(newest)
}
