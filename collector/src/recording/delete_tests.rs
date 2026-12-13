use super::*;
use crate::recording::{Identity, format, random_identity};
use std::os::unix::fs::symlink;

struct Fixture {
    old: PathBuf,
    files: PathBuf,
    now: ClockReading,
}

impl Fixture {
    fn new(protocol: u32) -> Self {
        let parent =
            scratch::directory().join(identity_text(random_identity().unwrap()).to_string());
        private::create_private_dir(&parent).unwrap();
        let old = parent.join("flightdeck.recording");
        private::create_private_dir(&old).unwrap();
        let identity = Identity([1, 2]);
        if protocol == 4 {
            format::create(&old, identity).unwrap();
        } else {
            let text = format!(
                "flightdeck-recording-1\n00000003\n00000003\n{}\n",
                identity_text(identity)
            );
            private::atomic_write(&old, "identity", text.as_bytes()).unwrap();
        }
        let mut now = age::fixture(&old);
        for name in tree::DIRECTORIES {
            if name != "retired" {
                private::create_private_dir(&old.join(name)).unwrap();
            }
        }
        now.continuous_ns += 3_600_000_000_000;
        for (name, kind) in [
            ("foreground", 1_u32),
            ("maintenance", 2),
            ("namespace-state", 0),
        ] {
            let mut bytes = vec![0; if kind == 0 { 256 } else { 4096 }];
            bytes[..8].copy_from_slice(if kind == 0 { b"FDNSP002" } else { b"FDTXN002" });
            bytes[8..12].copy_from_slice(&1_u32.to_be_bytes());
            bytes[12..16].copy_from_slice(&kind.to_be_bytes());
            bytes[16..24].copy_from_slice(&identity.0[0].to_be_bytes());
            bytes[24..32].copy_from_slice(&identity.0[1].to_be_bytes());
            private::atomic_write(&old, name, &bytes).unwrap();
        }
        private::atomic_write(&old.join("retention"), "period", b"60").unwrap();
        Self {
            old,
            files: parent.join("recording"),
            now,
        }
    }

    fn begin(&self) -> Upgrade {
        Upgrade::begin(&self.old, &self.files).unwrap()
    }

