use super::*;
use crate::recording::{Identity, format, private, read_identity};
use std::fs;
use std::path::PathBuf;

const TRANSACTION: &str = "00000000000000000000000000000003";
const BOOT: &str = "00000000000000000000000000000002";
const SECOND: u64 = 1_000_000_000;
const STAMP: u64 = 1_000 * SECOND;
const CONTINUOUS: u64 = 5 * SECOND;

/// One publication at 1000 seconds on the retention clock. Only the prior
/// writer's migration metadata is needed, never the Parquet tables.
pub(crate) fn install(root: &Path) -> ClockReading {
    let run = root.join("data").join(TRANSACTION);
    let hour = root.join("retention/order/0");
    for name in [
        "data",
        "recovery-data",
        "retention",
        "retention/order",
        "retention/order/0",
    ] {
        private::create_private_dir(&root.join(name)).unwrap();
    }
    private::create_private_dir(&run).unwrap();
    let ready = run.join("ready");
    private::create_private_dir(&ready).unwrap();
    let mut clock = b"FDRETCK1".to_vec();
    for word in [STAMP, 0, 2, CONTINUOUS, STAMP] {
        clock.extend(word.to_be_bytes());
    }
    let retention = root.join("retention");
    private::atomic_write(&retention, "clock", &clock).unwrap();
    let mut boot = b"FDRETBT1".to_vec();
    boot.extend((STAMP - CONTINUOUS).to_be_bytes());
    boot.extend(0_u64.to_be_bytes());
    private::atomic_write(&retention, &format!("boot-{BOOT}"), &boot).unwrap();
    let bytes = proof(
        read_identity(root).unwrap(),
        format::migration_protocol(root).unwrap(),
    );
    private::atomic_write(&ready, "metadata", &bytes).unwrap();
    fs::hard_link(
        ready.join("metadata"),
        hour.join(format!("{STAMP}-{TRANSACTION}-ready")),
    )
    .unwrap();

    ClockReading {
        boot: 2,
        continuous_ns: CONTINUOUS,
        wall_ns: STAMP,
    }
}

fn proof(recording: Identity, writer: u32) -> Vec<u8> {
    let mut bytes = vec![0; 512];
    bytes[..8].copy_from_slice(b"FDCAN002");
    for offset in [8, 12, 80, 184] {
        bytes[offset..offset + 4].copy_from_slice(&1_u32.to_be_bytes());
    }
    let identities = [recording.0[0], recording.0[1], 0, 1, 0, 2];
    for (index, word) in identities.into_iter().enumerate() {
        let start = 16 + index * 8;
        bytes[start..start + 8].copy_from_slice(&word.to_be_bytes());
    }
    for (offset, word) in [
        (72, 3_u64),
        (96, 3),
        (104, 1),
        (112, 1),
        (120, 1),
        (128, 2),
        (136, 1),
        (144, 1),
    ] {
        bytes[offset..offset + 8].copy_from_slice(&word.to_be_bytes());
    }
    bytes.extend(b"FDSEAL01");
    for word in [1_u64, u64::from(writer - 1)]
        .into_iter()
        .chain(identities)
        .chain([1, 1, 2, 1, 1, 0, 0, 0])
    {
        bytes.extend(word.to_le_bytes());
    }
    for time in [STAMP, CONTINUOUS, CONTINUOUS] {
        for word in [1, time, time] {
            bytes.extend(word.to_le_bytes());
        }
    }
    let path = format!("data/{TRANSACTION}/ready");
    bytes.extend(u64::try_from(path.len()).unwrap().to_le_bytes());
    bytes.extend(path.as_bytes());
    bytes.extend(10_u64.to_le_bytes());
    for name in &TABLES[..10] {
        bytes.extend(crate::u64_from_usize(name.len()).to_le_bytes());
        bytes.extend(name.as_bytes());
        bytes.extend(1_u64.to_le_bytes());
    }
    bytes.extend(0_u64.to_le_bytes());
    if writer == 4 {
        bytes.extend([0; 80]);
    }
    let length = u32::try_from(bytes.len() - 512).unwrap();
    bytes[188..192].copy_from_slice(&length.to_be_bytes());

    bytes
}

