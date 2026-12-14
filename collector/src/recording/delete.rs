//! Commit retirement by an exclusive rename after syncing a receipt outside
//! the recording. Only that directory may be finished after an interruption.
use recording_files::names::Name;
use std::ffi::{CString, c_char, c_int};
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use recording_files::directory::Directory;
use recording_files::retention::{ClockReading, RetentionPeriod};

use super::upgrade::{
    LOCKS, Source, exclusive, exists, invalid, previous_period, saved_period, single_file,
};
use super::{Upgrade, age, format, identity_text, older_rings, private, tree};

#[cfg(test)]
#[path = "delete_tests.rs"]
mod tests;

use super::receipt::{NAME as RECEIPT, Receipt};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Verified,
    Recorded,
    Renamed,
    Detached,
    Sealed,
    Directory(&'static str),
    Control(&'static str),
    Contents,
    Identity,
    Removed,
    Finished,
}

impl Upgrade {
    /// True when no further checks are needed this launch. Recheck Settings
    /// every minute but walk a retained recording at most once an hour unless
    /// the user shortens the period.
    pub fn check(&mut self, now: &ClockReading) -> io::Result<bool> {
        self.check_with(now, |_| Ok(()))
    }

    fn check_with(
        &mut self,
        now: &ClockReading,
        mut after: impl FnMut(Step) -> io::Result<()>,
    ) -> io::Result<bool> {
        if exists(&self.older.with_extension("deleting"))? {
            return Err(io::Error::other(
                "Unidentified flightdeck.deleting directory",
            ));
        }
        if exists(&self.files.join(RECEIPT))? {
            self.resume(now, &mut after)?;
        }
        let Some(source) = self.source else {
            return Ok(true);
        };
        let period = self.period()?;
        if let Some((prior, at)) = self.checked
            && period.seconds() >= prior.seconds()
            && at.elapsed() < Duration::from_hours(1)
        {
            return Ok(false);
        }

        self.verify_source(source)?;
        let _locks = exclusive(&self.older)?;
        self.verify_source(source)?;
        tree::controls(&self.older, source.identity)?;
        older_rings::verify(&self.older, source.identity)?;
        if !age::expired(&self.older, period, now)? {
            self.checked = Some((period, Instant::now()));
            return Ok(false);
        }
        let receipt = Receipt::capture(&self.older, source, self.destination()?)?;
        after(Step::Verified)?;
        let target = self.detach(&receipt, period, &mut after)?;
        finish(&target, &receipt, &mut after)?;
        self.clear(&receipt)?;
        self.source = None;
        after(Step::Finished)?;
        Ok(true)
    }

    fn verify_source(&self, source: Source) -> io::Result<()> {
        if Source::read(&self.older)? != source {
            return Err(invalid());
        }
        previous_period(&self.older)?;
        Ok(())
    }

    fn destination(&self) -> io::Result<&[u8; 24]> {
        self.destination.as_ref().ok_or_else(invalid)
    }

    fn files_directory(&self) -> io::Result<Directory> {
        let root = Directory::open(&self.files)?;
        if &super::upgrade::destination_id(&root)? != self.destination()? {
            return Err(invalid());
        }
        Ok(root)
    }

    fn period(&self) -> io::Result<RetentionPeriod> {
        let files = self.files_directory()?;
        super::upgrade::files_clock(&self.files, &files)?;
        saved_period(&self.files, &files)?.ok_or_else(invalid)
    }

    fn target(&self, source: Source) -> PathBuf {
        self.older.with_file_name(format!(
            "flightdeck.retiring.{}",
            identity_text(source.identity)
        ))
    }

    fn detach(
        &self,
        receipt: &Receipt,
        period: RetentionPeriod,
        after: &mut impl FnMut(Step) -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        let source = receipt.source;
        let target = self.target(source);
        let files = self.files_directory()?;
        let _files_lock = private::FileLock::try_lock_open(files.file())?;
        if exists(&target)? || exists(&self.files.join(RECEIPT))? || self.period()? != period {
            return Err(invalid());
        }
        self.verify_source(source)?;
        private::atomic_write(&self.files, RECEIPT, &receipt.bytes)?;
        after(Step::Recorded)?;
        if self.period()? != period {
            return Err(invalid());
        }
        self.verify_source(source)?;
        rename_exclusive(&self.older, &target)?;
        after(Step::Renamed)?;
        if self.period()? != period {
            return Err(invalid());
        }
        seal(&target, source, after)?;
        Ok(target)
    }

    fn resume(
        &self,
        now: &ClockReading,
        after: &mut impl FnMut(Step) -> io::Result<()>,
    ) -> io::Result<()> {
        let receipt = Receipt::read(&self.files, self.destination()?)?;
        let source = receipt.source;
        let target = self.target(source);
        if exists(&target)? {
            let period = self.period()?;
            verify_target(&target, source)?;
            let _locks = exclusive(&target)?;
            receipt.verify(&target)?;
            if exists(&target.join("identity"))? {
                previous_period(&target)?;
                tree::controls(&target, source.identity)?;
                older_rings::verify(&target, source.identity)?;
                if !age::expired(&target, period, now)? {
                    return Err(io::Error::other(
                        "Detached recording is still within retention",
                    ));
                }
                let files = self.files_directory()?;
                let _files_lock = private::FileLock::try_lock_open(files.file())?;
                if self.period()? != period {
                    return Err(invalid());
                }
                seal(&target, source, after)?;
            }
            finish(&target, &receipt, after)?;
        }
        // A receipt alone never authorizes renaming a new occupant at the
        // original path. Re-evaluate that recording from the beginning.
        self.clear(&receipt)
    }

    fn clear(&self, receipt: &Receipt) -> io::Result<()> {
        let files = self.files_directory()?;
        let _files_lock = private::FileLock::try_lock_open(files.file())?;
        let path = self.files.join(RECEIPT);
        if Receipt::read(&self.files, self.destination()?)?.bytes != receipt.bytes
            || exists(&self.target(receipt.source))?
        {
            return Err(invalid());
        }
        private::sync_parent(&self.older)?;
        fs::remove_file(path)?;
        private::full_sync(files.file())
    }
}

fn verify_target(target: &Path, source: Source) -> io::Result<()> {
    private::PrivateDirectory::open(target)?;
    let metadata = target.symlink_metadata()?;
    let created = metadata
        .created()?
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?;
    if metadata.dev() != source.device
        || metadata.ino() != source.inode
        || created.as_nanos() != source.created_ns
    {
        return Err(invalid());
    }
    if exists(&target.join("identity"))? {
        if exists(&target.join("retiring.identity"))? || Source::read(target)? != source {
            return Err(invalid());
        }
    } else if exists(&target.join("retiring.identity"))? {
        single_file(&target.join("retiring.identity"))?;
        if format::retired_identity(target)? != source.identity {
            return Err(invalid());
        }
    } else {
        for entry in fs::read_dir(target)?.take(LOCKS.len() + 1) {
            if !LOCKS.contains(&entry?.file_name().to_str().ok_or_else(invalid)?) {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

// A crash before this durable transition leaves an ordinary recording
// whose age must be proved again. After it no legacy writer can open
// this identity. A replacement identity prevents further removal.
fn seal(
    target: &Path,
    source: Source,
    after: &mut impl FnMut(Step) -> io::Result<()>,
) -> io::Result<()> {
    private::sync_parent(target)?;
    after(Step::Detached)?;
    let dir = pinned(target, source)?;
    dir.rename(
        &Name::text("identity"),
        &dir,
        &Name::text("retiring.identity"),
    )?;
    private::full_sync(dir.file())?;
    after(Step::Sealed)
}

fn pinned(target: &Path, source: Source) -> io::Result<Directory> {
    let dir = Directory::open(target)?;
    verify_target(target, source)?;
    let metadata = dir.file().metadata()?;
    if (metadata.dev(), metadata.ino()) != (source.device, source.inode) {
        return Err(invalid());
    }
    Ok(dir)
}

fn finish(
    target: &Path,
    receipt: &Receipt,
    after: &mut impl FnMut(Step) -> io::Result<()>,
) -> io::Result<()> {
    let source = receipt.source;
    let dir = pinned(target, source)?;
    receipt.verify(target)?;
    if exists(&target.join("identity"))? {
        return Err(invalid());
    }
    private::full_sync(dir.file())?;
    for directory in tree::DIRECTORIES {
        let child = match dir.open_real_directory(&Name::text(directory)) {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        receipt.allows(directory, &child.file().metadata()?)?;
        remove_tree(&dir, directory)?;
        after(Step::Directory(directory))?;
    }
    for name in tree::CONTROLS {
        if exists(&target.join(name))? {
            receipt.allows(name, &dir.open_regular(&Name::text(name))?.metadata()?)?;
            remove_file(&dir, name)?;
            after(Step::Control(name))?;
        }
    }
    private::full_sync(dir.file())?;
    after(Step::Contents)?;
    remove_file(&dir, "retiring.identity")?;
    after(Step::Identity)?;
    for name in LOCKS {
        remove_file(&dir, name)?;
    }
    verify_target(target, source)?;
    fs::remove_dir(target)?;
    private::sync_parent(target)?;
    after(Step::Removed)
}

fn remove_file(directory: &Directory, name: &str) -> io::Result<()> {
    match directory.remove(&Name::text(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Keep every destructive traversal relative to the verified descriptor.
fn remove_tree(directory: &Directory, name: &str) -> io::Result<()> {
    unsafe extern "C" {
        fn removefileat(
            fd: c_int,
            name: *const c_char,
            state: *mut std::ffi::c_void,
            flags: u32,
        ) -> c_int;
    }
    const REMOVEFILE_RECURSIVE: u32 = 1;
    let child = CString::new(name)?;
    // SAFETY: the directory and terminated single component outlive the call.
    // No callback state, mount traversal or process working directory change.
    let result = unsafe {
        removefileat(
            directory.file().as_raw_fd(),
            child.as_ptr(),
            std::ptr::null_mut(),
            REMOVEFILE_RECURSIVE,
        )
    };
    if result != 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    Ok(())
}

fn rename_exclusive(root: &Path, target: &Path) -> io::Result<()> {
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> c_int;
    }
    const RENAME_EXCL: u32 = 4;
    let from = CString::new(root.as_os_str().as_bytes())?;
    let to = CString::new(target.as_os_str().as_bytes())?;
    // SAFETY: both paths are NUL-terminated and live through the call.
    if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
