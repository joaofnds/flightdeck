//! The recording's directories, opened by descriptor, and the system calls the recording process
//! makes in them (docs/recording-format.md, Where the files live): files made mode 600 with
//! `O_CREAT | O_EXCL | O_NOFOLLOW`, directories mode 700, renames, deletes, syncs and bounded
//! listings. Each takes a name the process wrote in a buffer of its own, so none allocates.
use std::ffi::{CStr, c_char, c_int};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::names::Name;

#[cfg(test)]
pub(crate) mod tests;

// <sys/fcntl.h>, <sys/file.h>, <sys/unistd.h> and <errno.h> of the macOS 27.2 SDK.
const O_RDONLY: c_int = 0x0000;
const O_WRONLY: c_int = 0x0001;
const O_RDWR: c_int = 0x0002;
const O_NONBLOCK: c_int = 0x0004;
const O_CREAT: c_int = 0x0200;
const O_EXCL: c_int = 0x0800;
const O_NOFOLLOW: c_int = 0x0100;
const O_DIRECTORY: c_int = 0x0010_0000;
const O_CLOEXEC: c_int = 0x0100_0000;
const AT_REMOVEDIR: c_int = 0x0080;
/// `AT_FDCWD`: a path an `openat` reads from the working directory, or as it is where absolute.
const AT_FDCWD: c_int = -2;
const ENOENT: i32 = 2;
const ENOTDIR: i32 = 20;
const ENOTTY: i32 = 25;
const ELOOP: i32 = 62;
/// `ENOTEMPTY`: a directory to delete still holds a name.
pub const ENOTEMPTY: i32 = 66;
const LOCK_EX: c_int = 2;
const LOCK_NB: c_int = 4;
/// `F_FULLFSYNC`: the drive writes its cache out before the call returns.
const F_FULLFSYNC: c_int = 51;
const FILE_MODE: u16 = 0o600;
const DIRECTORY_MODE: u16 = 0o700;

unsafe extern "C" {
    fn openat(directory: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn mkdirat(directory: c_int, path: *const c_char, mode: u16) -> c_int;
    fn renameat(from: c_int, from_path: *const c_char, to: c_int, to_path: *const c_char) -> c_int;
    fn renameatx_np(
        from: c_int,
        from_path: *const c_char,
        to: c_int,
        to_path: *const c_char,
        flags: u32,
    ) -> c_int;
    fn linkat(
        from: c_int,
        from_path: *const c_char,
        to: c_int,
        to_path: *const c_char,
        flags: c_int,
    ) -> c_int;
    fn unlinkat(directory: c_int, path: *const c_char, flags: c_int) -> c_int;
    fn fcntl(descriptor: c_int, command: c_int, ...) -> c_int;
    fn fsync(descriptor: c_int) -> c_int;
    fn flock(descriptor: c_int, operation: c_int) -> c_int;
    fn __getdirentries64(
        descriptor: c_int,
        buffer: *mut c_char,
        size: usize,
        base: *mut i64,
    ) -> isize;
}

/// An open directory of the recording.
pub struct Directory {
    file: File,
}

/// How a sync reached the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Synced {
    /// `F_FULLFSYNC`, which writes the drive's cache out.
    Full,
    /// `fsync`, where the file system refused `F_FULLFSYNC`, which the caller reports.
    Plain,
}

impl Directory {
    /// Opens the directory at `path`, refusing a link.
    pub fn open(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
            .open(path)?;
        Ok(Self { file })
    }

