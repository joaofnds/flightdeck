//! A directory of a test's own, for the tests that run this crate's programs.

use std::path::{Path, PathBuf};

/// A new directory in the test process's directory, named for the test that made it and a count of
/// the directories made before it, and removed when dropped, whether the test passed or not.
pub struct Scratch(PathBuf);

/// The serial of the next directory a test of this process makes.
static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Scratch {
    pub fn new(label: &str) -> Self {
        // A count, not the time, since tests that run at once can read one microsecond, the
        // finest macOS gives, and the directory is the test process's own.
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = scratch::directory().join(format!("recording-files-{label}-{serial}"));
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
