//! The control file of an older version's recording, `recorder.control`, through which the app
//! asks that version's recorder to stop. The recorder outlives an app killed without a Quit, and
//! left running it reads the Mac beside the recording process and keeps its recording's newest
//! second fresh. Any build whose control file keeps this MAGIC keeps the stop and its boot in
//! the words this file names.
use std::ffi::{CString, c_char, c_int, c_void};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Identity, format, private, read_identity};

const WORDS: usize = 128;
const BYTES: usize = WORDS * size_of::<AtomicU64>();
const MAGIC: u64 = 0x6664_6374_726c_0002;
/// Where the time of the last stop request is, zero for none.
const STOP_WORD: usize = 5;
/// Where the boot the stop was asked in is.
const STOP_BOOT_WORDS: [usize; 2] = [7, 8];
/// Where the build of the recorder that wrote the file is.
const BUILD_WORD: usize = 6;
const _: () = assert!(STOP_BOOT_WORDS[1] < WORDS);
/// How many times a stop is written before it gives up on a file replaced under it.
const STOP_ATTEMPTS_MAX: usize = 4;

const O_RDONLY: c_int = 0;
const O_NOFOLLOW: c_int = 0x0100;
const O_CLOEXEC: c_int = 0x0100_0000;
const ENOENT: i32 = 2;
const ENOTDIR: i32 = 20;
const ELOOP: i32 = 62;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const MAP_SHARED: c_int = 1;

unsafe extern "C" {
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: c_int,
        flags: c_int,
        descriptor: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(address: *mut c_void, length: usize) -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn mach_absolute_time() -> u64;
}

/// A mapping of a recording's control file, which never owns the recorder's lifetime.
pub struct Control {
    words: NonNull<AtomicU64>,
    writable: bool,
    /// Where the recording keeps the file this maps, and which file that was.
    path: CString,
    file: FileIdentity,
}

/// A file as the file system names it, whatever path it is reached by.
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
}

impl FileIdentity {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }
}

impl Control {
    /// Makes the control file of the recording at `root`, a private directory, as the recorder
    /// of the version before the switch made it, with no stop, and the recording's identity
    /// where the root has none. Tests use it to stand in for that recorder.
    pub fn create(root: &Path) -> io::Result<Self> {
        let identity = match read_identity(root) {
            Ok(identity) => identity,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let identity = super::random_identity()?;
                format::create(root, identity)?;
                identity
            }
            Err(error) => return Err(error),
        };
        let authority = super::random_identity()?;
        let mut bytes = [0_u8; BYTES];
        let header: [u64; BUILD_WORD + 1] = [
            MAGIC,
            identity.0[0],
            identity.0[1],
            authority.0[0],
            authority.0[1],
            0,
            super::BUILD,
        ];
        for (index, word) in header.iter().enumerate() {
            bytes[index * 8..(index + 1) * 8].copy_from_slice(&word.to_ne_bytes());
        }
        private::atomic_write(root, "recorder.control", &bytes)?;