    /// A second descriptor of the same directory, for another thread.
    pub fn duplicate(&self) -> io::Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
        })
    }

    #[must_use]
    pub fn file(&self) -> &File {
        &self.file
    }

    /// Whether `path` still names this directory, which a delete, a move, or another directory
    /// or a link put in its place ends. Allocates nothing.
    pub fn is_at(&self, path: &CStr) -> io::Result<bool> {
        // SAFETY: the path is NUL-ended and outlives the call, and no mode is read without
        // `O_CREAT`.
        let descriptor = unsafe {
            openat(
                AT_FDCWD,
                path.as_ptr(),
                O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
            )
        };
        if descriptor < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(ENOENT | ENOTDIR | ELOOP) => Ok(false),
                _ => Err(error),
            };
        }
        // SAFETY: the descriptor is new and ours alone.
        let there = unsafe { File::from_raw_fd(descriptor) }.metadata()?;
        let held = self.file.metadata()?;

        Ok(there.dev() == held.dev() && there.ino() == held.ino())
    }

    /// Opens the directory `name` within this one, refusing a link.
    pub fn open_directory(&self, name: &Name) -> io::Result<Self> {
        let file = self.open_at(name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC, 0)?;
        Ok(Self { file })
    }

    /// Opens the directory `name` as `open_directory` does, and refuses a link or a file under
    /// its name as data that is not valid, so a crafted recording's day reads as damage
    /// (docs/recording-format.md, Every read checks its bytes and bounds). macOS refuses a link
    /// with `ENOTDIR` under `O_DIRECTORY`, and `ELOOP` is taken too.
    pub fn open_real_directory(&self, name: &Name) -> io::Result<Self> {
        self.open_directory(name)
            .map_err(|error| match error.raw_os_error() {
                Some(ENOTDIR | ELOOP) => io::ErrorKind::InvalidData.into(),
                _ => error,
            })
    }

    /// Makes the directory `name`, mode 700.
    pub fn make_directory(&self, name: &Name) -> io::Result<()> {
        // SAFETY: the name is NUL-ended and outlives the call.
        let status = unsafe { mkdirat(self.raw(), name.c_str().as_ptr(), DIRECTORY_MODE) };
        checked(status)
    }

    /// Makes the file `name`, mode 600, for writing, refusing a name already there or a link.
    pub fn create_file(&self, name: &Name) -> io::Result<File> {
        self.open_at(
            name,
            O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC,
            FILE_MODE,
        )
    }

    // A reader must distinguish a live staging file from one left by a crash
    // without ever racing the writer to acquire the lock.
    #[cfg(feature = "process-history")]
    pub(crate) fn create_locked(&self, name: &Name) -> io::Result<File> {
        const O_EXLOCK: c_int = 0x0020;
        self.open_at(
            name,
            O_WRONLY | O_CREAT | O_EXCL | O_EXLOCK | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC,
            FILE_MODE,
        )
    }

    /// Only the creating process should have a handle to temporary event bytes.
    pub fn temporary(&self, name: &Name) -> io::Result<File> {
        let file = self.open_at(
            name,
            O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC,
            FILE_MODE,
        )?;
        self.remove(name)?;
        Ok(file)
    }

    /// Opens the file `name` for reading, refusing a link and never waiting on a FIFO.
    pub fn open_file(&self, name: &Name) -> io::Result<File> {
        self.open_at(name, O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC, 0)
    }

    /// Opens the file `name` for reading as `open_file` does, and refuses it as data that is not
    /// valid unless it is a regular file, so a link, a directory, a FIFO or a device a crafted
    /// recording puts under a file's name reads as damage (docs/recording-format.md, Every read
    /// checks its bytes and bounds).
    pub fn open_regular(&self, name: &Name) -> io::Result<File> {
        let file = match self.open_file(name) {
            Ok(file) => file,
            Err(error) if error.raw_os_error() == Some(ELOOP) => {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Err(error) => return Err(error),
        };
        if file.metadata()?.file_type().is_file() {
            Ok(file)
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }

    /// Opens the file `name` for reading and writing, making it mode 600 where it is new, and
    /// refusing a link.
    pub fn open_or_create(&self, name: &Name) -> io::Result<File> {
        self.open_at(name, O_RDWR | O_CREAT | O_NOFOLLOW | O_CLOEXEC, FILE_MODE)
    }

    /// Renames `from` in this directory to `to` in `target`.
    pub fn rename(&self, from: &Name, target: &Self, to: &Name) -> io::Result<()> {
        // SAFETY: both names are NUL-ended and outlive the call.
        let status = unsafe {
            renameat(
                self.raw(),
                from.c_str().as_ptr(),
                target.raw(),
                to.c_str().as_ptr(),
            )
        };
        checked(status)
    }

    /// Rename within this directory only if the destination does not already exist.
    pub fn rename_exclusive(&self, from: &Name, to: &Name) -> io::Result<()> {
        self.rename_exclusive_into(from, self, to)
    }

    /// Publish a complete directory without replacing a previous publication.
    pub fn rename_exclusive_into(&self, from: &Name, target: &Self, to: &Name) -> io::Result<()> {
        const RENAME_EXCL: u32 = 4;
        // SAFETY: both names are NUL-ended and the descriptor stays open through the call.
        let status = unsafe {
            renameatx_np(
                self.raw(),
                from.c_str().as_ptr(),
                target.raw(),
                to.c_str().as_ptr(),
                RENAME_EXCL,
            )
        };
        checked(status)
    }

    /// Keeps a damaged file under a second name without replacing earlier evidence. A retry
    /// after a crash can find both links to the same file.
    pub(crate) fn preserve(&self, name: &Name, root: &Self, saved: &Name) -> io::Result<()> {
        // SAFETY: the two names are NUL-ended and both directory descriptors stay open.
        let status = unsafe {
            linkat(
                self.raw(),
                name.c_str().as_ptr(),
                root.raw(),
                saved.c_str().as_ptr(),
                0,
            )
        };
        match checked(status) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let source = self.open_regular(name)?.metadata()?;
                let copy = root.open_regular(saved)?.metadata()?;
                if source.dev() == copy.dev() && source.ino() == copy.ino() {
                    Ok(())
                } else {
                    Err(error)
                }
            }
            result => result,
        }
    }

    /// Deletes the file `name`.
    pub fn remove(&self, name: &Name) -> io::Result<()> {
        self.remove_named(name.c_str(), 0)
    }

    /// Deletes the empty directory `name`.
    pub fn remove_directory(&self, name: &Name) -> io::Result<()> {
        self.remove_named(name.c_str(), AT_REMOVEDIR)
    }

    /// Syncs the directory's entries to the disk.
    pub fn sync(&self) -> io::Result<Synced> {
        file_sync(&self.file)
    }

    /// Takes the exclusive lock of the file `name`, which it makes where it is new, and gives
    /// `WouldBlock` where another process holds it.
    pub fn lock(&self, name: &Name) -> io::Result<File> {
        let file = self.open_or_create(name)?;
        // SAFETY: `flock` takes a descriptor we own and an operation.
        let status = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        checked(status)?;
        Ok(file)
    }

    fn remove_named(&self, name: &CStr, flags: c_int) -> io::Result<()> {
        // SAFETY: the name is NUL-ended and outlives the call.
        let status = unsafe { unlinkat(self.raw(), name.as_ptr(), flags) };
        checked(status)
    }

    fn open_at(&self, name: &Name, flags: c_int, mode: u16) -> io::Result<File> {
        // SAFETY: the name is NUL-ended and outlives the call, and the mode is passed as the
        // variadic `int` `openat` reads where it creates.
        let descriptor =
            unsafe { openat(self.raw(), name.c_str().as_ptr(), flags, c_int::from(mode)) };
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the descriptor is new and ours alone.
        Ok(unsafe { File::from_raw_fd(descriptor) })
    }

    fn raw(&self) -> c_int {
        self.file.as_raw_fd()
    }
}

