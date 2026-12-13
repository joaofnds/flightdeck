//! The recording's privacy against access control lists (docs/recording-format.md, Modes): mode
//! 700 says nothing of an ACL, which can let another user list and read what the mode keeps
//! private, so the process clears the entries a new directory inherits and refuses a recording
//! that carries any.
use std::ffi::{CString, c_char, c_int, c_void};
use std::io;
use std::path::Path;

use super::harness::recording_path;
use super::{Recording, StartRefusal};
use crate::directory::tests::{Scratch, path_name};

// <sys/acl.h> and <errno.h> of the macOS 27.2 SDK.
const ACL_TYPE_EXTENDED: c_int = 0x0000_0100;
const ACL_FIRST_ENTRY: c_int = 0;
const ACL_NEXT_ENTRY: c_int = -1;
const ACL_MAX_ENTRIES: usize = 128;
const ENOENT: i32 = 2;

unsafe extern "C" {
    fn acl_from_text(text: *const c_char) -> *mut c_void;
    fn acl_get_file(path: *const c_char, acl_type: c_int) -> *mut c_void;
    fn acl_set_file(path: *const c_char, acl_type: c_int, acl: *mut c_void) -> c_int;
    fn acl_get_entry(acl: *mut c_void, entry_id: c_int, entry: *mut *mut c_void) -> c_int;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// Gives `path` an entry letting the group `staff` list and read it, inherited by what is made
/// inside where `inherited`, as `chmod +a` does for any user on their own files.
fn acl_add(path: &Path, inherited: bool) {
    let flags = if inherited {
        "allow,file_inherit,directory_inherit"
    } else {
        "allow"
    };
    // `acl_to_text` writes the entry `chmod +a` makes so: the group's UUID, which macOS forms
    // from gid 20, its name and gid, and `read` and `execute` for `list` and `search`.
    let text = CString::new(format!(
        "!#acl 1\ngroup:ABCDEFAB-CDEF-ABCD-EFAB-CDEF00000014:staff:20:{flags}:\
         read,execute,readattr,readextattr\n"
    ))
    .unwrap();
    let path = path_name(path);

    // SAFETY: the text is a C string that outlives the call.
    let acl = unsafe { acl_from_text(text.as_ptr()) };
    assert!(!acl.is_null(), "{}", io::Error::last_os_error());
    // SAFETY: the path is a C string, and the ACL is live.
    let set = unsafe { acl_set_file(path.as_ptr(), ACL_TYPE_EXTENDED, acl) };
    let error = io::Error::last_os_error();
    // SAFETY: the ACL came from `acl_from_text` and is freed once.
    assert_eq!(unsafe { acl_free(acl) }, 0);
    assert_eq!(set, 0, "{error}");
}

/// The ACL entries `path` carries.
fn acl_entries(path: &Path) -> usize {
    let path = path_name(path);
    // SAFETY: the path is a C string that outlives the call.
    let acl = unsafe { acl_get_file(path.as_ptr(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = io::Error::last_os_error();
        assert_eq!(error.raw_os_error(), Some(ENOENT), "{error}");
        return 0;
    }

    let mut entry = std::ptr::null_mut();
    let mut entry_id = ACL_FIRST_ENTRY;
    let mut count = 0;
    // SAFETY: the ACL is live, and `entry` is ours to write.
    while count < ACL_MAX_ENTRIES && unsafe { acl_get_entry(acl, entry_id, &raw mut entry) } == 0 {
        count += 1;
        entry_id = ACL_NEXT_ENTRY;
    }
    // SAFETY: the ACL came from `acl_get_file` and is freed once.
    assert_eq!(unsafe { acl_free(acl) }, 0);
    count
}

/// A recording made and closed at `path`, so a test can change it before the next open.
fn recording_made(path: &Path) {
    drop(Recording::open(path).unwrap());
}

#[test]
fn a_recording_made_under_a_folder_that_shares_by_acl_carries_no_entry() {
    // Goal: a folder whose ACL hands its contents to others, such as a shared folder, does not
    // hand them the recording made inside it.
    // Method: give a parent an inherited entry, open a new recording inside it, and list the
    // entries of the recording and of `open/`.
    let scratch = Scratch::new("acl-inherited");
    acl_add(&scratch.0, true);
    let path = recording_path(&scratch.0);

    let recording = Recording::open(&path);

    assert!(recording.is_ok());
    assert_eq!(acl_entries(&path), 0);
    assert_eq!(acl_entries(&path.join("open")), 0);
}

#[test]
fn refuses_a_recording_whose_directory_carries_an_acl_entry() {
    // Goal: the process stops with its reason rather than write where an ACL lets others read.
    // Method: give a recording's directory an entry after it was made, and open it again.
    let scratch = Scratch::new("acl-root");
    let path = recording_path(&scratch.0);
    recording_made(&path);
    acl_add(&path, false);

    let opened = Recording::open(&path);

    assert!(matches!(opened, Err(StartRefusal::DirectoryRefused)));
}

#[test]
fn refuses_a_recording_whose_open_directory_carries_an_acl_entry() {
    // Goal: as for the recording's directory, for the directory of its open files.
    // Method: give `open/` an entry after it was made, and open the recording again.
    let scratch = Scratch::new("acl-open");
    let path = recording_path(&scratch.0);
    recording_made(&path);
    acl_add(&path.join("open"), false);

    let opened = Recording::open(&path);

    assert!(matches!(opened, Err(StartRefusal::DirectoryRefused)));
}

#[test]
fn refuses_a_recording_whose_day_directory_carries_an_acl_entry() {
    // Goal: as for the recording's directory, for a directory of its sealed files.
    // Method: make a day directory of mode 700 with an entry, and open the recording again.
    let scratch = Scratch::new("acl-day");
    let path = recording_path(&scratch.0);
    recording_made(&path);
    std::fs::DirBuilder::new()
        .mode_700()
        .create(path.join("2026-12-01"))
        .unwrap();
    acl_add(&path.join("2026-12-01"), false);

    let opened = Recording::open(&path);

    assert!(matches!(opened, Err(StartRefusal::DirectoryRefused)));
}

trait DirBuilderPrivate {
    fn mode_700(&mut self) -> &mut Self;
}

impl DirBuilderPrivate for std::fs::DirBuilder {
    fn mode_700(&mut self) -> &mut Self {
        use std::os::unix::fs::DirBuilderExt;
        self.mode(0o700)
    }
}

#[test]
fn a_trial_refuses_an_acl_without_changing_permissions() {
    // Goal: a directory substituted after creation must keep its access controls.
    // Method: pass an empty directory with an explicit grant to the post-create check.
    let scratch = Scratch::new("trial-acl");
    let path = scratch.0.join("files");
    std::fs::DirBuilder::new().mode_700().create(&path).unwrap();
    acl_add(&path, false);
    let root = crate::directory::Directory::open(&path).unwrap();

    let opened = Recording::create_empty(&path, root);

    assert_eq!(acl_entries(&path), 1);
    assert!(matches!(opened, Err(StartRefusal::DirectoryRefused)));
}

#[test]
fn a_trial_cannot_claim_the_default_recording_or_reuse_a_directory() {
    // Goal: rollback cannot discover a probe's ticks on a first launch.
    // Method: try both the absent default name and the trial name, then repeat.
    let scratch = Scratch::new("trial-root");
    let default = recording_path(&scratch.0);
    let path = scratch.0.join("files");

    let opened = Recording::create_trial(&default);
    drop(Recording::create_trial(&path).unwrap());
    let reopened = Recording::create_trial(&path);

    assert!(matches!(opened, Err(StartRefusal::DirectoryRefused)));
    assert!(!default.exists());
    let Err(StartRefusal::Io(error)) = reopened else {
        panic!("expected an existing directory");
    };
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
}
