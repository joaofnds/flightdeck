//! The recording an older version kept, `flightdeck.recording`, which the switch to the files
//! recording leaves behind.
use std::error::Error;
use std::io;
use std::path::Path;

use collector::recording::control::Control;
use recording_files::directory::Directory;
use recording_files::lifecycle;
use recording_files::retention::RetentionPeriod;

#[cfg(test)]
#[path = "older_recording_tests.rs"]
mod tests;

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