fn recording(name: &str) -> (PathBuf, ClockReading) {
    let root = scratch::directory().join(format!("legacy-{name}"));
    private::create_private_dir(&root).unwrap();
    format::create(&root, Identity([8, 9])).unwrap();
    let mut now = fixture(&root);
    now.continuous_ns += 3600 * SECOND;
    (root, now)
}

#[test]
fn the_effective_period_controls_expiry_on_the_recordings_clock() {
    // The chosen period decides expiry. Age by an hour on continuous time alone.
    let (root, now) = recording("period");
    let minute = RetentionPeriod::from_seconds(60).unwrap();

    assert!(expired(&root, minute, &now).unwrap());
    assert!(!expired(&root, RetentionPeriod::DEFAULT, &now).unwrap());
}

#[test]
fn a_newer_unindexed_publication_prevents_expiry() {
    // A gap in the order must prevent expiry. Add a second transaction off the index.
    let (root, now) = recording("unindexed");
    let run = root.join("data/00000000000000000000000000000004");
    private::create_private_dir(&run).unwrap();
    private::create_private_dir(&run.join("ready")).unwrap();
    private::atomic_write(&run.join("ready"), "metadata", b"pending").unwrap();

    assert!(expired(&root, RetentionPeriod::from_seconds(60).unwrap(), &now).is_err());
}

#[test]
fn the_older_writer_saved_no_checksum_words() {
    // Exercise the preceding format with a writer-3 seal and its own identity requirements.
    let root = scratch::directory().join("older");
    private::create_private_dir(&root).unwrap();
    let identity =
        b"flightdeck-recording-1\n00000003\n00000003\n00000000000000080000000000000009\n";
    private::atomic_write(&root, "identity", identity).unwrap();
    let mut now = fixture(&root);
    now.continuous_ns += 3600 * SECOND;

    assert!(expired(&root, RetentionPeriod::from_seconds(60).unwrap(), &now).unwrap());
}

#[test]
fn a_reader_keeps_the_last_minute_of_grace() {
    // Keep an old reader safe by checking the exact removal boundary and its next nanosecond.
    let (root, mut now) = recording("grace");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    now.continuous_ns = CONTINUOUS + 120 * SECOND;
    now.wall_ns = u64::MAX;

    assert!(!expired(&root, minute, &now).unwrap());
    now.continuous_ns += 1;
    assert!(expired(&root, minute, &now).unwrap());
}

#[test]
fn reboot_requires_both_elapsed_wall_time_and_current_uptime() {
    // Change the boot and move the wall clock backwards, then forwards.
    let (root, mut now) = recording("reboot");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    now.boot += 1;
    now.wall_ns -= 1;

    assert!(expired(&root, minute, &now).is_err());
    now.wall_ns = STAMP + 3600 * SECOND;
    assert!(expired(&root, minute, &now).unwrap());
    now.wall_ns = STAMP;
    now.continuous_ns = SECOND;
    let path = root.join("retention/clock");
    let mut bytes = fs::read(&path).unwrap();
    bytes[43] ^= 0x80;
    fs::write(path, bytes).unwrap();
    assert!(!expired(&root, minute, &now).unwrap());
}

#[test]
fn an_unverified_clock_cannot_age_the_recording() {
    // Break the boot offset agreement, then remove the clock. Neither can prove age.
    let (root, now) = recording("clock");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let path = root.join("retention/clock");
    let mut bytes = fs::read(&path).unwrap();
    bytes[8..16].copy_from_slice(&(STAMP + SECOND).to_be_bytes());
    fs::write(&path, bytes).unwrap();

    assert!(expired(&root, minute, &now).is_err());
    fs::remove_file(path).unwrap();
    assert!(expired(&root, minute, &now).is_err());
}

#[test]
fn the_order_must_link_the_actual_seal_and_match_its_time() {
    // Rename the index entry to claim an older time, then replace the exact link with a copy.
    let (root, now) = recording("link");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let order = root.join("retention/order/0");
    let linked = order.join(format!("{STAMP}-{TRANSACTION}-ready"));
    let renamed = order.join(format!("{}-{TRANSACTION}-ready", STAMP - SECOND));
    fs::rename(&linked, &renamed).unwrap();

    assert!(expired(&root, minute, &now).is_err());
    fs::copy(&renamed, &linked).unwrap();
    fs::remove_file(&renamed).unwrap();
    assert!(expired(&root, minute, &now).is_err());
}

