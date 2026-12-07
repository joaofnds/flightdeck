use std::ffi::{CString, c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::{Directory, Listed, Listing, entry_decode};
use crate::names::{Name, date_name};

/// A new directory in the test process's directory, removed when dropped.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new(label: &str) -> Self {
        let mut random = [0_u8; 8];
        getentropy_fill(&mut random);
        let path = scratch::directory().join(format!(
            "recording-files-{label}-{}-{}",
            std::process::id(),
            u64::from_le_bytes(random)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A test that failed may leave the directory read-only, so make it writable first.
        let _mode_set = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

/// Makes a FIFO at `path`.
pub(crate) fn fifo_make(path: &Path) {
    unsafe extern "C" {
        fn mkfifo(path: *const c_char, mode: u16) -> c_int;
    }
    let path = path_name(path);
    // SAFETY: the path is a C string that outlives the call.
    let status = unsafe { mkfifo(path.as_ptr(), 0o600) };
    assert_eq!(status, 0, "{}", std::io::Error::last_os_error());
}

fn getentropy_fill(bytes: &mut [u8]) {
    unsafe extern "C" {
        fn getentropy(buffer: *mut u8, length: usize) -> i32;
    }
    // SAFETY: the buffer is ours and its length is its own.
    assert_eq!(unsafe { getentropy(bytes.as_mut_ptr(), bytes.len()) }, 0);
}

fn name(text: &str) -> Name {
    Name::text(text)
}

#[test]
fn a_file_it_creates_has_mode_600_and_a_directory_mode_700() {
    // Goal: no other user reads the recording (docs/recording-format.md, Modes).
    // Method: make a directory and a file in a scratch directory under a permissive umask.
    umask_permissive();
    let scratch = Scratch::new("modes");
    let root = Directory::open(&scratch.0).unwrap();

    root.make_directory(&name("day")).unwrap();
    drop(root.create_file(&name("file")).unwrap());

    let directory = std::fs::metadata(scratch.0.join("day")).unwrap();
    let file = std::fs::metadata(scratch.0.join("file")).unwrap();
    assert_eq!(directory.mode() & 0o777, 0o700);
    assert_eq!(file.mode() & 0o777, 0o600);
}

#[test]
fn creating_a_file_refuses_a_name_already_there_and_a_link() {
    // Goal: a create never writes through a link or over a file it did not make.
    // Method: create over an existing file and over a symbolic link to one.
    let scratch = Scratch::new("exclusive");
    let root = Directory::open(&scratch.0).unwrap();
    std::fs::write(scratch.0.join("there"), b"kept").unwrap();
    std::os::unix::fs::symlink(scratch.0.join("there"), scratch.0.join("link")).unwrap();

    let over_file = root.create_file(&name("there"));
    let over_link = root.create_file(&name("link"));

    assert_eq!(
        over_file.unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        over_link.unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(scratch.0.join("there")).unwrap(), b"kept");
}

#[test]
fn a_listing_gives_each_name_once_without_the_dot_entries() {
    // Goal: the process sees every file of a directory once.
    // Method: list a directory of 300 files, more than one batch of the buffer holds.
    let scratch = Scratch::new("listing");
    let root = Directory::open(&scratch.0).unwrap();
    for index in 0..300 {
        std::fs::write(scratch.0.join(format!("file-{index:04}")), b"").unwrap();
    }
    let mut listing = Listing::new();
    let mut names = Vec::new();

    let listed = listing
        .list(&root, 1_000, |entry| names.push(entry.to_owned()))
        .unwrap();

    names.sort();
    let expected: Vec<String> = (0..300).map(|index| format!("file-{index:04}")).collect();
    assert_eq!(listed, Listed::default());
    assert_eq!(names, expected);
}

#[test]
fn a_listing_stops_at_its_bound_and_says_so() {
    // Goal: a crafted directory cannot make the process list without end.
    // Method: list a directory of 20 files with a bound of 5.
    let scratch = Scratch::new("bound");
    let root = Directory::open(&scratch.0).unwrap();
    for index in 0..20 {
        std::fs::write(scratch.0.join(format!("file-{index}")), b"").unwrap();
    }
    let mut listing = Listing::new();
    let mut count = 0;

    let listed = listing.list(&root, 5, |_| count += 1).unwrap();

    assert!(listed.past_bound);
    assert_eq!(count, 5);
}

#[test]
fn renames_into_another_directory_and_removes_a_file_and_an_empty_directory() {
    // Goal: a seal's rename and retention's deletes reach the files they name.
    // Method: rename a file into a new directory, remove it, then remove the directory.
    let scratch = Scratch::new("rename");
    let root = Directory::open(&scratch.0).unwrap();
    let date = date_name(20_000);
    root.make_directory(&date).unwrap();
    let day = root.open_directory(&date).unwrap();
    drop(root.create_file(&name(".minute.tmp")).unwrap());

    root.rename(&name(".minute.tmp"), &day, &name("minute"))
        .unwrap();
    let moved = scratch.0.join(date.as_str()).join("minute").exists();
    day.remove(&name("minute")).unwrap();
    root.remove_directory(&date).unwrap();

    assert!(moved);
    assert!(!scratch.0.join(date.as_str()).exists());
}

/// A Darwin `dirent64` record of `name`, as `getdirentries` writes one.
fn entry_of(name: &[u8]) -> Vec<u8> {
    let record_length = (21 + name.len() + 1).next_multiple_of(4);
    let mut record = vec![0_u8; record_length];
    record[16..18].copy_from_slice(&u16::try_from(record_length).unwrap().to_ne_bytes());
    record[18..20].copy_from_slice(&u16::try_from(name.len()).unwrap().to_ne_bytes());
    record[21..21 + name.len()].copy_from_slice(name);
    record
}

#[test]
fn an_entry_whose_name_is_not_text_is_skipped_with_its_length() {
    // Goal: one name that is not UTF-8, which a file system other than APFS may hold, ends no
    // listing, so it stops no seal (APFS refuses such a name with EILSEQ).
    // Method: decode the record of a name of bytes that are not UTF-8, then of a text name.
    let not_text = entry_of(b"bad\xff\xfename");
    let text = entry_of(b"13-04Z.open");

    let skipped = entry_decode(&not_text).unwrap();
    let kept = entry_decode(&text).unwrap();

    assert_eq!(skipped, (not_text.len(), None));
    assert_eq!(kept, (text.len(), Some("13-04Z.open")));
}

/// Sets the process's umask to 022, so a file the code made with the default mode, 644, rather
/// than its own 600, shows in a test's modes whatever umask the test runs under. Every test
/// that sets it sets the same.
pub(crate) fn umask_permissive() {
    unsafe extern "C" {
        fn umask(mask: u16) -> u16;
    }
    // SAFETY: `umask` sets the process's mask and gives back the old one.
    unsafe { umask(0o022) };
}

#[test]
fn a_directory_is_at_the_path_it_was_opened_at() {
    let scratch = Scratch::new("is-at");
    let directory = Directory::open(&scratch.0).unwrap();

    let at = directory.is_at(&path_name(&scratch.0)).unwrap();

    assert!(at);
}

#[test]
fn a_directory_moved_away_is_no_longer_at_its_path() {
    let scratch = Scratch::new("is-at-moved");
    let path = scratch.0.join("recording");
    std::fs::create_dir(&path).unwrap();
    let directory = Directory::open(&path).unwrap();

    std::fs::rename(&path, scratch.0.join("moved")).unwrap();

    assert!(!directory.is_at(&path_name(&path)).unwrap());
}

#[test]
fn a_directory_whose_path_names_another_directory_is_no_longer_at_it() {
    let scratch = Scratch::new("is-at-another");
    let path = scratch.0.join("recording");
    std::fs::create_dir(&path).unwrap();
    let directory = Directory::open(&path).unwrap();

    std::fs::remove_dir(&path).unwrap();
    std::fs::create_dir(&path).unwrap();

    assert!(!directory.is_at(&path_name(&path)).unwrap());
}

#[test]
fn a_directory_whose_path_names_a_link_to_it_is_no_longer_at_it() {
    let scratch = Scratch::new("is-at-link");
    let path = scratch.0.join("recording");
    std::fs::create_dir(&path).unwrap();
    let directory = Directory::open(&path).unwrap();

    std::fs::rename(&path, scratch.0.join("moved")).unwrap();
    std::os::unix::fs::symlink(scratch.0.join("moved"), &path).unwrap();

    assert!(!directory.is_at(&path_name(&path)).unwrap());
}

/// `path` as a C string.
pub(crate) fn path_name(path: &Path) -> CString {
    CString::new(path.as_os_str().as_bytes()).unwrap()
}
