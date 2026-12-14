use super::*;
use crate::recording::{Identity, format, private, read_identity};
use std::fs;
use std::path::PathBuf;

const TRANSACTION: &str = "00000000000000000000000000000003";
const BOOT: &str = "00000000000000000000000000000002";
const SECOND: u64 = 1_000_000_000;
const STAMP: u64 = 1_000 * SECOND;
const CONTINUOUS: u64 = 5 * SECOND;

/// One ordinary publication of the fixture's boot, as the 0.3.54 writer sealed it.
#[derive(Clone, Copy)]
struct Publication {
    transaction: u64,
    run: u64,
    window: u64,
    // Its canonical origin and its end, the range its ticks cover.
    publications: [u64; 2],
    // The publication before it in its run, as its transaction, canonical origin and window.
    predecessor: Option<[u64; 3]>,
    // How much later than the fixture's own publication it was sealed.
    later_seconds: u64,
}

const FIRST: Publication = Publication {
    transaction: 3,
    run: 1,
    window: 1,
    publications: [1, 2],
    predecessor: None,
    later_seconds: 0,
};

/// One publication at 1000 seconds on the retention clock. Only the prior
/// writer's migration metadata is needed, never the Parquet tables.
pub(crate) fn install(root: &Path) -> ClockReading {
    for name in [
        "data",
        "recovery-data",
        "retention",
        "retention/order",
        "retention/order/0",
    ] {
        private::create_private_dir(&root.join(name)).unwrap();
    }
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
    add_publication(root, &FIRST);

    ClockReading {
        boot: 2,
        continuous_ns: CONTINUOUS,
        wall_ns: STAMP,
    }
}

/// Seals `publication` and links it from the order at its stamp.
fn add_publication(root: &Path, publication: &Publication) {
    let name = format!("{:032x}", publication.transaction);
    let ready = root.join("data").join(&name).join("ready");
    let stamp = STAMP + publication.later_seconds * SECOND;
    let hour = root.join(format!("retention/order/{}", stamp / (3600 * SECOND)));
    for path in [ready.parent().unwrap(), &ready, &hour] {
        if !path.exists() {
            private::create_private_dir(path).unwrap();
        }
    }
    let bytes = proof(
        read_identity(root).unwrap(),
        format::migration_protocol(root).unwrap(),
        publication,
    );
    private::atomic_write(&ready, "metadata", &bytes).unwrap();
    fs::hard_link(
        ready.join("metadata"),
        hour.join(format!("{stamp}-{name}-ready")),
    )
    .unwrap();
}

/// The seal of `publication`, written field by field as the 0.3.54 canonical,
/// loss and window manifest encoders lay it out, with no loss and no event.
fn proof(recording: Identity, writer: u32, publication: &Publication) -> Vec<u8> {
    let [first, end] = publication.publications;
    let mut bytes = vec![0; 512];
    bytes[..8].copy_from_slice(b"FDCAN002");
    bytes[256..264].copy_from_slice(b"FDLoss02");
    for offset in [8, 12, 80, 176, 184, 192, 208, 264] {
        bytes[offset..offset + 4].copy_from_slice(&1_u32.to_be_bytes());
    }
    // A ready manifest is the endpoint evidence.
    bytes[168..172].copy_from_slice(&4_u32.to_be_bytes());
    let identities = [recording.0[0], recording.0[1], 0, publication.run, 0, 2];
    for (index, word) in identities.into_iter().enumerate() {
        let start = 16 + index * 8;
        bytes[start..start + 8].copy_from_slice(&word.to_be_bytes());
    }
    let mut words = vec![
        (72, publication.transaction),
        (96, publication.transaction),
        (104, publication.window),
        (112, first),
        (120, first),
        (128, end),
        (136, 1),
        (144, 1),
        // The source timing and binding a terminal copies from its predecessor.
        (160, 6),
        (200, CONTINUOUS),
        (232, 1),
        (240, 1),
        (248, 1),
        // The loss ranges: nothing inherited and nothing lost.
        (304, first),
        (312, first),
        (320, 1),
        (328, 1),
        (352, end),
        (360, 1),
    ];
    if let Some([transaction, origin, window]) = publication.predecessor {
        words.extend([(280, transaction), (288, 1), (296, origin), (424, window)]);
        bytes[432..436].copy_from_slice(&1_u32.to_be_bytes());
    }
    for (offset, word) in words {
        bytes[offset..offset + 8].copy_from_slice(&word.to_be_bytes());
    }
    bytes[216..232].copy_from_slice(&[7; 16]);
    proof_manifest(&mut bytes, writer, identities, publication);
    let length = u32::try_from(bytes.len() - 512).unwrap();
    bytes[188..192].copy_from_slice(&length.to_be_bytes());

    bytes
}