#[cfg(test)]
thread_local! {
    /// Fail one sync on this test's thread before it reaches the filesystem.
    pub(crate) static PLAIN_SYNC: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// For listings with the selected bound, fail before visiting the next name after N.
    pub(crate) static FAIL_LIST_AFTER: std::cell::Cell<(usize, usize)> =
        const { std::cell::Cell::new((0, 0)) };
    pub(crate) static FAIL_SYNC: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Syncs `file` to the disk with `F_FULLFSYNC`, or `fsync` where the file system refuses it.
pub fn file_sync(file: &File) -> io::Result<Synced> {
    #[cfg(test)]
    if let Some(remaining) = PLAIN_SYNC.get().checked_sub(1) {
        PLAIN_SYNC.set(remaining);
        if remaining == 0 {
            file.sync_all()?;
            return Ok(Synced::Plain);
        }
    }
    #[cfg(test)]
    if let Some(remaining) = FAIL_SYNC.get().checked_sub(1) {
        FAIL_SYNC.set(remaining);
        if remaining == 0 {
            return Err(io::ErrorKind::StorageFull.into());
        }
    }
    // SAFETY: `fcntl` with `F_FULLFSYNC` takes no argument and touches no memory of ours.
    if unsafe { fcntl(file.as_raw_fd(), F_FULLFSYNC) } == 0 {
        return Ok(Synced::Full);
    }
    let error = io::Error::last_os_error();
    if error.kind() != io::ErrorKind::Unsupported && error.raw_os_error() != Some(ENOTTY) {
        return Err(error);
    }
    // SAFETY: `fsync` takes a descriptor we own.
    checked(unsafe { fsync(file.as_raw_fd()) })?;
    Ok(Synced::Plain)
}

fn checked(status: c_int) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The bytes of the buffer a listing reads entries into, taken once.
pub const LISTING_BUFFER_BYTES: usize = 64 * 1024;

/// What a listing met besides the names it handed on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Listed {
    /// The directory holds more names than the bound, so the listing stopped there.
    pub past_bound: bool,
    /// Names that are not UTF-8, which the process never writes, skipped.
    pub not_text: usize,
}