        Self::open_across_builds(root, true)
    }

    /// Opens the recording's control file to read, whichever build wrote it.
    pub fn open(root: &Path) -> io::Result<Self> {
        Self::open_across_builds(root, false)
    }

    /// Opens a control file any build with this MAGIC wrote, checking all but the build word, so
    /// only the words every such build keeps in place may be used through it.
    fn open_across_builds(root: &Path, writable: bool) -> io::Result<Self> {
        let path = root.join("recorder.control");
        let file = if writable {
            private::open_private_file_writable(&path)?
        } else {
            private::open_private_file(&path, false)?
        };
        let control = Self::map(&path, &file, writable)?;
        control.validate_recording(read_identity(root)?)?;
        Ok(control)
    }

    /// Maps `file`, which was opened at `path`.
    fn map(path: &Path, file: &File, writable: bool) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if metadata.len() != u64::try_from(BYTES).map_err(io::Error::other)? {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let path = CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)?;
        let protection = if writable {
            PROT_READ | PROT_WRITE
        } else {
            PROT_READ
        };
        let pointer = unsafe {
            mmap(
                std::ptr::null_mut(),
                BYTES,
                protection,
                MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if pointer == std::ptr::with_exposed_provenance_mut(usize::MAX) {
            return Err(io::Error::last_os_error());
        }
        let words =
            NonNull::new(pointer.cast()).ok_or_else(|| io::Error::from(io::ErrorKind::Other))?;
        Ok(Self {
            words,
            writable,
            path,
            file: FileIdentity::of(&metadata),
        })
    }

    /// Whether the recording no longer keeps the file this maps, as when it was deleted, moved to
    /// the Trash or made again, or a link was put in its place, so that no stop request can reach
    /// a recorder through this file again.
    fn removed(&self) -> io::Result<bool> {
        let descriptor = unsafe { open(self.path.as_ptr(), O_RDONLY | O_NOFOLLOW | O_CLOEXEC) };
        if descriptor < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(ENOENT | ENOTDIR | ELOOP) => Ok(true),
                _ => Err(error),
            };
        }
        let file = unsafe { File::from_raw_fd(descriptor) };

        Ok(FileIdentity::of(&file.metadata()?) != self.file)
    }

    /// Checks that the file keeps this layout and belongs to the recording `identity` names.
    fn validate_recording(&self, identity: Identity) -> io::Result<()> {
        if self.word(0).load(Ordering::SeqCst) != MAGIC
            || self.word(1).load(Ordering::SeqCst) != identity.0[0]
            || self.word(2).load(Ordering::SeqCst) != identity.0[1]
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(())
    }

    fn word(&self, index: usize) -> &AtomicU64 {
        assert!(index < WORDS);
        unsafe { &*self.words.as_ptr().add(index) }
    }

    #[must_use]
    pub fn stopping(&self) -> bool {
        self.word(STOP_WORD).load(Ordering::SeqCst) != 0
    }

    /// Asks the recorder of the recording at `root`, whichever build wrote its control file, to
    /// stop, skipping the build word, since the stop and its boot keep their words while MAGIC
    /// stands. A recording that needs a newer writer is refused, since a newer version than this
    /// one runs it.
    pub fn request_recording_stop_across_builds(root: &Path) -> io::Result<()> {
        Self::request_recording_stop_through(root, Self::request_recording_stop_across_builds_open)
    }

    /// Opens the control file a stop across builds writes to. The recording's writer is read
    /// after the file is opened, and the path is checked after the stop, so a newer build that
    /// replaces the recording at `root` in between is met on the next attempt.
    fn request_recording_stop_across_builds_open(root: &Path) -> io::Result<Self> {
        let control = Self::open_across_builds(root, true)?;
        if format::requires_newer_writer(root)? {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        Ok(control)
    }

    /// Writes the stop to the file `open` finds at `root`, then checks that the path still keeps
    /// that file. A recorder that renewed the file before the check is asked again through the
    /// new file, and one that renews it after the check carries the stop over, so the stop
    /// reaches whichever file survives.
    fn request_recording_stop_through(
        root: &Path,
        open: impl Fn(&Path) -> io::Result<Self>,
    ) -> io::Result<()> {
        for _attempt in 0..STOP_ATTEMPTS_MAX {
            let control = open(root)?;
            control.request_stop()?;
            if !control.removed()? {
                return Ok(());
            }
        }
        Err(io::Error::from(io::ErrorKind::WouldBlock))
    }

    fn request_stop(&self) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let boot = super::boot_identity()?;
        let requested_ns =
            crate::clock::Timebase::read()?.nanoseconds(unsafe { mach_absolute_time() })?;
        if !self.stop_names_boot(boot) {
            // Clearing first keeps a death between these stores from pairing the other boot's time
            // with this boot's words.
            self.word(STOP_WORD).store(0, Ordering::SeqCst);
            for (word, value) in STOP_BOOT_WORDS.into_iter().zip(boot.0) {
                self.word(word).store(value, Ordering::SeqCst);
            }
        }
        // Zero means no stop, so a clock reading zero still has to read as a request.
        self.word(STOP_WORD)
            .store(requested_ns.max(1), Ordering::SeqCst);
        Ok(())
    }

    fn stop_names_boot(&self, boot: Identity) -> bool {
        STOP_BOOT_WORDS
            .into_iter()
            .zip(boot.0)
            .all(|(word, value)| self.word(word).load(Ordering::SeqCst) == value)
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        if unsafe { munmap(self.words.as_ptr().cast(), BYTES) } != 0 {
            crate::diagnostics::error(format_args!(
                "recorder control unmap: {}",
                io::Error::last_os_error()
            ));
        }
    }
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
