//! The recording's privacy against access control lists (docs/recording-format.md, Modes): mode
//! 700 says nothing of an ACL, which can let another user list and read what the mode keeps
//! private, so the process clears the entries a new directory inherits and refuses a recording
//! that carries any.
use std::path::Path;
use std::process::Command;

use super::harness::recording_path;
use super::{Recording, StartRefusal};
use crate::directory::tests::Scratch;

/// Gives `path` an entry letting the group `staff` list and read it, inherited by what is made
/// inside where `inherited`, as `chmod +a` does for any user on their own files.
fn acl_add(path: &Path, inherited: bool) {
    let rights = if inherited {
        "group:staff allow list,search,read,readattr,readextattr,file_inherit,directory_inherit"
    } else {
        "group:staff allow list,search,read,readattr,readextattr"
    };
    let status = Command::new("/bin/chmod")
        .arg("+a")
        .arg(rights)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

/// The ACL entries `ls -lde` lists for `path`: every line after its first.
fn acl_entries(path: &Path) -> usize {
    let output = Command::new("/bin/ls")
        .arg("-lde")
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().lines().count() - 1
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
