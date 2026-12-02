//! Where each of Flightdeck's programs finds the programs it starts: the app its recorder or its
//! recording process, the recorder its collector and persister, and the recording process its
//! builder. One rule serves them all, so a bundle and a build lay their programs out alike.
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
    let directory = executable.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if directory.file_name() == Some(std::ffi::OsStr::new("MacOS")) {
        let contents = directory.parent().ok_or(io::ErrorKind::InvalidInput)?;
        return Ok(contents.join(BUNDLE_HELPERS).join(name));
    }
    Ok(directory.join(name))
}
