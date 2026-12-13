//! Deletes an older version's recording, `flightdeck.recording`, with the rings it kept.
use std::io;
use std::path::Path;

use super::{older_rings, private};
use crate::diagnostics;

/// The lock each process of an older version held while it used a recording, for its lifetime.
const LIFETIME_LOCKS: [&str; 3] = ["recorder.lock", "collector.lock", "persister.lock"];

/// Deletes the recording at `root`, whatever protocol its identity names, and returns whether it
/// did. A recording a process still uses stays, since that process goes on using its path, and so
/// does one a process is registering in or another launch is deleting, which this call does not
/// wait for. The recording takes a name beside `root` in one step before any file goes, so an
/// interruption leaves the whole recording or a directory whose deletion the next call finishes,
/// and never a part of one at `root`.
pub fn delete(root: &Path) -> io::Result<bool> {
    let deletion = root.with_extension("deleting");
    delete_finish(&deletion)?;
    match private::PrivateDirectory::open(root) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }

    {
        let _registration = match private::FileLock::try_lock(&root.join("registration.lock")) {
            Ok(registration) => registration,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) => return Err(error),
        };
        if lifetime_lock_held(root)? {
            return Ok(false);
        }
        std::fs::rename(root, &deletion)?;
        private::sync_parent(&deletion)?;
    }

    delete_finish(&deletion)?;
    Ok(true)
}

/// Removes what the deletion name holds. A launch may name any path as its recording, so this name
/// may hold one in use, which stays, or a link, whose target's rings are not this call's to remove.
fn delete_finish(deletion: &Path) -> io::Result<()> {
    match private::PrivateDirectory::open(deletion) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    if lifetime_lock_held(deletion)? {
        return Ok(());
    }

    delete_finish_rings(deletion);
    std::fs::remove_dir_all(deletion)
}

/// Removes the rings the recording's run list names, since each holds its memory until the Mac
/// restarts. A list or a ring that cannot be read is reported and stops nothing, so it can never
/// keep the recording from being deleted.
fn delete_finish_rings(deletion: &Path) {
    let names = match older_rings::names(deletion) {
        Ok(names) => names,
        Err(error) => {
            diagnostics::error(format_args!(
                "Could not read the rings of the older recording at {}: {error}",
                deletion.display()
            ));
            return;
        }
    };

    for name in &names {
        match older_rings::unlink(name) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            // A ring's name may hold a token, which other users must not learn from the log.
            Err(error) => diagnostics::error(format_args!(
                "Could not remove a ring of the older recording: {error}"
            )),
        }
    }
}

