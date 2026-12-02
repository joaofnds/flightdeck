//! The recording's directories' access control lists, of `<sys/acl.h>`: mode 700 says nothing of
//! an ACL, whose entries can let another user list and read what the mode keeps private, and a
//! new directory inherits the entries its parent hands on.
use std::ffi::{c_int, c_void};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;

/// `acl_type_t`'s `ACL_TYPE_EXTENDED`, the only type macOS keeps.
const ACL_TYPE_EXTENDED: c_int = 0x0000_0100;
/// `ACL_FIRST_ENTRY`, the entry id that starts a walk of an ACL.
const ACL_FIRST_ENTRY: c_int = 0;
/// `ENOENT` and `ENOTSUP` of `<errno.h>`: a file with no ACL, and a file system that keeps none.
const ENOENT: i32 = 2;
const ENOTSUP: i32 = 45;

unsafe extern "C" {
    fn acl_get_fd_np(fd: c_int, acl_type: c_int) -> *mut c_void;
    fn acl_get_entry(acl: *mut c_void, entry_id: c_int, entry: *mut *mut c_void) -> c_int;
    fn acl_init(count: c_int) -> *mut c_void;
    fn acl_set_fd_np(fd: c_int, acl: *mut c_void, acl_type: c_int) -> c_int;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// An ACL `acl_get_fd_np` or `acl_init` handed out, freed on drop.
struct Acl(*mut c_void);

impl Drop for Acl {
    fn drop(&mut self) {
        // SAFETY: the pointer came from `acl_get_fd_np` or `acl_init` and is freed once.
        let freed = unsafe { acl_free(self.0) };
        // `acl_free` refuses only a pointer no `acl_` call handed out, which this type never
        // holds.
        assert_eq!(freed, 0);
    }
}

/// Whether `file` carries an ACL entry.
pub(super) fn acl_carried(file: &File) -> io::Result<bool> {
    // SAFETY: the descriptor is the file's own, open for the call.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(ENOENT | ENOTSUP) => Ok(false),
            _ => Err(error),
        };
    }
    let acl = Acl(acl);
    let mut entry = std::ptr::null_mut();
    // SAFETY: the ACL is live, and `entry` is ours to write.
    let found = unsafe { acl_get_entry(acl.0, ACL_FIRST_ENTRY, &raw mut entry) };
    Ok(found == 0)
}

/// Removes every ACL entry of `file`, such as those a new directory inherited.
pub(super) fn acl_clear(file: &File) -> io::Result<()> {
    // SAFETY: `acl_init` takes a count and hands out an empty ACL or null.
    let empty = unsafe { acl_init(1) };
    if empty.is_null() {
        return Err(io::Error::last_os_error());
    }
    let empty = Acl(empty);
    // SAFETY: the descriptor is the file's own, and the ACL is live.
    if unsafe { acl_set_fd_np(file.as_raw_fd(), empty.0, ACL_TYPE_EXTENDED) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
