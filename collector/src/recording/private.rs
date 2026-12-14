//! Private recording artifacts and their durability boundary.
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

mod directory;
pub use directory::PrivateDirectory;

pub struct FileLock {
    file: File,
}

/// `struct flock` of `<sys/fcntl.h>`, its `l_` prefix dropped. macOS reports a `flock`
/// lock through it too.
#[repr(C)]
struct Flock {
    start: i64,
    len: i64,
    pid: i32,
    r#type: i16,
    whence: i16,
}

const _: () = assert!(size_of::<Flock>() == 24);

const O_NOFOLLOW: c_int = 0x0100;
const O_RDONLY: c_int = 0;
const O_RDWR: c_int = 2;
const O_CREAT: c_int = 0x0200;
const O_EXCL: c_int = 0x0800;
const O_CLOEXEC: c_int = 0x0100_0000;
pub const PATH_MAX: usize = 1024;
const NAME_MAX: usize = 255;
const ATOMIC_WRITE_DESCRIPTORS_MAX: usize = 2;
const _: () = assert!(ATOMIC_WRITE_DESCRIPTORS_MAX <= 8);
const LOCK_EX: c_int = 2;
const LOCK_NB: c_int = 4;
const LOCK_UN: c_int = 8;
const F_FULLFSYNC: c_int = 51;
const F_GETLK: c_int = 7;
const F_UNLCK: i16 = 2;
const F_WRLCK: i16 = 3;
const SEEK_SET: i16 = 0;

unsafe extern "C" {
    fn geteuid() -> u32;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn mkdir(path: *const c_char, mode: u32) -> c_int;
    fn flock(file: c_int, operation: c_int) -> c_int;
    fn fcntl(file: c_int, command: c_int, ...) -> c_int;
    fn fgetattrlist(
        file: c_int,
        attributes: *mut Attrlist,
        buffer: *mut c_void,
        size: usize,
        options: u64,
    ) -> c_int;
    fn fsetattrlist(
        file: c_int,
        attributes: *mut Attrlist,
        buffer: *mut c_void,
        size: usize,
        options: u64,
    ) -> c_int;
}

#[repr(C)]
struct Attrlist {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

const _: () = assert!(size_of::<Attrlist>() == 24);
const KAUTH_FILESEC_MAGIC: u32 = 0x012c_c16d;
const KAUTH_FILESEC_NOACL: u32 = u32::MAX;
const KAUTH_ACL_MAX_ENTRIES: usize = 128;
const ATTR_BIT_MAP_COUNT: u16 = 5;
const ATTR_CMN_EXTENDED_SECURITY: u32 = 0x0040_0000;
const FSOPT_PACK_INVAL_ATTRS: u64 = 4;
const WORD_BYTES: usize = size_of::<u32>();
const ATTR_LENGTH_WORDS: usize = 1;
const ATTR_REFERENCE_WORDS: usize = 2;
const ATTR_REFERENCE_BYTES: u32 = 8;
const ATTR_REFERENCE_OFFSET_BASE: i64 = 4;
const FILESEC_WORDS: usize = 11;
const FILESEC_BYTES: u32 = 44;
const FILESEC_ACL_ENTRYCOUNT_WORD: usize = 9;
const ACE_WORDS: usize = 6;
const ACL_BUFFER_WORDS: usize = 1024;
const _: () = assert!(3 + FILESEC_WORDS + KAUTH_ACL_MAX_ENTRIES * ACE_WORDS < ACL_BUFFER_WORDS);
const _: () = assert!(ATTR_REFERENCE_WORDS * WORD_BYTES == 8);
const _: () = assert!(FILESEC_WORDS * WORD_BYTES == 44);

fn security_attributes() -> Attrlist {
    Attrlist {
        bitmapcount: ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: ATTR_CMN_EXTENDED_SECURITY,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    }
}

/// Closing alone would leave the lock held for as long as any copy of the descriptor stays open,
/// and a process starting on another thread holds a copy of every descriptor until its exec
/// closes them, which would read as a surviving owner.
impl Drop for FileLock {
    fn drop(&mut self) {
        if unsafe { flock(self.file.as_raw_fd(), LOCK_UN) } != 0 {
            let code = io::Error::last_os_error().raw_os_error();
            crate::diagnostics::error(format_args!("lock: release refused: {code:?}"));
        }
    }
}

impl FileLock {
    pub fn try_lock(path: &Path) -> io::Result<Self> {
        Self::try_lock_file(open_private_file(path, true)?)
    }