    fn interrupt(&self, step: Step) -> PathBuf {
        let mut upgrade = self.begin();
        let target = upgrade.target(upgrade.source.unwrap());
        let result = upgrade.check_with(&self.now, |at| {
            if at == step {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(
            result.unwrap_err().kind(),
            io::ErrorKind::Interrupted,
            "{step:?}"
        );
        target
    }
}

#[test]
fn the_effective_setting_governs_both_protocols_across_restarts() {
    // At one hour only the short period has elapsed. Reverse the conflict for each writer.
    for protocol in [3, 4] {
        for (older, current, expired) in [("60", "86400", false), ("86400", "60", true)] {
            let fixture = Fixture::new(protocol);
            private::atomic_write(&fixture.old.join("retention"), "period", older.as_bytes())
                .unwrap();
            private::create_private_dir(&fixture.files).unwrap();
            private::atomic_write(&fixture.files, "period", current.as_bytes()).unwrap();
            private::atomic_write(&fixture.old.join("retention"), "reserve", &vec![0; 1 << 20])
                .unwrap();
            fixture.begin();

            assert_eq!(fixture.begin().check(&fixture.now).unwrap(), expired);
            assert_eq!(fixture.old.exists(), !expired);
            assert_eq!(
                fs::read_to_string(fixture.files.join("period")).unwrap(),
                current
            );
        }
    }
}

#[test]
fn interruption_at_each_boundary_recovers_only_the_expired_copy() {
    // Interrupt each boundary of retirement, then reopen twice.
    for step in [
        Step::Verified,
        Step::Recorded,
        Step::Renamed,
        Step::Detached,
        Step::Sealed,
        Step::Directory("retention"),
        Step::Directory("data"),
        Step::Directory("recovery-data"),
        Step::Control("foreground"),
        Step::Control("maintenance"),
        Step::Control("namespace-state"),
        Step::Contents,
        Step::Identity,
        Step::Removed,
        Step::Finished,
    ] {
        let fixture = Fixture::new(4);
        let target = fixture.interrupt(step);

        assert_eq!(
            fixture.old.exists(),
            matches!(step, Step::Verified | Step::Recorded)
        );
        for _restart in 0..2 {
            assert!(fixture.begin().check(&fixture.now).unwrap());
            assert!(!fixture.old.exists());
            assert!(!target.exists());
            assert!(!fixture.files.join(RECEIPT).exists());
            assert_eq!(fs::read(fixture.files.join("period")).unwrap(), b"60");
        }
    }
}

#[test]
fn a_process_using_either_protocol_keeps_the_recording() {
    // Acquire every real role lock, both before migration and at each name.
    for name in LOCKS {
        let fixture = Fixture::new(4);
        let mut upgrade = fixture.begin();
        let lock = private::FileLock::try_lock(&fixture.old.join(name)).unwrap();
        assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
        assert!(upgrade.check(&fixture.now).is_err());
        assert!(fixture.old.join("data").exists());
        drop(lock);
        let target = fixture.interrupt(Step::Renamed);
        let _lock = private::FileLock::try_lock(&target.join(name)).unwrap();

        assert!(fixture.begin().check(&fixture.now).is_err());
        assert!(target.join("data").exists());
    }
}

#[test]
fn an_unrelated_deleting_sibling_or_a_link_is_never_adopted() {
    // Leave an unclaimed sibling where the previous deletion code looked for work.
    let fixture = Fixture::new(4);
    let sibling = fixture.old.with_extension("deleting");
    private::create_private_dir(&sibling).unwrap();
    private::atomic_write(&sibling, "saved", b"saved").unwrap();

    assert!(fixture.begin().check(&fixture.now).is_err());
    assert_eq!(fs::read(sibling.join("saved")).unwrap(), b"saved");
    let other = Fixture::new(4);
    symlink(&sibling, other.old.with_extension("deleting")).unwrap();
    assert!(other.begin().check(&other.now).is_err());
    assert!(other.old.exists());
    assert!(sibling.join("saved").exists());
}

#[test]
fn a_copied_identity_cannot_replace_the_directory_named_by_the_receipt() {
    // Replace the detached directory with a copy carrying identical identity bytes.
    let fixture = Fixture::new(4);
    let target = fixture.interrupt(Step::Detached);
    let other = Fixture::new(4);
    let saved = target.with_extension("original");
    fs::rename(&target, &saved).unwrap();
    fs::rename(&other.old, &target).unwrap();

    assert!(fixture.begin().check(&fixture.now).is_err());
    assert!(target.join("data").exists());
    assert!(saved.join("data").exists());
}

#[test]
fn a_damaged_receipt_preserves_the_detached_directory() {
    // A corrupted receipt grants no authority, even when the target still matches.
    let fixture = Fixture::new(4);
    let target = fixture.interrupt(Step::Detached);
    private::atomic_write(&fixture.files, RECEIPT, b"broken").unwrap();

    assert!(fixture.begin().check(&fixture.now).is_err());
    assert!(target.join("data").exists());
}

#[test]
fn a_period_change_during_verification_cancels_the_rename() {
    // Save a longer period after the old one was evaluated, before committing to removal.
    let fixture = Fixture::new(4);
    let result = fixture.begin().check_with(&fixture.now, |at| {
        if at == Step::Verified {
            private::atomic_write(&fixture.files, "period", b"86400")?;
        }
        Ok(())
    });
    assert!(result.is_err());
    let mut upgrade = fixture.begin();
    assert!(!upgrade.check(&fixture.now).unwrap());
    assert!(fixture.old.exists());
    private::atomic_write(&fixture.files, "period", b"60").unwrap();
    assert!(upgrade.check(&fixture.now).unwrap());
}

#[test]
fn malformed_controls_and_unknown_objects_preserve_every_reading() {
    // Corrupt each control or put an unexpected object among otherwise expired data.
    for name in [
        "foreground",
        "maintenance",
        "namespace-state",
        "runs",
        "unrelated",
    ] {
        let fixture = Fixture::new(4);
        let mut upgrade = fixture.begin();
        private::atomic_write(&fixture.old, name, b"broken").unwrap();

        assert!(upgrade.check(&fixture.now).is_err());
        assert!(fixture.old.join("data").exists());
    }
}

#[test]
fn links_out_of_the_recording_preserve_both_ends() {
    // Link a proof outside its tree, then put a symbolic link inside a second recording.
    let fixture = Fixture::new(4);
    let proof = fixture
        .old
        .join("data/00000000000000000000000000000003/ready/metadata");
    let link = fixture.old.with_extension("link");
    fs::hard_link(&proof, &link).unwrap();
    assert!(fixture.begin().check(&fixture.now).is_err());
    assert!(proof.exists());
    let other = Fixture::new(4);
    symlink(&link, other.old.join("data/link")).unwrap();
    assert!(other.begin().check(&other.now).is_err());
    assert!(other.old.exists());
    assert!(link.exists());
}

#[test]
fn the_files_writer_must_release_an_implicit_policy_before_migration() {
    // Open the destination with the real writer. Its implicit day must survive contention.
    let fixture = Fixture::new(4);
    let writer = recording_files::lifecycle::Recording::open(&fixture.files).unwrap();

    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    assert!(!fixture.files.join("period").exists());
    drop(writer);
    fixture.begin();
    assert_eq!(fs::read(fixture.files.join("period")).unwrap(), b"60");
}

#[test]
fn an_unregistered_recording_cannot_shorten_the_other_recording() {
    // A parseable identifier does not establish a supported writer.
    let fixture = Fixture::new(4);
    private::atomic_write(
        &fixture.old,
        "identity",
        b"00000000000000010000000000000002\n",
    )
    .unwrap();

    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    assert!(!fixture.files.exists());
}

#[test]
fn interrupted_rename_rechecks_age_and_writer_state() {
    // An ordinary detached directory may have been used again before retirement was sealed.
    let fixture = Fixture::new(4);
    let target = fixture.interrupt(Step::Renamed);
    private::atomic_write(&fixture.files, "period", b"86400").unwrap();

    assert!(fixture.begin().check(&fixture.now).is_err());
    assert!(target.join("identity").exists());
    private::atomic_write(&fixture.files, "period", b"60").unwrap();
    private::create_private_dir(&target.join("data/00000000000000000000000000000007")).unwrap();
    assert!(fixture.begin().check(&fixture.now).is_err());
    assert!(target.join("data").exists());
}

#[test]
fn swapping_a_link_for_the_detached_directory_never_reaches_another_recording() {
    // Substitute another recording before the first destructive step.
    let fixture = Fixture::new(4);
    let other = Fixture::new(4);
    let mut upgrade = fixture.begin();
    let target = upgrade.target(upgrade.source.unwrap());
    let saved = target.with_extension("other");

    let result = upgrade.check_with(&fixture.now, |at| {
        if at == Step::Detached {
            fs::rename(&target, &saved)?;
            symlink(&other.old, &target)?;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert!(other.old.join("data").exists());
    assert!(saved.join("identity").exists());
}

#[test]
fn unrelated_table_and_boot_names_prevent_removal() {
    // Familiar extensions and prefixes grant no authority over an unrelated file.
    for (directory, name) in [
        (
            "data/00000000000000000000000000000003/ready",
            "other.parquet",
        ),
        ("retention", "boot-other"),
    ] {
        let fixture = Fixture::new(4);
        let path = fixture.old.join(directory);
        private::atomic_write(&path, name, b"saved").unwrap();
        assert!(fixture.begin().check(&fixture.now).is_err());
        assert_eq!(fs::read(path.join(name)).unwrap(), b"saved");
    }
}

#[test]
fn retired_runs_and_deep_catalogs_still_expire() {
    // The prior writer saves one retirement receipt per finished run and splits dense catalogs.
    let fixture = Fixture::new(4);
    let retired = fixture.old.join("retired");
    private::create_private_dir(&retired).unwrap();
    let receipt = format!(
        "flightdeck-retired-1\n{} {} {} 1 /fd.test\n",
        identity_text(Identity([1, 2])),
        identity_text(Identity([3, 4])),
        identity_text(Identity([5, 6]))
    );
    private::atomic_write(&retired, "fd.test", receipt.as_bytes()).unwrap();
    let mut branch = fixture.old.join("ordinary");
    private::create_private_dir(&branch).unwrap();
    for _level in 0..10 {
        branch.push("0");
        private::create_private_dir(&branch).unwrap();
    }
    fs::hard_link(
        fixture
            .old
            .join("data/00000000000000000000000000000003/ready/metadata"),
        branch.join(
            "00000000000000000000000000000001000000000000000000000000000000020000000000000001.seal",
        ),
    )
    .unwrap();

    assert!(fixture.begin().check(&fixture.now).unwrap());
    assert!(!fixture.old.exists());
}

#[test]
fn a_new_child_at_a_known_path_never_inherits_retirement() {
    // Replace data under an unchanged root, then add a valid-looking table after a crash.
    let fixture = Fixture::new(4);
    let mut upgrade = fixture.begin();
    let target = upgrade.target(upgrade.source.unwrap());
    let saved = target.with_extension("prior");
    let other = Fixture::new(4);

    let result = upgrade.check_with(&fixture.now, |at| {
        if at == Step::Sealed {
            fs::rename(target.join("data"), &saved)?;
            fs::rename(other.old.join("data"), target.join("data"))?;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert!(target.join("data").exists());

    let fixture = Fixture::new(4);
    let target = fixture.interrupt(Step::Sealed);
    let ready = target.join("data/00000000000000000000000000000003/ready");
    private::atomic_write(&ready, "ticks.parquet", b"saved").unwrap();
    assert!(fixture.begin().check(&fixture.now).is_err());
    assert_eq!(fs::read(ready.join("ticks.parquet")).unwrap(), b"saved");
}

#[test]
fn mixed_protocols_cannot_supply_a_retention_setting() {
    // Lower the reader version only. Neither released bootstrap accepts that pairing.
    let fixture = Fixture::new(4);
    let text = fs::read_to_string(fixture.old.join("identity")).unwrap();
    let mixed = text.replacen("00000004", "00000003", 1);
    private::atomic_write(&fixture.old, "identity", mixed.as_bytes()).unwrap();

    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    assert!(!fixture.files.exists());
}

#[test]
fn an_interrupted_bootstrap_can_still_be_completed_by_the_previous_writer() {
    // Bootstrap inventory excludes the files writer lock and the persister lock.
    let fixture = Fixture::new(4);
    private::atomic_write(&fixture.old, "bootstrap", b"unfinished").unwrap();
    let _registration =
        private::FileLock::try_lock(&fixture.old.join("registration.lock")).unwrap();

    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    assert!(!fixture.old.join("lock").exists());
    assert!(!fixture.old.join("persister.lock").exists());
    assert!(!fixture.files.exists());
}

#[test]
fn the_handoff_will_not_rebase_existing_history_on_a_damaged_files_clock() {
    // Deleting by a fallback wall clock could expire recent minutes after a wall correction.
    let fixture = Fixture::new(4);
    fixture.begin();
    fs::remove_file(fixture.files.join("clock")).unwrap();
    let day = fixture.files.join("2026-01-01");
    private::create_private_dir(&day).unwrap();
    private::atomic_write(&day, "saved", b"saved").unwrap();
    let files = Directory::open(&fixture.files).unwrap();

    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    recording_files::retention::Clock::started_at(&fixture.now)
        .write(&files)
        .unwrap();
    let mut upgrade = fixture.begin();
    let path = fixture.files.join("clock");
    let mut bytes = fs::read(&path).unwrap();
    bytes[8] ^= 1;
    fs::write(&path, bytes).unwrap();
    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    assert!(upgrade.check(&fixture.now).is_err());
    assert_eq!(fs::read(day.join("saved")).unwrap(), b"saved");
    assert!(fixture.old.join("identity").exists());
}

#[test]
fn a_missing_retention_directory_cannot_turn_a_week_into_a_day() {
    // Restore the missing directory and retry. The refused start must not leave a default.
    let fixture = Fixture::new(4);
    let retention = fixture.old.join("retention");
    private::atomic_write(&retention, "period", b"604800").unwrap();
    let backup = fixture.old.with_extension("backup");
    fs::rename(&retention, &backup).unwrap();

    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    assert!(!fixture.files.exists());
    fs::rename(backup, retention).unwrap();
    fixture.begin();
    assert_eq!(fs::read(fixture.files.join("period")).unwrap(), b"604800");
}

#[test]
fn the_first_open_part_can_recover_before_the_first_seal() {
    // Simulate the appender winning the race with cleanup and a stop before the first seal.
    let fixture = Fixture::new(4);
    let mut launch = fixture.begin();
    let open = fixture.files.join("open");
    private::create_private_dir(&open).unwrap();
    private::atomic_write(&open, "first.open", b"unsealed").unwrap();
    let mut young = fixture.now;
    young.continuous_ns = 6_000_000_000;

    assert!(!launch.check(&young).unwrap());
    assert!(!fixture.begin().check(&young).unwrap());
    assert_eq!(fs::read(open.join("first.open")).unwrap(), b"unsealed");
}

#[test]
fn a_pending_retirement_checks_both_files_controls_before_collection() {
    // Without an active legacy root, the pending receipt still requires a valid clock and period.
    let fixture = Fixture::new(4);
    let target = fixture.interrupt(Step::Renamed);
    let period = fixture.files.join("period");
    fs::remove_file(&period).unwrap();

    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    private::atomic_write(&fixture.files, "period", b"60").unwrap();
    private::atomic_write(&fixture.files, "clock", b"bad").unwrap();
    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    assert!(target.join("identity").exists());
}

#[test]
fn a_receipt_before_rename_prevents_reimport_of_a_lost_policy() {
    // When the previous attempt reached publication, the destination setting must still exist.
    let fixture = Fixture::new(4);
    fixture.begin();
    private::atomic_write(&fixture.files, "period", b"600").unwrap();
    fixture.interrupt(Step::Recorded);
    fs::remove_file(fixture.files.join("period")).unwrap();

    assert!(Upgrade::begin(&fixture.old, &fixture.files).is_err());
    assert!(!fixture.files.join("period").exists());
    assert!(fixture.old.join("identity").exists());
}

#[test]
fn a_replacement_files_directory_cannot_shorten_the_original_policy() {
    // Give the replacement a valid clock and a shorter saved period after handoff.
    let fixture = Fixture::new(4);
    fixture.begin();
    private::atomic_write(&fixture.files, "period", b"86400").unwrap();
    let mut launch = fixture.begin();
    let other = Fixture::new(4);
    other.begin();
    let saved = fixture.files.with_extension("prior");
    fs::rename(&fixture.files, &saved).unwrap();
    fs::rename(&other.files, &fixture.files).unwrap();

    assert!(launch.check(&fixture.now).is_err());
    assert!(fixture.old.join("identity").exists());
    assert_eq!(fs::read(saved.join("period")).unwrap(), b"86400");
}