/// Lists directories with `getdirentries` into one buffer taken when it is made, keeping no
/// name past the batch it hands on (docs/recording-format.md, Listing directories).
pub struct Listing {
    buffer: Vec<u8>,
}

impl Listing {
    #[must_use]
    pub fn new() -> Self {
        Self {
            buffer: vec![0; LISTING_BUFFER_BYTES],
        }
    }

    /// Hands `visit` each name of `directory` but `.` and `..`, at most `bound` of them, and
    /// skips and counts each name that is not UTF-8.
    pub fn list(
        &mut self,
        directory: &Directory,
        bound: usize,
        mut visit: impl FnMut(&str),
    ) -> io::Result<Listed> {
        self.list_inodes(directory, bound, |name, _| visit(name))
    }

    /// The inode is part of the same Darwin directory entry as the name.
    /// A rename over an immutable file changes which inode that name designates.
    pub(crate) fn list_inodes(
        &mut self,
        directory: &Directory,
        bound: usize,
        mut visit: impl FnMut(&str, u64),
    ) -> io::Result<Listed> {
        // A listing reads from a descriptor of its own, so it starts at the directory's first
        // entry whatever another listing read.
        let own = directory.open_directory(&Name::text("."))?;
        let mut base = 0_i64;
        let mut count = 0_usize;
        let mut listed = Listed::default();
        // Each batch holds at least one entry, and a directory past the bound stops the loop, so
        // it reads at most one batch for each name it hands on and one to find the end.
        for _batch in 0..=bound.strict_add(3) {
            // SAFETY: the buffer is ours and its length is its own.
            let received = unsafe {
                __getdirentries64(
                    own.raw(),
                    self.buffer.as_mut_ptr().cast(),
                    self.buffer.len(),
                    &raw mut base,
                )
            };
            let Ok(length) = usize::try_from(received) else {
                return Err(io::Error::last_os_error());
            };
            if length == 0 {
                return Ok(listed);
            }
            if length > self.buffer.len() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut offset = 0_usize;
            for _entry in 0..length {
                if offset == length {
                    break;
                }
                let (record_length, name) = entry_decode(&self.buffer[offset..length])?;
                let mut inode = [0; 8];
                inode.copy_from_slice(&self.buffer[offset..offset.strict_add(8)]);
                offset = offset.strict_add(record_length);
                if name == Some(".") || name == Some("..") {
                    continue;
                }
                if count == bound {
                    listed.past_bound = true;
                    return Ok(listed);
                }
                #[cfg(test)]
                if let (selected, left) = FAIL_LIST_AFTER.get()
                    && selected != 0
                    && selected == bound
                {
                    if left == 0 {
                        FAIL_LIST_AFTER.set((0, 0));
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    FAIL_LIST_AFTER.set((selected, left.strict_sub(1)));
                }
                count = count.strict_add(1);
                match name {
                    Some(name) => visit(name, u64::from_ne_bytes(inode)),
                    None => listed.not_text = listed.not_text.strict_add(1),
                }
            }
        }
        Err(io::ErrorKind::InvalidData.into())
    }
}

impl Default for Listing {
    fn default() -> Self {
        Self::new()
    }
}

/// The length and name of the Darwin `dirent64` at the start of `bytes`: `d_ino` and
/// `d_seekoff` of 8 bytes each, `d_reclen` and `d_namlen` of 2, `d_type` of 1, then the name,
/// `None` where the name is not UTF-8.
pub(crate) fn entry_decode(bytes: &[u8]) -> io::Result<(usize, Option<&str>)> {
    const NAME_OFFSET: usize = 21;
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let header = bytes.get(..NAME_OFFSET).ok_or_else(invalid)?;
    let record_length = usize::from(u16::from_ne_bytes([header[16], header[17]]));
    let name_length = usize::from(u16::from_ne_bytes([header[18], header[19]]));
    if record_length <= NAME_OFFSET || record_length > bytes.len() {
        return Err(invalid());
    }
    let name_end = NAME_OFFSET.strict_add(name_length);
    if name_end >= record_length {
        return Err(invalid());
    }
    let name = std::str::from_utf8(&bytes[NAME_OFFSET..name_end]).ok();
    Ok((record_length, name))
}