    /// Locks the open that `file` belongs to through a copy of its descriptor, as for a
    /// directory the caller keeps open, so the drop releases the lock rather than the close.
    pub(super) fn try_lock_open(file: &File) -> io::Result<Self> {
        Self::try_lock_file(file.try_clone()?)
    }

    /// Takes over a file whose open already holds its lock, so the drop releases it.
    pub(super) fn adopt_locked(file: File) -> Self {
        Self { file }
    }

    fn try_lock_file(file: File) -> io::Result<Self> {
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { file })
    }

    /// Identify even a busy lock so a retry cannot switch to a different file.
    pub(super) fn try_lock_identified(path: &Path) -> io::Result<((u64, u64), Option<Self>)> {
        let file = open_private_file(path, true)?;
        let metadata = file.metadata()?;
        let identity = (metadata.dev(), metadata.ino());
        match Self::try_lock_file(file) {
            Ok(lock) => Ok((identity, Some(lock))),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok((identity, None)),
            Err(error) => Err(error),
        }
    }

    /// Asks whether another open of `path` holds its lock, without taking the lock, so the
    /// question never keeps a starting collector from taking it.
    pub fn held(path: &Path) -> io::Result<bool> {
        let file = match open_private_file(path, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let mut lock = Flock {
            start: 0,
            len: 0,
            pid: 0,
            r#type: F_WRLCK,
            whence: SEEK_SET,
        };

        if unsafe { fcntl(file.as_raw_fd(), F_GETLK, &raw mut lock) } != 0 {
            return Err(io::Error::last_os_error());
        }

        Ok(lock.r#type != F_UNLCK)
    }
}

/// Syncs the directory that holds `path`, which may be a link to it, as an application support
/// directory moved elsewhere is.
pub fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = path.parent().ok_or_else(invalid)?;
    full_sync(&open_directory_flags(parent, O_RDONLY)?)
}

pub fn create_private_dir(path: &Path) -> io::Result<()> {
    match create_directory(path) {
        Ok(()) => {
            let directory = open_directory(path)?;
            clear_acl(&directory)?;
            verify_open(&directory, true)?;
            full_sync(&directory)?;
            sync_parent(path)?;
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => verify_directory(path)?,
        Err(error) => return Err(error),
    }

    Ok(())
}

pub fn open_private_file(path: &Path, create: bool) -> io::Result<File> {
    if create {
        match open_file(path, O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW, 0o600) {
            Ok(file) => {
                clear_acl(&file)?;
                verify_open(&file, false)?;
                return Ok(file);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }

    let file = open_file(path, O_RDONLY | O_NOFOLLOW, 0)?;
    verify_open(&file, false)?;
    Ok(file)
}

pub fn verify_directory(path: &Path) -> io::Result<()> {
    verify_open(&open_directory(path)?, true)
}

/// Opens the same private inode for a startup mapping without replacing live backing.
pub fn open_private_file_writable(path: &Path) -> io::Result<File> {
    let file = open_file(path, O_RDWR | O_NOFOLLOW, 0)?;
    verify_open(&file, false)?;
    Ok(file)
}

pub fn full_sync(file: &File) -> io::Result<()> {
    file.sync_all()?;
    if unsafe { fcntl(file.as_raw_fd(), F_FULLFSYNC) } != 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(())
}

/// Replaces bounded private metadata; the caller holds its publication lock.
/// Owns at most two descriptors: the admitted directory and one pending file.
pub fn atomic_write(root: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let directory = PrivateDirectory::open(root)?;
    atomic_write_in(&directory, name, bytes)
}

/// Publishes through the supplied admitted inode, borrowing its descriptor and
/// opening at most one pending file. The caller holds the publication lock.
pub fn atomic_write_in(directory: &PrivateDirectory, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut name_buffer = [0; NAME_MAX + 1];
    directory::component_name(name, &mut name_buffer)?;

    let mut pending = [0; NAME_MAX];
    if name.len() > NAME_MAX - ".pending".len() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }

    let length = name.len() + ".pending".len();
    pending[..name.len()].copy_from_slice(name.as_bytes());
    pending[name.len()..length].copy_from_slice(b".pending");
    let pending = std::str::from_utf8(&pending[..length])
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;

    match directory.open_file(pending) {
        Ok(file) => {
            drop(file);
            directory.remove_file(pending)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let mut file = directory.create_file(pending)?;
    let publication = file
        .write_all(bytes)
        .and_then(|()| full_sync(&file))
        .and_then(|()| directory.rename(pending, name));

    if let Err(error) = publication {
        directory.remove_file(pending)?;
        directory.full_sync()?;

        return Err(error);
    }

    directory.full_sync()
}

pub(super) fn open_directory(path: &Path) -> io::Result<File> {
    open_directory_flags(path, O_RDONLY | O_NOFOLLOW)
}

fn open_directory_flags(path: &Path, flags: c_int) -> io::Result<File> {
    let file = open_file(path, flags, 0)?;
    if !file.metadata()?.is_dir() {
        return Err(invalid());
    }
    Ok(file)
}

fn open_file(path: &Path, flags: c_int, mode: u32) -> io::Result<File> {
    let mut buffer = [0; PATH_MAX];
    let name = path_name(path, &mut buffer)?;
    let descriptor = unsafe { open(name.as_ptr(), flags | O_CLOEXEC, mode) };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }

    let file = unsafe { File::from_raw_fd(descriptor) };

    Ok(file)
}

fn create_directory(path: &Path) -> io::Result<()> {
    let mut buffer = [0; PATH_MAX];
    let name = path_name(path, &mut buffer)?;
    if unsafe { mkdir(name.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn path_name<'buffer>(
    path: &Path,
    buffer: &'buffer mut [u8; PATH_MAX],
) -> io::Result<&'buffer CStr> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.len() >= PATH_MAX {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    buffer[..bytes.len()].copy_from_slice(bytes);
    buffer[bytes.len()] = 0;
    CStr::from_bytes_with_nul(&buffer[..=bytes.len()])
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn verify_open(file: &File, directory: bool) -> io::Result<()> {
    let metadata = file.metadata()?;
    if metadata.uid() != unsafe { geteuid() } {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if metadata.is_dir() != directory {
        return Err(invalid());
    }
    if !directory {
        if !metadata.is_file() {
            return Err(invalid());
        }
    }
    let expected = if directory { 0o700 } else { 0o600 };
    if metadata.mode() & 0o7777 != expected {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if read_acl_entries(file)? != 0 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(())
}

fn clear_acl(file: &File) -> io::Result<()> {
    let mut attributes = security_attributes();
    let mut buffer = [0_u32; ATTR_REFERENCE_WORDS + FILESEC_WORDS];
    buffer[0] = ATTR_REFERENCE_BYTES;
    buffer[1] = FILESEC_BYTES;
    buffer[ATTR_REFERENCE_WORDS] = KAUTH_FILESEC_MAGIC;
    buffer[ATTR_REFERENCE_WORDS + FILESEC_ACL_ENTRYCOUNT_WORD] = KAUTH_FILESEC_NOACL;
    if unsafe {
        fsetattrlist(
            file.as_raw_fd(),
            &raw mut attributes,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer),
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn read_acl_entries(file: &File) -> io::Result<u32> {
    let mut attributes = security_attributes();
    let mut buffer = [0_u32; ACL_BUFFER_WORDS];
    if unsafe {
        fgetattrlist(
            file.as_raw_fd(),
            &raw mut attributes,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer),
            FSOPT_PACK_INVAL_ATTRS,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }

    let bytes = usize::try_from(buffer[0]).map_err(|_| invalid())?;
    if bytes > size_of_val(&buffer) {
        return Err(invalid());
    }
    let reference_end = (ATTR_LENGTH_WORDS + ATTR_REFERENCE_WORDS) * WORD_BYTES;
    if bytes < reference_end {
        return Err(invalid());
    }
    let length = usize::try_from(buffer[2]).map_err(|_| invalid())?;
    if length == 0 {
        return Ok(0);
    }
    let offset = i32::from_ne_bytes(buffer[1].to_ne_bytes());
    let start =
        usize::try_from(ATTR_REFERENCE_OFFSET_BASE + i64::from(offset)).map_err(|_| invalid())?;
    if start < reference_end {
        return Err(invalid());
    }
    if start % WORD_BYTES != 0 {
        return Err(invalid());
    }
    let end = start.checked_add(length).ok_or_else(invalid)?;
    if end > bytes {
        return Err(invalid());
    }
    if length < FILESEC_WORDS * WORD_BYTES {
        return Err(invalid());
    }
    let security = &buffer[start / WORD_BYTES..end / WORD_BYTES];
    if security[0] != KAUTH_FILESEC_MAGIC {
        return Err(invalid());
    }
    let entries = security[FILESEC_ACL_ENTRYCOUNT_WORD];
    if entries == KAUTH_FILESEC_NOACL {
        return Ok(0);
    }
    if usize::try_from(entries).map_err(|_| invalid())? > KAUTH_ACL_MAX_ENTRIES {
        return Err(invalid());
    }
    Ok(entries)
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

#[cfg(test)]
#[path = "private/durability_tests.rs"]
mod durability_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allocator_count::allocator_calls_in;
    use recording_files::directory::Directory;
    use recording_files::names::Name;
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::process::Command;

    #[test]
    fn a_released_lock_is_free_while_a_copy_of_its_descriptor_stays_open() {
        // Goal: a process starting on another thread never keeps a released lock held, though
        // it holds a copy of every descriptor until its exec closes them.
        // Method: keep such a copy open across the release and take the lock again.
        let root = scratch::directory().join(format!(
            "flightdeck-released-lock-copy-{}",
            std::process::id()
        ));
        create_private_dir(&root).unwrap();
        let path = root.join("persister.lock");
        let lock = FileLock::try_lock(&path).unwrap();
        let copy = lock.file.try_clone().unwrap();

        drop(lock);
        let taken_again = FileLock::try_lock(&path);

        drop(copy);
        fs::remove_dir_all(root).unwrap();
        drop(taken_again.unwrap());
    }

    #[test]
    fn a_released_directory_lock_is_free_while_a_copy_of_its_descriptor_stays_open() {
        // Goal: the lock a handoff or a retirement takes on a recording root refuses another open
        // while held, and no copy of its descriptor keeps it held after the release.
        // Method: lock a root through its open directory, take it again from another open, then
        // keep a copy and the directory itself open across the release and take it once more.
        let root = scratch::directory().join(format!(
            "flightdeck-released-directory-lock-copy-{}",
            std::process::id()
        ));
        create_private_dir(&root).unwrap();
        let directory = Directory::open(&root).unwrap();
        let lock = FileLock::try_lock_open(directory.file()).unwrap();
        let copy = lock.file.try_clone().unwrap();
        let busy = Directory::open(&root).unwrap().file().try_lock();

        drop(lock);
        let taken_again = Directory::open(&root).unwrap().file().try_lock();

        drop(copy);
        drop(directory);
        fs::remove_dir_all(root).unwrap();
        assert!(matches!(busy, Err(fs::TryLockError::WouldBlock)));
        taken_again.unwrap();
    }

    #[test]
    fn a_released_adopted_lock_is_free_while_a_copy_of_its_descriptor_stays_open() {
        // Goal: the files writer's lock a handoff holds refuses another open while held, and no
        // copy of its descriptor keeps it held after the release.
        // Method: adopt the lock a directory gives, take it again from another open, then keep a
        // copy across the release and take it once more.
        let root = scratch::directory().join(format!(
            "flightdeck-released-adopted-lock-copy-{}",
            std::process::id()
        ));
        create_private_dir(&root).unwrap();
        let directory = Directory::open(&root).unwrap();
        let lock = FileLock::adopt_locked(directory.lock(&Name::text("lock")).unwrap());
        let copy = lock.file.try_clone().unwrap();
        let busy = directory.lock(&Name::text("lock"));

        drop(lock);
        let taken_again = directory.lock(&Name::text("lock"));

        drop(copy);
        drop(directory);
        fs::remove_dir_all(root).unwrap();
        assert_eq!(busy.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(taken_again.unwrap());
    }

    #[test]
    fn structural_and_privacy_refusals_keep_their_kinds_without_allocating() {
        // Goal: malformed artifact kinds and denied private access stay distinguishable.
        // Method: count refusals of a directory as a file and of a world-readable file.
        let root = scratch::directory().join(format!(
            "flightdeck-private-refusal-kinds-{}",
            std::process::id()
        ));
        create_private_dir(&root).unwrap();
        let path = root.join("file");
        let file = open_private_file(&path, true).unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o644))
            .unwrap();

        let calls = allocator_calls_in(|| {
            assert_eq!(
                io::ErrorKind::InvalidData,
                open_private_file(&root, false)
                    .map(drop)
                    .unwrap_err()
                    .kind()
            );
            assert_eq!(
                io::ErrorKind::InvalidData,
                verify_directory(&path).unwrap_err().kind()
            );
            assert_eq!(
                io::ErrorKind::PermissionDenied,
                open_private_file(&path, false)
                    .map(drop)
                    .unwrap_err()
                    .kind()
            );
        });

        fs::remove_dir_all(root).unwrap();
        assert_eq!(0, calls);
    }

    #[test]
    fn replaces_private_metadata_without_allocating() {
        // Goal: post-startup retirement updates use only bounded caller and syscall storage.
        // Method: atomically write two versions while counting allocator calls.
        let root =
            scratch::directory().join(format!("flightdeck-atomic-fixed-{}", std::process::id()));
        create_private_dir(&root).unwrap();

        let calls = allocator_calls_in(|| {
            atomic_write(&root, "runs", b"first\n").unwrap();
            atomic_write(&root, "runs", b"second\n").unwrap();
        });

        assert_eq!(b"second\n", fs::read(root.join("runs")).unwrap().as_slice());
        fs::remove_dir_all(root).unwrap();
        assert_eq!(0, calls);
    }

    #[test]
    fn fixed_security_buffers_refuse_and_clear_a_real_extended_acl() {
        // Goal: privacy verification and ACL removal require no allocated ACL object.
        // Method: install a real ACL, inspect and clear it using fixed syscall storage.
        let path =
            scratch::directory().join(format!("flightdeck-fixed-acl-{}", std::process::id()));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        let status = Command::new("/bin/chmod")
            .args(["+a", "everyone allow read"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(1, read_acl_entries(&file).unwrap());
        assert!(open_private_file(&path, false).map(drop).is_err());

        let calls = allocator_calls_in(|| {
            assert_eq!(
                io::ErrorKind::PermissionDenied,
                open_private_file(&path, false)
                    .map(drop)
                    .unwrap_err()
                    .kind()
            );
            clear_acl(&file).unwrap();
            assert_eq!(0, read_acl_entries(&file).unwrap());
            open_private_file(&path, false).map(drop).unwrap();
        });

        assert_eq!(0, calls);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn private_open_allocates_nothing_for_a_long_legal_path() {
        // Goal: a user's long home path does not add hidden CString allocations per poll.
        // Method: open an 800-byte path while counting Rust allocator calls.
        let root =
            scratch::directory().join(format!("flightdeck-long-private-{}", std::process::id()));
        let mut directory = root.clone();
        for _ in 0..7 {
            directory.push("x".repeat(100));
        }
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("runs");
        drop(open_private_file(&path, true).unwrap());

        let calls = allocator_calls_in(|| {
            drop(open_private_file(&path, false).unwrap());
        });

        fs::remove_dir_all(root).unwrap();
        assert_eq!(0, calls);
    }

    #[test]
    fn syncs_a_new_private_child_through_a_parent_alias_but_refuses_a_final_alias() {
        // Goal: /tmp-style parent aliases work without accepting a symlink as the artifact.
        // Method: create through a parent alias, then reject an alias of that final child.
        let root = scratch::directory().join(format!(
            "flightdeck-private-parent-alias-{}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let real = root.join("real");
        fs::create_dir(&real).unwrap();
        let alias = root.join("parent-alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let child = alias.join("child");
        let mut result = Ok(());
        let created_calls = allocator_calls_in(|| {
            result = create_private_dir(&child);
        });
        if result.is_err() {
            fs::remove_dir_all(&root).unwrap();
        }
        result.unwrap();
        let final_alias = root.join("final-alias");
        std::os::unix::fs::symlink(real.join("child"), &final_alias).unwrap();

        let calls = allocator_calls_in(|| {
            assert_eq!(
                Some(62),
                verify_directory(&final_alias).unwrap_err().raw_os_error()
            );
        });

        fs::remove_dir_all(root).unwrap();
        assert_eq!(0, created_calls);
        assert_eq!(0, calls);
    }
}
