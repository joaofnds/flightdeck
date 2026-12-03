//! A directory of a test's own, for the tests that run this crate's programs.

use std::path::{Path, PathBuf};

/// A new directory in the test process's directory, named for the test that made it, its process
/// and the moment it was made, and removed when dropped, whether the test passed or not.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(label: &str) -> Self {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let path = scratch::directory().join(format!(
            "recording-files-{label}-{}-{}",
            std::process::id(),
            since.as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A directory a failed test left half written is still removed; a failure to remove it
        // while that test unwinds is not asserted, so its own failure shows.
        let removed = std::fs::remove_dir_all(&self.0);
        if !std::thread::panicking() {
            removed.unwrap();
        }
    }
}