#[test]
fn a_damaged_seal_is_ambiguous_even_with_an_intact_order() {
    // A linked seal still needs internal agreement. Damage each critical field in isolation.
    let (root, now) = recording("proof");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let path = root.join("data").join(TRANSACTION).join("ready/metadata");
    let original = fs::read(&path).unwrap();

    for at in [
        0,
        16,
        64,
        88,
        188,
        512,
        512 + 16,
        512 + 24,
        512 + 40,
        512 + 56,
        512 + 96,
        original.len() - 1,
        512 + 160,
        512 + 176,
        512 + 216,
        512 + 216 + 43,
    ] {
        let mut bytes = original.clone();
        bytes[at] ^= 1;
        fs::write(&path, &bytes).unwrap();

        assert!(expired(&root, minute, &now).is_err(), "offset {at}");
    }
}

#[test]
fn an_unverifiable_terminal_holds_the_recording() {
    // A renamed order link alone must never age an event with no sample clock.
    let (root, now) = recording("events");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let transaction = "00000000000000000000000000000004";
    let run = root.join("recovery-data").join(transaction);
    let ready = run.join("ready");
    let order = root.join("retention/order/1");
    for path in [&run, &ready, &order] {
        private::create_private_dir(path).unwrap();
    }
    let mut bytes = proof(read_identity(&root).unwrap(), 4);
    bytes.truncate(512);
    for offset in [12, 80, 184] {
        bytes[offset..offset + 4].copy_from_slice(&2_u32.to_be_bytes());
    }
    bytes[104..136].fill(0);
    for (offset, value) in [(72, 4_u64), (96, 4), (136, 1), (144, 2)] {
        bytes[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
    }
    bytes[188..192].copy_from_slice(&152_u32.to_be_bytes());
    bytes.extend(b"FDEVENT1");
    for value in [2_u64, 8, 9, 0, 1, 0, 2, 1, 2, 1, 0, 0, 0, 0, 1, 1, 2, 1] {
        bytes.extend(value.to_le_bytes());
    }
    private::atomic_write(&ready, "metadata", &bytes).unwrap();
    fs::hard_link(
        ready.join("metadata"),
        order.join(format!("4599000000000-{transaction}-ready")),
    )
    .unwrap();

    assert!(expired(&root, minute, &now).is_err());
    fs::rename(
        order.join(format!("4599000000000-{transaction}-ready")),
        order.join(format!("4099000000000-{transaction}-ready")),
    )
    .unwrap();
    assert!(expired(&root, minute, &now).is_err());
}

#[test]
fn subsecond_clock_skew_can_only_delay_expiry() {
    // The first window and the first clock save in the 0.3.54 trial differed by 689917 ns.
    let (root, mut now) = recording("skew");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let path = root.join("retention/clock");
    let mut bytes = fs::read(&path).unwrap();
    bytes[8..16].copy_from_slice(&(STAMP - 689_917).to_be_bytes());
    fs::write(&path, bytes).unwrap();
    now.continuous_ns = CONTINUOUS + 120 * SECOND + 689_917;

    assert!(!expired(&root, minute, &now).unwrap());
    now.continuous_ns += 1;
    assert!(expired(&root, minute, &now).unwrap());
}

#[test]
fn the_clock_cannot_predate_a_second_open_boot() {
    // Change the clock's boot while the publication's own boot is still open.
    let (root, mut now) = recording("stale-boot");
    let retention = root.join("retention");
    let path = retention.join("clock");
    let mut bytes = fs::read(&path).unwrap();
    bytes[31] = 3;
    fs::write(path, bytes).unwrap();
    fs::copy(
        retention.join(format!("boot-{BOOT}")),
        retention.join("boot-00000000000000000000000000000003"),
    )
    .unwrap();
    now.wall_ns += 3600 * SECOND;
    let minute = RetentionPeriod::from_seconds(60).unwrap();

    assert!(expired(&root, minute, &now).is_err());
}
