//! What a program remembers of the minutes it checked or sealed, so that opening an archive
//! again reads only the files that changed since.
use std::collections::HashMap;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::MINUTES_MAX;

/// The minutes checked in one archive. Keep it for as long as the program reopens that archive.
#[derive(Clone, Default)]
pub struct Checked(Arc<Mutex<HashMap<u64, Version>>>);

/// One file as it was checked or sealed. macOS moves its change time at every write, rename and
/// change of permission, and offers no call that sets it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Version {
    grant: u128,
    device: u64,
    inode: u64,
    bytes: u64,
    changed_seconds: i64,
    changed_nanoseconds: i64,
}

impl Version {
    fn of(grant: u128, metadata: &Metadata) -> Self {
        Self {
            grant,
            device: metadata.dev(),
            inode: metadata.ino(),
            bytes: metadata.len(),
            changed_seconds: metadata.ctime(),
            changed_nanoseconds: metadata.ctime_nsec(),
        }
    }
}

impl Checked {
    /// Take the metadata before reading the file, so that a change during the read is not missed.
    /// A minute past the bound is not remembered, and so is read again.
    pub(in crate::lifecycle::sensitive) fn note(&self, time: u64, grant: u128, file: &Metadata) {
        let version = Version::of(grant, file);
        let mut versions = self.versions();
        if versions.len() < MINUTES_MAX || versions.contains_key(&time) {
            versions.insert(time, version);
        }
    }

    pub(in crate::lifecycle::sensitive) fn holds(
        &self,
        time: u64,
        grant: u128,
        file: &Metadata,
    ) -> bool {
        let version = Version::of(grant, file);
        self.versions().get(&time) == Some(&version)
    }

    pub(super) fn retain(&self, keep: impl Fn(u64) -> bool) {
        self.versions().retain(|&time, _| keep(time));
    }

    /// No use of the map can stop half way, so one that panicked left it whole.
    fn versions(&self) -> MutexGuard<'_, HashMap<u64, Version>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
