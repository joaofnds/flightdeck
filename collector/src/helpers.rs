//! Where each of Flightdeck's programs finds the programs it starts: the app its recorder or its
//! recording process, the recorder its collector and persister, and the recording process its
//! builder. One rule serves them all, so a bundle and a build lay their programs out alike.
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// The directory of a bundle's `Contents` that holds the programs the app starts.
pub const BUNDLE_HELPERS: &str = "Helpers";

/// The helper `name` of the running program.
pub fn helper(name: &str) -> io::Result<PathBuf> {
    helper_of(&std::env::current_exe()?.canonicalize()?, name)
}

/// The helper `name` of the program at `executable`: in the bundle's `Contents/Helpers` where the
/// program is an app's own, in `Contents/MacOS`, and beside the program otherwise, which is where
/// a helper finds the others in a bundle and where a build puts every program of one profile.
pub fn helper_of(executable: &Path, name: &str) -> io::Result<PathBuf> {
    if let Some(contents) = bundle_contents(executable) {
        return Ok(contents.join(BUNDLE_HELPERS).join(name));
    }
    let directory = executable.parent().ok_or(io::ErrorKind::InvalidInput)?;
    Ok(directory.join(name))
}

/// The `Contents` of the bundle whose app `executable` is, at `Contents/MacOS/program`, or `None`
/// where the program is no bundle's app.
#[must_use]
pub fn bundle_contents(executable: &Path) -> Option<&Path> {
    let directory = executable.parent()?;
    if directory.file_name() != Some(OsStr::new("MacOS")) {
        return None;
    }
    let contents = directory.parent()?;
    if contents.file_name() != Some(OsStr::new("Contents")) {
        return None;
    }
    Some(contents)
}