/// Whether any process an older version ran still uses the recording at `root`, which goes on
/// using its path whatever another process does there.
fn lifetime_lock_held(root: &Path) -> io::Result<bool> {
    for lock in LIFETIME_LOCKS {
        if private::FileLock::held(&root.join(lock))? {
            return Ok(true);
        }
    }

    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use std::ffi::{CString, c_char, c_int};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::recording::{Identity, format, identity_text, random_identity};

    unsafe extern "C" {
        fn shm_open(name: *const c_char, oflag: c_int, ...) -> c_int;
        fn close(descriptor: c_int) -> c_int;
    }

    const O_RDONLY: c_int = 0;
    const O_RDWR: c_int = 2;
    const O_CREAT: c_int = 0x200;
    const O_EXCL: c_int = 0x800;
    static NEXT_RING: AtomicU64 = AtomicU64::new(0);

    const OLDER_IDENTITY: &[u8] = b"00000000000000010000000000000002\n";

    struct Fixture {
        parent: PathBuf,
        root: PathBuf,
    }

    impl Fixture {
        fn empty() -> Self {
            let token = identity_text(random_identity().unwrap());
            let parent = scratch::directory().join(format!("flightdeck-delete-older-{token}"));
            private::create_private_dir(&parent).unwrap();
            let root = parent.join("flightdeck.recording");
            Self { parent, root }
        }

        fn with_identity(bytes: &[u8]) -> Self {
            let fixture = Self::empty();
            private::create_private_dir(&fixture.root).unwrap();
            private::atomic_write(&fixture.root, "identity", bytes).unwrap();
            fixture
        }

        fn deletion(&self) -> PathBuf {
            self.parent.join("flightdeck.deleting")
        }

        /// A directory of `root` whose file `remove_dir_all` cannot remove while its mode holds.
        fn with_unremovable_directory(&self) {
            let directory = self.root.join("data");
            private::create_private_dir(&directory).unwrap();
            private::atomic_write(&directory, "saved", b"saved").unwrap();
            set_mode(&directory, 0o500);
        }

        /// Names a retained ring in the run list, as a collector an older version ran leaves it,
        /// with the mode its writer gave it.
        fn with_retained_ring(&self) -> String {
            let number = NEXT_RING.fetch_add(1, Ordering::Relaxed);
            let ring_name = format!("/fdd{}.{number}", std::process::id());
            let name = CString::new(ring_name.clone()).unwrap();
            let object = unsafe { shm_open(name.as_ptr(), O_RDWR | O_CREAT | O_EXCL, 0o400) };
            assert!(object >= 0, "{}", io::Error::last_os_error());
            assert_eq!(unsafe { close(object) }, 0);
            self.with_run_list_naming(&ring_name);
            ring_name
        }

        fn with_run_list_naming(&self, ring_name: &str) {
            let text = format!(
                "flightdeck-runs-1\n0\n{} {} {} 1 {ring_name}\n",
                identity_text(Identity([1, 2])),
                identity_text(Identity([3, 4])),
                identity_text(Identity([5, 6]))
            );
            private::atomic_write(&self.root, "runs", text.as_bytes()).unwrap();
        }

        fn entries(&self) -> Vec<std::ffi::OsString> {
            std::fs::read_dir(&self.parent)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            for directory in [self.root.join("data"), self.deletion().join("data")] {
                if directory.exists() {
                    set_mode(&directory, 0o700);
                }
            }
            std::fs::remove_dir_all(&self.parent).unwrap();
        }
    }

    /// Whether the shared-memory object `name` exists.
    fn ring_exists(name: &str) -> bool {
        let name = CString::new(name).unwrap();
        let object = unsafe { shm_open(name.as_ptr(), O_RDONLY) };
        if object < 0 {
            assert_eq!(io::Error::last_os_error().kind(), io::ErrorKind::NotFound);
            return false;
        }
        assert_eq!(unsafe { close(object) }, 0);
        true
    }

    fn set_mode(directory: &Path, mode: u32) {
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn deletes_a_recording_this_version_s_format_accepts() {
        // Goal: the switched app deletes the older recording whatever protocol it names, so a
        // recording in the format this version reads goes too, and nothing of it stays beside it.
        // Method: delete a root in the current format holding a saved file in a directory, and
        // list what its parent holds afterwards.
        let fixture = Fixture::empty();
        private::create_private_dir(&fixture.root).unwrap();
        format::create(&fixture.root, Identity([1, 2])).unwrap();
        let directory = fixture.root.join("data");
        private::create_private_dir(&directory).unwrap();
        private::atomic_write(&directory, "saved", b"saved").unwrap();

        let deleted = delete(&fixture.root).unwrap();

        assert!(deleted);
        assert_eq!(fixture.entries(), Vec::<std::ffi::OsString>::new());
    }

    #[test]
    fn deletes_nothing_without_a_recording() {
        // Goal: a Mac that never kept the older recording deletes nothing and reports no failure.
        // Method: ask for a root that does not exist.
        let fixture = Fixture::empty();

        assert!(!delete(&fixture.root).unwrap());
    }

    #[test]
    fn deletes_an_older_recording_whose_parent_is_a_link() {
        // Goal: a linked application support directory does not stop the deletion.
        // Method: reach the older root through a symbolic link to its parent.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        let link = fixture.parent.join("link");
        std::os::unix::fs::symlink(&fixture.parent, &link).unwrap();

        let deleted = delete(&link.join("flightdeck.recording")).unwrap();

        assert!(deleted);
        assert!(!fixture.root.exists());
    }

    #[test]
    fn keeps_an_older_recording_its_controller_still_holds() {
        // Goal: a controller between two worker starts goes on using the path it was given.
        // Method: hold the controller's lifetime lock while asking for the root to be deleted.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        let _recorder = private::FileLock::try_lock(&fixture.root.join("recorder.lock")).unwrap();

        let deleted = delete(&fixture.root).unwrap();

        assert!(!deleted);
        assert!(fixture.root.join("identity").exists());
    }

    #[test]
    fn keeps_an_older_recording_its_collector_still_holds() {
        // Goal: a collector an older version left running keeps the path it writes under.
        // Method: hold the collector's lifetime lock while asking for the root to be deleted.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        let _collector = private::FileLock::try_lock(&fixture.root.join("collector.lock")).unwrap();

        let deleted = delete(&fixture.root).unwrap();

        assert!(!deleted);
        assert!(fixture.root.join("identity").exists());
    }

    #[test]
    fn keeps_an_older_recording_its_persister_still_holds() {
        // Goal: a persister still saving an older run keeps the path it writes under.
        // Method: hold the persister's lifetime lock while asking for the root to be deleted.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        let _persister = private::FileLock::try_lock(&fixture.root.join("persister.lock")).unwrap();

        let deleted = delete(&fixture.root).unwrap();

        assert!(!deleted);
        assert!(fixture.root.join("identity").exists());
    }

    #[test]
    fn keeps_an_older_recording_a_process_is_registering_in() {
        // Goal: a process inside a registration change never has its recording deleted under it.
        // Method: hold the registration lock while asking for the root to be deleted.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        let _registration =
            private::FileLock::try_lock(&fixture.root.join("registration.lock")).unwrap();

        let deleted = delete(&fixture.root).unwrap();

        assert!(!deleted);
        assert!(fixture.root.join("identity").exists());
    }

    #[test]
    fn a_deletion_stopped_partway_leaves_no_part_of_the_recording_at_its_path() {
        // Goal: a recorder finds a whole older recording or none, and never a part it would refuse
        // as corrupt, so a new recording can always start.
        // Method: make one directory unremovable so the deletion fails after it began, then look
        // at the recording's path.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        fixture.with_unremovable_directory();

        let stopped = delete(&fixture.root);

        assert!(stopped.is_err());
        assert!(!fixture.root.exists());
        assert!(fixture.deletion().join("data/saved").exists());
    }

    #[test]
    fn finishes_a_deletion_an_earlier_launch_left() {
        // Goal: an interrupted deletion does not hold its files on disk for good, whatever the
        // recording at the path is by the next launch.
        // Method: leave a part of a recording under the deletion name, with no recording at the
        // path, and ask again.
        let fixture = Fixture::empty();
        private::create_private_dir(&fixture.deletion()).unwrap();
        private::atomic_write(&fixture.deletion(), "saved", b"saved").unwrap();

        let deleted = delete(&fixture.root).unwrap();

        assert!(!deleted);
        assert!(!fixture.deletion().exists());
    }

    #[test]
    fn keeps_what_a_process_holds_under_the_deleting_name() {
        // Goal: a launch may name any path, so a recording in use at the deletion name stays.
        // Method: hold a controller's lifetime lock in a directory of that name and ask again.
        let fixture = Fixture::empty();
        private::create_private_dir(&fixture.deletion()).unwrap();
        private::atomic_write(&fixture.deletion(), "saved", b"saved").unwrap();
        let _recorder =
            private::FileLock::try_lock(&fixture.deletion().join("recorder.lock")).unwrap();

        delete(&fixture.root).unwrap();

        assert!(fixture.deletion().join("saved").exists());
    }

    #[test]
    fn leaves_the_rings_of_what_a_link_at_the_deleting_name_points_to() {
        // Goal: a link at the deletion name costs the directory it points to nothing.
        // Method: link that name to a recording naming a real ring, ask again, and open the ring.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        let ring_name = fixture.with_retained_ring();
        std::os::unix::fs::symlink(&fixture.root, fixture.deletion()).unwrap();

        let refusal = delete(&fixture.root);

        assert!(refusal.is_err());
        assert!(ring_exists(&ring_name));
        assert!(fixture.root.join("identity").exists());
        older_rings::unlink(&ring_name).unwrap();
    }

    #[test]
    fn releases_the_rings_an_older_recording_kept() {
        // Goal: a deleted recording leaves none of its rings holding memory until the Mac restarts.
        // Method: name a real retained ring in an older root's run list, delete the root, and try
        // to open the ring.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        let ring_name = fixture.with_retained_ring();

        assert!(delete(&fixture.root).unwrap());

        assert!(!ring_exists(&ring_name));
    }

    #[test]
    fn deletes_an_older_recording_whose_rings_are_gone() {
        // Goal: a restart of the Mac, which removes every ring, does not stop the deletion.
        // Method: name a ring that does not exist in the run list.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        fixture.with_run_list_naming(&format!("/fdg{}", std::process::id()));

        assert!(delete(&fixture.root).unwrap());
        assert!(!fixture.root.exists());
    }

    #[test]
    fn deletes_an_older_recording_whose_run_list_cannot_be_read() {
        // Goal: a damaged run list never keeps a new recording from starting.
        // Method: put other text in the run list of an older root.
        let fixture = Fixture::with_identity(OLDER_IDENTITY);
        private::atomic_write(&fixture.root, "runs", b"not a run list").unwrap();

        assert!(delete(&fixture.root).unwrap());
        assert!(!fixture.root.exists());
    }
}