/// Appends the window manifest of `publication` after its canonical prefix.
fn proof_manifest(
    bytes: &mut Vec<u8>,
    writer: u32,
    identities: [u64; 6],
    publication: &Publication,
) {
    let [first, end] = publication.publications;
    let continuous = CONTINUOUS + publication.later_seconds * SECOND;
    bytes.extend(b"FDSEAL01");
    for word in [1_u64, u64::from(writer - 1)]
        .into_iter()
        .chain(identities)
        .chain([publication.window, first, end, 1, 1, 0, 0, 0])
    {
        bytes.extend(word.to_le_bytes());
    }
    let wall = STAMP + publication.later_seconds * SECOND;
    for time in [wall, continuous, continuous] {
        for word in [1, time, time] {
            bytes.extend(word.to_le_bytes());
        }
    }
    let path = format!("data/{:032x}/ready", publication.transaction);
    bytes.extend(u64::try_from(path.len()).unwrap().to_le_bytes());
    bytes.extend(path.as_bytes());
    bytes.extend(10_u64.to_le_bytes());
    for name in &TABLES[..10] {
        let rows = match *name {
            "ticks" => end - first,
            "events" => 0,
            _ => 1,
        };
        bytes.extend(crate::u64_from_usize(name.len()).to_le_bytes());
        bytes.extend(name.as_bytes());
        bytes.extend(rows.to_le_bytes());
    }
    bytes.extend(0_u64.to_le_bytes());
    if writer == 4 {
        bytes.extend([0; 80]);
    }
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
fn a_fragment_or_loss_in_the_order_explains_why_history_stays() {
    // Replace the ready entry with each recovery name the older writer could index.
    let (root, now) = recording("recovery-order");
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let order = root.join("retention/order/0");
    let ready = order.join(format!("{STAMP}-{TRANSACTION}-ready"));
    for child in ["fragment-0", "fragment-1", "loss"] {
        let recovery = order.join(format!("{STAMP}-{TRANSACTION}-{child}"));
        fs::rename(&ready, &recovery).unwrap();
        assert_kept(expired(&root, minute, &now));
        fs::rename(recovery, &ready).unwrap();
    }
}

#[test]
fn a_present_source_origin_can_be_zero() {
    // The presence flag distinguishes a source starting at boot from an unknown origin.
    let (root, now, terminal) = terminal_recording("origin-zero", STAMP + SECOND);
    let ordinary = root.join("data").join(TRANSACTION).join("ready/metadata");
    for path in [ordinary, terminal] {
        let mut bytes = fs::read(&path).unwrap();
        bytes[200..208].fill(0);
        fs::write(path, bytes).unwrap();
    }
    let minute = RetentionPeriod::from_seconds(60).unwrap();

    assert!(expired(&root, minute, &now).unwrap());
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
    let mut bytes = proof(read_identity(&root).unwrap(), 4, &FIRST);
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

// One change to a clean terminal recording, given its root and its terminal metadata.
type Change = fn(&Path, &Path);

const TERMINAL: u64 = 5;
// The leaf the old writer made first for the fixture's run, one nibble deep.
const NODE: &str = "terminal/0";
const SECOND_PUBLICATION: Publication = Publication {
    transaction: 6,
    run: 1,
    window: 2,
    publications: [2, 4],
    predecessor: Some([3, 1, 1]),
    later_seconds: 60,
};
const OTHER_RUN: Publication = Publication {
    transaction: 7,
    run: 9,
    window: 1,
    publications: [1, 3],
    predecessor: None,
    later_seconds: 30,
};

/// The 0.3.54 terminal `transaction` that ends the run of `publication` with
/// no event, written field by field as that release's canonical, loss and
/// event recovery encoders lay it out.
fn terminal_bytes(recording: Identity, transaction: u64, publication: &Publication) -> Vec<u8> {
    let mut bytes = vec![0; 640];
    bytes[..8].copy_from_slice(b"FDCAN002");
    bytes[256..264].copy_from_slice(b"FDLoss02");
    for (offset, value) in [
        (8, 1_u32),
        (12, 2),
        (80, 2),
        (168, 3),
        (172, 1),
        (176, 1),
        (184, 2),
        (188, 128),
        (192, 1),
        (208, 1),
        (264, 1),
        (432, 1),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }
    for (offset, value) in terminal_words(recording, transaction, publication) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
    }
    bytes[216..232].copy_from_slice(&[7; 16]);
    bytes[512..520].copy_from_slice(b"FDEVENT1");
    let run = publication.run;
    for (index, value) in [2, recording.0[0], recording.0[1], 0, run, 0, 2, 1, 1]
        .into_iter()
        .chain([0, 0, 0, 0, 1, 0])
        .enumerate()
    {
        let start = 520 + index * 8;
        bytes[start..start + 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn terminal_words(
    recording: Identity,
    transaction: u64,
    publication: &Publication,
) -> [(usize, u64); 23] {
    let [origin, end] = publication.publications;
    [
        (16, recording.0[0]),
        (24, recording.0[1]),
        (40, publication.run),
        (56, 2),
        (72, transaction),
        (96, transaction),
        (136, 1),
        (144, 1),
        (160, 6),
        (200, CONTINUOUS),
        (232, 1),
        (240, 1),
        (248, 1),
        (280, publication.transaction),
        (288, 1),
        (296, origin),
        (304, end),
        (312, end),
        (320, 1),
        (328, 1),
        (352, end),
        (360, 1),
        (424, publication.window),
    ]
}

/// Installs terminal `transaction`, linked from the order at `stamp` and from
/// its seal in `node`, as 0.3.54 left it, and returns its metadata's path.
fn add_terminal(root: &Path, transaction: u64, bytes: &[u8], stamp: u64, node: &str) -> PathBuf {
    let name = format!("{transaction:032x}");
    let ready = root.join("recovery-data").join(&name).join("ready");
    let hour = root.join(format!("retention/order/{}", stamp / (3600 * SECOND)));
    for path in [ready.parent().unwrap(), &ready, &hour] {
        if !path.exists() {
            private::create_private_dir(path).unwrap();
        }
    }
    let mut directory = root.to_path_buf();
    for part in Path::new(node) {
        directory.push(part);
        if !directory.exists() {
            private::create_private_dir(&directory).unwrap();
        }
    }
    private::atomic_write(&ready, "metadata", bytes).unwrap();
    let metadata = ready.join("metadata");
    fs::hard_link(&metadata, hour.join(format!("{stamp}-{name}-ready"))).unwrap();
    fs::hard_link(&metadata, directory.join(seal_name(bytes))).unwrap();
    metadata
}

fn seal_name(bytes: &[u8]) -> String {
    let words =
        [32, 40, 48, 56].map(|at| u64::from_be_bytes(bytes[at..at + 8].try_into().unwrap()));
    format!(
        "{:016x}{:016x}{:016x}{:016x}.seal",
        words[0], words[1], words[2], words[3]
    )
}

fn terminal_recording(name: &str, stamp: u64) -> (PathBuf, ClockReading, PathBuf) {
    let (root, now) = recording(name);
    let bytes = terminal_bytes(read_identity(&root).unwrap(), TERMINAL, &FIRST);
    let metadata = add_terminal(&root, TERMINAL, &bytes, stamp, NODE);
    (root, now, metadata)
}

fn assert_kept(result: io::Result<bool>) {
    let error = result.unwrap_err();
    assert!(
        error.to_string().starts_with("Kept the prior recording"),
        "{error}"
    );
}

#[test]
fn an_empty_terminal_after_a_verified_publication_ages_from_its_later_stamp() {
    // The clean 0.3.54 end of a run must not hold the recording forever. Check the grace
    // boundary moves one second later with the terminal, so its stamp can only delay.
    let (root, mut now, _) = terminal_recording("terminal", STAMP + SECOND);
    let minute = RetentionPeriod::from_seconds(60).unwrap();

    assert!(expired(&root, minute, &now).unwrap());
    assert!(!expired(&root, RetentionPeriod::DEFAULT, &now).unwrap());
    now.continuous_ns = CONTINUOUS + 121 * SECOND;
    assert!(!expired(&root, minute, &now).unwrap());
    now.continuous_ns += 1;
    assert!(expired(&root, minute, &now).unwrap());
}

#[test]
fn a_terminal_stamp_never_ages_the_recording() {
    // Name the terminal later, which keeps a fresh recording, then earlier than its
    // predecessor, which no 0.3.54 writer did and so proves nothing.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let (root, now, _) = terminal_recording("terminal-later", STAMP + 3500 * SECOND);
    assert!(!expired(&root, minute, &now).unwrap());

    let (root, now, _) = terminal_recording("terminal-earlier", STAMP - SECOND);
    assert_kept(expired(&root, minute, &now));
}

#[test]
fn every_damaged_terminal_byte_keeps_the_recording() {
    // A terminal proves no data only when every byte is the one its predecessor implies.
    // Flip each bit in place, keeping the hard links, then shorten and extend the file.
    let (root, now, metadata) = terminal_recording("terminal-bytes", STAMP + SECOND);
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let original = fs::read(&metadata).unwrap();

    for at in 0..original.len() {
        for bit in 0..8 {
            let mut bytes = original.clone();
            bytes[at] ^= 1 << bit;
            fs::write(&metadata, &bytes).unwrap();
            assert_kept(expired(&root, minute, &now));
        }
    }
    fs::write(&metadata, &original[..original.len() - 8]).unwrap();
    assert_kept(expired(&root, minute, &now));
    let mut longer = original.clone();
    longer.extend([0; 24]);
    fs::write(&metadata, &longer).unwrap();
    assert_kept(expired(&root, minute, &now));
    fs::write(&metadata, &original).unwrap();
    assert!(expired(&root, minute, &now).unwrap());
}

#[test]
fn the_other_certified_terminal_tags_are_accepted() {
    // The old writer certified a terminal by a fixed source or a ready manifest, acquired
    // or abandoned. Check each pair ages, and that an active terminal does not.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    for (index, (evidence, lifecycle, expected)) in [
        (3_u32, 2_u32, true),
        (4, 1, true),
        (4, 2, true),
        (3, 0, false),
        (2, 1, false),
    ]
    .into_iter()
    .enumerate()
    {
        let (root, now) = recording(&format!("terminal-tags-{index}"));
        let mut bytes = terminal_bytes(read_identity(&root).unwrap(), TERMINAL, &FIRST);
        bytes[168..172].copy_from_slice(&evidence.to_be_bytes());
        bytes[172..176].copy_from_slice(&lifecycle.to_be_bytes());
        add_terminal(&root, TERMINAL, &bytes, STAMP + SECOND, NODE);
        if expected {
            assert!(expired(&root, minute, &now).unwrap());
        } else {
            assert_kept(expired(&root, minute, &now));
        }
    }
}

#[test]
fn unexpected_files_or_links_around_a_terminal_keep_the_recording() {
    // Each case adds or removes one file a clean terminal never has, on its own recording.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    for (name, change) in around_terminal_cases() {
        let (root, now, metadata) = terminal_recording(&format!("terminal-{name}"), STAMP + SECOND);
        change(&root, &metadata);
        assert_kept(expired(&root, minute, &now));
    }
}

fn around_terminal_cases() -> [(&'static str, Change); 7] {
    [
        ("ready", |_, metadata| {
            fs::write(metadata.with_file_name("events-0"), b"").unwrap();
        }),
        ("transaction", |_, metadata| {
            let run = metadata.parent().unwrap().parent().unwrap();
            private::create_private_dir(&run.join("fragment-0")).unwrap();
        }),
        ("extra-link", |root, metadata| {
            fs::hard_link(metadata, root.join("retired-terminal")).unwrap();
        }),
        ("copied-seal", |root, metadata| {
            let seal = root
                .join(NODE)
                .join(seal_name(&fs::read(metadata).unwrap()));
            fs::remove_file(&seal).unwrap();
            fs::copy(metadata, &seal).unwrap();
        }),
        ("missing-seal", |root, metadata| {
            let seal = root
                .join(NODE)
                .join(seal_name(&fs::read(metadata).unwrap()));
            fs::remove_file(seal).unwrap();
        }),
        ("missing-order", |root, _| {
            let order = root.join(format!(
                "retention/order/0/{}-{TERMINAL:032x}-ready",
                STAMP + SECOND
            ));
            fs::remove_file(order).unwrap();
        }),
        ("not-a-transaction", |root, _| {
            // APFS refuses a name that is not UTF-8, so a text name stands in for it.
            private::create_private_dir(&root.join("recovery-data/notes")).unwrap();
        }),
    ]
}

#[test]
fn the_seal_is_found_through_compressed_and_split_nodes() {
    // The old writer named a node by one or more nibbles and split a node as it filled.
    // Place the seal one nibble deep, compressed eight deep, and behind a split.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    for (index, node) in ["terminal/0", "terminal/00000000", "terminal/0/000/0"]
        .into_iter()
        .enumerate()
    {
        let (root, now) = recording(&format!("terminal-route-{index}"));
        let bytes = terminal_bytes(read_identity(&root).unwrap(), TERMINAL, &FIRST);
        add_terminal(&root, TERMINAL, &bytes, STAMP + SECOND, node);
        if index == 2 {
            // A sibling under the split node routes elsewhere and is never opened.
            private::create_private_dir(&root.join("terminal/0/000/1")).unwrap();
        }
        assert!(expired(&root, minute, &now).unwrap(), "{node}");
    }
}

#[test]
fn misrouted_ambiguous_or_malformed_routes_keep_the_recording() {
    // A seal outside its key's route, or a node the old grammar refuses, leaves the end
    // of the run unproven. Each case moves the seal or adds one entry on its route.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    for (index, (node, extra)) in [
        ("terminal", None),
        ("terminal/1", None),
        ("terminal/0", Some("terminal/00")),
        ("terminal/0", Some("terminal/0/1")),
        ("terminal/0", Some("terminal/A")),
        ("terminal/0", Some("terminal/0/0.seal")),
        // Another key's seal, misrouted into the leaf on this route.
        (
            "terminal/0",
            Some(
                "terminal/0/1111111111111111111111111111111111111111111111111111111111111111.seal",
            ),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (root, now) = recording(&format!("terminal-misrouted-{index}"));
        let bytes = terminal_bytes(read_identity(&root).unwrap(), TERMINAL, &FIRST);
        add_terminal(&root, TERMINAL, &bytes, STAMP + SECOND, node);
        if let Some(extra) = extra {
            private::create_private_dir(&root.join(extra)).unwrap();
        }
        assert_kept(expired(&root, minute, &now));
    }
}

#[test]
fn two_runs_each_ended_by_a_terminal_age_together() {
    // Two runs of one boot share a compressed node of 31 nibbles and split on the last.
    let (root, now) = recording("terminal-runs");
    let identity = read_identity(&root).unwrap();
    add_publication(&root, &OTHER_RUN);
    let node = format!("terminal/{}", "0".repeat(31));
    for (transaction, publication, stamp, leaf) in [
        (TERMINAL, &FIRST, STAMP + SECOND, "1"),
        (8, &OTHER_RUN, STAMP + 31 * SECOND, "9"),
    ] {
        let bytes = terminal_bytes(identity, transaction, publication);
        add_terminal(&root, transaction, &bytes, stamp, &format!("{node}/{leaf}"));
    }
    let minute = RetentionPeriod::from_seconds(60).unwrap();

    assert!(expired(&root, minute, &now).unwrap());
    fs::remove_dir_all(root.join(format!("{node}/9"))).unwrap();
    assert_kept(expired(&root, minute, &now));
}

#[test]
fn a_terminal_must_end_the_last_publication_of_its_run() {
    // With two publications in one run, a terminal ending the first is not the run's end.
    // Check both terminals, so neither result depends on the order the listing gives.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    for (name, publication, stamp) in [
        ("first", &FIRST, STAMP + 61 * SECOND),
        ("last", &SECOND_PUBLICATION, STAMP + 61 * SECOND),
    ] {
        let (root, now) = recording(&format!("terminal-ends-{name}"));
        add_publication(&root, &SECOND_PUBLICATION);
        let bytes = terminal_bytes(read_identity(&root).unwrap(), TERMINAL, publication);
        add_terminal(&root, TERMINAL, &bytes, stamp, NODE);
        if name == "last" {
            assert!(expired(&root, minute, &now).unwrap());
        } else {
            assert_kept(expired(&root, minute, &now));
        }
    }
}

#[test]
fn a_predecessor_that_disagrees_with_itself_keeps_the_recording() {
    // Each change leaves the age proof intact but breaks a rule the old writer held its
    // seal to: a loss end, a loss start, a coverage count, an origin, or its evidence.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    for (offset, value) in [
        (360, 2_u64),
        (352, 3),
        (304, 0),
        (312, 2),
        (336, 1),
        (376, 1),
        (344, 1),
        (168, 0),
        (424, 1),
    ] {
        let (root, now, _) =
            terminal_recording(&format!("terminal-source-{offset}"), STAMP + SECOND);
        let path = root.join("data").join(TRANSACTION).join("ready/metadata");
        let mut bytes = fs::read(&path).unwrap();
        bytes[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
        fs::write(&path, &bytes).unwrap();
        assert_kept(expired(&root, minute, &now));
    }
}

#[test]
fn a_terminal_cannot_vouch_for_an_unindexed_predecessor() {
    // Keep both publications but remove the ordinary window's link from the order.
    let (root, now, _) = terminal_recording("unindexed-window", STAMP + SECOND);
    let link = root.join(format!("retention/order/0/{STAMP}-{TRANSACTION}-ready"));
    fs::remove_file(link).unwrap();

    assert_kept(expired(
        &root,
        RetentionPeriod::from_seconds(60).unwrap(),
        &now,
    ));
}

#[test]
fn an_absent_time_bound_cannot_carry_a_timestamp() {
    // Clear just the presence flag of each optional interval in the predecessor.
    for offset in [136, 184] {
        let (root, now, _) = terminal_recording(&format!("absent-{offset}"), STAMP + SECOND);
        let path = root.join("data").join(TRANSACTION).join("ready/metadata");
        let mut bytes = fs::read(&path).unwrap();
        bytes[512 + offset] = 0;
        fs::write(path, bytes).unwrap();

        assert_kept(expired(
            &root,
            RetentionPeriod::from_seconds(60).unwrap(),
            &now,
        ));
    }
}

#[test]
fn a_terminal_cannot_confirm_more_events_than_the_source_ring_held() {
    // Make every event end and row count agree, at and just past the writer's limit.
    let (root, now, terminal) = terminal_recording("event-capacity", STAMP + SECOND);
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let ordinary = root.join("data").join(TRANSACTION).join("ready/metadata");
    let mut window = fs::read(&ordinary).unwrap();
    let mut tail = fs::read(&terminal).unwrap();
    let events = window
        .windows(6)
        .position(|name| name == b"events")
        .unwrap()
        + 6;
    for rows in [1_966_080_u64, 1_966_081] {
        let end = rows + 1;
        for at in [144, 360] {
            window[at..at + 8].copy_from_slice(&end.to_be_bytes());
        }
        window[512 + 104..512 + 112].copy_from_slice(&end.to_le_bytes());
        window[events..events + 8].copy_from_slice(&rows.to_le_bytes());
        for at in [136, 144, 320, 328, 360] {
            tail[at..at + 8].copy_from_slice(&end.to_be_bytes());
        }
        for at in [512 + 64, 512 + 72] {
            tail[at..at + 8].copy_from_slice(&end.to_le_bytes());
        }
        fs::write(&ordinary, &window).unwrap();
        fs::write(&terminal, &tail).unwrap();

        if rows == 1_966_080 {
            assert!(expired(&root, minute, &now).unwrap());
        } else {
            assert_kept(expired(&root, minute, &now));
        }
    }
}

#[test]
fn an_unverified_predecessor_explains_why_the_recording_stays() {
    // Damage the age proof of the publication a terminal ends. The refusal must say why.
    let (root, now, _) = terminal_recording("terminal-unverified", STAMP + SECOND);
    let path = root.join("data").join(TRANSACTION).join("ready/metadata");
    let mut bytes = fs::read(&path).unwrap();
    bytes[512 + 176] ^= 1;
    fs::write(&path, &bytes).unwrap();

    let error = expired(&root, RetentionPeriod::from_seconds(60).unwrap(), &now).unwrap_err();
    assert!(error.to_string().contains("cannot be verified"), "{error}");
}

#[test]
fn an_orphan_or_cross_run_terminal_keeps_the_recording() {
    // Name a predecessor with no publication, then move the terminal to another run or
    // boot consistently in the prefix and the manifest, so no inner check disagrees.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    for (name, offset, value) in [("orphan", 280, 4_u64), ("run", 40, 9), ("boot", 56, 9)] {
        let (root, now) = recording(&format!("terminal-{name}"));
        let mut bytes = terminal_bytes(read_identity(&root).unwrap(), TERMINAL, &FIRST);
        bytes[offset..offset + 8].copy_from_slice(&value.to_be_bytes());
        if name != "orphan" {
            bytes[512 + offset..520 + offset].copy_from_slice(&value.to_le_bytes());
        }
        add_terminal(&root, TERMINAL, &bytes, STAMP + SECOND, NODE);
        assert_kept(expired(&root, minute, &now));
    }
}

#[test]
fn a_terminal_with_events_or_losses_keeps_the_recording() {
    // Describe one event row in a batch, then one lost event, each consistently across the
    // canonical prefix, the loss prefix and the event manifest.
    let minute = RetentionPeriod::from_seconds(60).unwrap();
    let (root, now) = recording("terminal-rows");
    let mut bytes = terminal_bytes(read_identity(&root).unwrap(), TERMINAL, &FIRST);
    bytes[188..192].copy_from_slice(&152_u32.to_be_bytes());
    bytes[144..152].copy_from_slice(&2_u64.to_be_bytes());
    bytes[360..368].copy_from_slice(&2_u64.to_be_bytes());
    bytes[512 + 72..512 + 80].copy_from_slice(&2_u64.to_le_bytes());
    bytes[512 + 80..512 + 88].copy_from_slice(&1_u64.to_le_bytes());
    bytes[512 + 120..512 + 128].copy_from_slice(&1_u64.to_le_bytes());
    for value in [1_u64, 2, 1] {
        bytes.extend(value.to_le_bytes());
    }
    add_terminal(&root, TERMINAL, &bytes, STAMP + SECOND, NODE);
    assert_kept(expired(&root, minute, &now));

    let (root, now) = recording("terminal-loss");
    let mut bytes = terminal_bytes(read_identity(&root).unwrap(), TERMINAL, &FIRST);
    bytes[144..152].copy_from_slice(&2_u64.to_be_bytes());
    bytes[360..368].copy_from_slice(&2_u64.to_be_bytes());
    bytes[376..384].copy_from_slice(&1_u64.to_be_bytes());
    bytes[512 + 72..512 + 80].copy_from_slice(&2_u64.to_le_bytes());
    bytes[512 + 96..512 + 104].copy_from_slice(&1_u64.to_le_bytes());
    add_terminal(&root, TERMINAL, &bytes, STAMP + SECOND, NODE);
    assert_kept(expired(&root, minute, &now));
}

#[test]
fn two_terminals_for_one_publication_keep_the_recording() {
    // A run ends once, so a second terminal naming the same predecessor is ambiguous.
    let (root, now, metadata) = terminal_recording("terminal-twice", STAMP + SECOND);
    let other = "00000000000000000000000000000006";
    let mut bytes = fs::read(&metadata).unwrap();
    for offset in [72, 96] {
        bytes[offset..offset + 8].copy_from_slice(&6_u64.to_be_bytes());
    }
    let ready = root.join("recovery-data").join(other).join("ready");
    private::create_private_dir(ready.parent().unwrap()).unwrap();
    private::create_private_dir(&ready).unwrap();
    private::atomic_write(&ready, "metadata", &bytes).unwrap();
    fs::hard_link(
        ready.join("metadata"),
        root.join(format!(
            "retention/order/0/{}-{other}-ready",
            STAMP + SECOND
        )),
    )
    .unwrap();

    assert_kept(expired(
        &root,
        RetentionPeriod::from_seconds(60).unwrap(),
        &now,
    ));
}

#[test]
fn the_older_writer_has_no_supported_terminal() {
    // Writer 3 recovery stays unsupported even when it matches the writer 4 layout.
    let root = scratch::directory().join("older-terminal");
    private::create_private_dir(&root).unwrap();
    let identity =
        b"flightdeck-recording-1\n00000003\n00000003\n00000000000000080000000000000009\n";
    private::atomic_write(&root, "identity", identity).unwrap();
    let mut now = fixture(&root);
    now.continuous_ns += 3600 * SECOND;
    let bytes = terminal_bytes(Identity([8, 9]), TERMINAL, &FIRST);
    add_terminal(&root, TERMINAL, &bytes, STAMP + SECOND, NODE);

    assert_kept(expired(
        &root,
        RetentionPeriod::from_seconds(60).unwrap(),
        &now,
    ));
}
