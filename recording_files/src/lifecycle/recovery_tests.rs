use std::fs::File;
use std::path::{Path, PathBuf};

use super::harness::{Mac, Process, SECOND_NS, files, open_listing, recording_path, second_at};
use super::{Crash, Outcome, Step, no_steps};
use crate::convert::usize_from_u32;
use crate::directory::tests::Scratch;
use crate::exit::{ExitCPU, ExitEvidence, ExitTimeUnavailable, FinalCPUUnavailable};
use crate::lines::Line;
use crate::machine::code;
use crate::minute::{MinuteFile, ids};
use crate::open_file::{DecodedFile, OpenFileReader};
use crate::read::{Place, Points, Reader};
use crate::second::{
    Attribution, COALITION_READINGS, EventKind, ExitNoticed, Label, PROGRAM_UNREAD,
    ProcessIdentity, ProgramUnavailable, Second, SecondCoalition, SecondEvent, Usage,
};

#[test]
fn an_existing_reader_sees_the_same_name_repaired() {
    // Goal: recover from the intact open file before repair and the sealed minute after.
    // Method: read the truncated minute with the same reader before and after the repair.
    let seal = InterruptedSeal::new();
    truncate(&seal.minute, 64);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::MemoryWired]);
    let range = FIRST_SECOND..FIRST_SECOND + u64::from(TICKS);
    reader
        .read_seconds(&seal.path, range.clone(), &mut points)
        .unwrap();
    assert_eq!(points.count(), 90);
    assert!(!points.incomplete());
    let revision = reader.files_revision();

    drop(Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap());
    reader.read_seconds(&seal.path, range, &mut points).unwrap();

    assert_eq!(points.count(), 90);
    assert!(!points.incomplete());
    assert_ne!(reader.files_revision(), revision);
}

#[test]
fn an_existing_summary_reader_drops_a_replaced_peak() {
    // Goal: a stale minute cannot continue contributing an incorrect high after recovery.
    // Method: read the same ten-second spans before and after the wrong reading is repaired.
    let seal = InterruptedSeal::new();
    let other = InterruptedSeal::record(|second| {
        if second.tick.tick == 31 {
            second.machine[0].value = 999_999;
        }
    });
    std::fs::copy(other.minute, &seal.minute).unwrap();
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::MemoryWired]);
    let range = FIRST_SECOND..FIRST_SECOND + u64::from(TICKS);
    let level = crate::level::Level::TenSeconds;
    reader
        .read_at(&seal.path, range.clone(), level, &mut points)
        .unwrap();
    assert_eq!(
        points.high(3, Line::MemoryWired).map(|h| h.value),
        Some(999_999.0)
    );

    drop(Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap());
    reader
        .read_at(&seal.path, range, level, &mut points)
        .unwrap();

    assert_eq!(
        points.high(3, Line::MemoryWired).map(|h| h.value),
        Some(39.0)
    );
}

#[test]
fn an_unreadable_part_defers_dating_evidence_until_the_clock_recovers() {
    // Goal: a dropped repair can still raise the clock on the next start.
    // Method: temporarily make the second part unreadable after a backward reboot.
    for run in [[0; 16], [2; 16]] {
        check_delayed_recovery(run);
    }
}

#[test]
fn a_dropped_repair_cannot_hold_isolation_slots_forever() {
    // Goal: a full isolation directory can make room even while another part cannot seal.
    // Method: leave recovery incomplete and let a full retention period pass in one boot.
    let (mut seal, _, _) = blocked_recovery();
    let mut process = Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap();
    let saved = seal.path.join("damaged");
    assert_eq!(process.sealer.seals_dropped(), 1);
    assert_eq!(std::fs::read_dir(&saved).unwrap().count(), 2);

    seal.mac.wait(86_401);
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();

    assert_eq!(std::fs::read_dir(saved).unwrap().count(), 0);
}

#[test]
fn a_delayed_repair_keeps_fresh_evidence_and_both_open_and_sealed_readings() {
    // Goal: a previous boot cannot age this boot's ticks out of the recording.
    // Method: seal one fresh minute before restoring the blocked part, then retry.
    let (mut seal, path, held) = blocked_recovery();
    let mut process = Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    let now = seal.mac.wall_ns / SECOND_NS;
    for tick in 0..2 {
        reading(&mut second, &seal.mac, tick);
        assert_eq!(process.append(&second), Outcome::Written);
        seal.mac.wait(60);
    }
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(held, &path).unwrap();

    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();

    assert!(!path.exists());
    assert_eq!(
        std::fs::read_dir(seal.path.join("damaged"))
            .unwrap()
            .count(),
        2
    );
    let mut points = Points::new(&[Line::MemoryWired]);
    Reader::new()
        .read_seconds(&seal.path, now..now + 61, &mut points)
        .unwrap();
    assert_eq!(points.count(), 2);
}

#[test]
fn failed_starts_do_not_reset_the_age_of_isolated_evidence() {
    // Goal: an unrelated failure cannot keep the isolation directory full.
    // Method: leave the repair blocked over three shorter runs totaling over a day.
    let (mut seal, _, _) = blocked_recovery();
    let saved = seal.path.join("damaged");
    for run in 2..=4 {
        let mut process = Process::start(&seal.path, &seal.mac, [run; 16], &mut no_steps).unwrap();
        assert_eq!(std::fs::read_dir(&saved).unwrap().count(), 2);
        seal.mac.wait(30_000);
        process
            .sealer
            .pass(&seal.mac.reading(), &mut no_steps)
            .unwrap();
    }

    assert_eq!(std::fs::read_dir(saved).unwrap().count(), 0);
}

fn blocked_recovery() -> (InterruptedSeal, PathBuf, PathBuf) {
    let mut seal = InterruptedSeal::new();
    flip_byte(&seal.source, 0);
    flip_byte(&seal.minute, 0);
    seal.mac.step_wall(-90_000);
    seal.mac.reboot(10);
    let second = open_listing(&seal.path)
        .into_iter()
        .find(|open| open.3 == 1)
        .unwrap();
    let path = seal.path.join("open").join(second.0);
    let held = seal.path.join("held");
    std::fs::rename(&path, &held).unwrap();
    std::fs::create_dir(&path).unwrap();
    (seal, path, held)
}

fn check_delayed_recovery(run: [u8; 16]) {
    let (seal, path, held) = blocked_recovery();
    let mut failed = Process::start(&seal.path, &seal.mac, run, &mut no_steps).unwrap();
    assert_eq!(failed.sealer.seals_dropped(), 1);
    let mut sample = Second::new();
    second_at(&mut sample, &seal.mac, 0, 1);
    assert_eq!(failed.append(&sample), Outcome::Written);
    drop(failed);
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&held, &path).unwrap();

    let mut process = Process::start(&seal.path, &seal.mac, [3; 16], &mut no_steps).unwrap();
    // The part ended one second before the reboot. Its age includes this boot's uptime.
    assert_eq!(
        process.sealer.clock().stamp(),
        FIRST_SECOND + u64::from(TICKS) - 1 + seal.mac.continuous_ns / SECOND_NS
    );
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();

    let seconds = super::harness::read_seconds(&seal.path, &|_| false);
    assert_eq!(seconds.get(&(run, 0, 0)), Some(&1));
    assert_eq!(
        std::fs::read_dir(seal.path.join("damaged"))
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn isolated_originals_age_from_the_recovered_clock_after_a_backward_reboot() {
    // Goal: a later part raising the clock cannot expire evidence isolated at the same start.
    // Method: damage both headers, reboot a day earlier and run retention now and a day later.
    let mut seal = InterruptedSeal::new();
    flip_byte(&seal.source, 0);
    flip_byte(&seal.minute, 0);
    seal.mac.step_wall(-90_000);
    seal.mac.reboot(10);
    let saved = seal.path.join("damaged");

    let mut process = Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap();
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();

    assert_eq!(std::fs::read_dir(&saved).unwrap().count(), 2);
    seal.mac.wait(86_401);
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();
    assert_eq!(std::fs::read_dir(saved).unwrap().count(), 0);
}

#[test]
fn two_bad_headers_leave_neither_copy_in_the_active_history() {
    // Goal: one damaged part cannot prevent independent parts from being read.
    // Method: destroy both headers and read the other 30 ticks after two restarts.
    let seal = InterruptedSeal::new();
    flip_byte(&seal.source, 0);
    flip_byte(&seal.minute, 0);

    for start in [2, 3] {
        drop(Process::start(&seal.path, &seal.mac, [start; 16], &mut no_steps).unwrap());
        assert!(!seal.minute.exists());
        assert!(!seal.source.exists());
        assert_eq!(
            super::harness::read_seconds(&seal.path, &|_| false).len(),
            30
        );
    }
}

#[test]
fn a_truncated_replacement_costs_none_of_the_ninety_ticks() {
    // Goal: a rename alone never makes the source expendable.
    // Method: leave only the first 64 bytes of the replacement and recover twice.
    let seal = InterruptedSeal::new();

    truncate(&seal.minute, 64);

    seal.check_restarts();
}

#[test]
fn a_valid_minute_with_one_wrong_process_reading_is_rebuilt_from_the_source() {
    // Goal: a matching key, tick count and valid checksums cannot hide a changed row.
    // Method: substitute a second writer's minute with a single different CPU reading.
    let seal = InterruptedSeal::new();
    let other = InterruptedSeal::record(|second| {
        if second.tick.tick == 31 {
            second.processes[0].usage.values[0] += 1;
        }
    });

    std::fs::copy(other.minute, &seal.minute).unwrap();

    seal.check_restarts();
}

#[test]
fn a_longer_minute_does_not_override_an_intact_reading() {
    // Goal: a conflicting process reading in the surviving prefix comes from the source.
    // Method: damage the last source record and substitute a longer, divergent minute.
    let seal = InterruptedSeal::new();
    let other = InterruptedSeal::record(|second| {
        if second.tick.tick == 31 {
            second.processes[0].usage.values[0] += 1;
        }
    });
    std::fs::copy(other.minute, &seal.minute).unwrap();
    truncate(&seal.source, length(&seal.source) - 1);

    seal.check_restarts();
}

#[test]
fn recovery_replaces_sparse_network_readings_only_through_the_last_whole_tick() {
    // Keep an extra reading in the open prefix, a conflicting reading in the sealed prefix,
    // and the final tick only in the longer minute.
    use crate::second::NetworkRow;
    let seal = InterruptedSeal::record(|second| {
        if matches!(second.tick.tick, 8 | 31) {
            second.network.push(NetworkRow::default());
        }
    });
    let other = InterruptedSeal::record(|second| {
        if matches!(second.tick.tick, 16 | 59) {
            second.network.push(NetworkRow::default());
        }
    });
    std::fs::copy(other.minute, &seal.minute).unwrap();
    truncate(&seal.source, length(&seal.source) - 1);

    drop(Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap());
    let file = File::open(&seal.minute).unwrap();
    let mut decoded = DecodedFile::for_detail();
    MinuteFile::read(&file)
        .unwrap()
        .decode_processes(&file, &mut decoded)
        .unwrap();

    assert_eq!(
        decoded.network,
        [8, 31, 59].map(|row| NetworkRow {
            row,
            ..NetworkRow::default()
        })
    );
}

/// Gives `second` what a minute keeps in an order of its own: two more processes of falling IDs,
/// one of them known by its pid alone, each exiting with evidence, and in the last second of the
/// first part a process, its coalition and a label no second before it named.
fn in_no_order(second: &mut Second) {
    let tick = second.tick.tick;
    let first = second.processes[0];
    for (pid, unique_id) in [(90, 9), (91, 0)] {
        let mut process = first;
        process.identity = ProcessIdentity {
            pid,
            unique_id,
            pid_version: i32::try_from(unique_id).unwrap(),
            start_awake_ns: 0,
        };
        if unique_id == 0 {
            process.program = PROGRAM_UNREAD;
            process.attribution = Attribution::ProgramUnread(ProgramUnavailable::Gone);
        }
        second.processes.push(process);
    }
    if tick == 59 {
        let mut late = first;
        late.identity.unique_id = 5;
        second.processes.push(late);
        second.coalitions.push(SecondCoalition {
            coalition: 77,
            program: first.program,
            usage: Usage::read([2; COALITION_READINGS]),
        });
        second.label_text.extend_from_slice(b"wired");
        second.labels.push(Label {
            series: second.machine[0].series,
            number: 4,
            text: 0..5,
        });
    }
    second
        .starters
        .resize(second.processes.len(), PROGRAM_UNREAD);
    second.starters[0] = if tick == 59 { 0 } else { PROGRAM_UNREAD };
    for (place, process) in (0_u64..).zip(&second.processes[1..]) {
        let known = process.identity.unique_id;
        second.events.push(SecondEvent {
            exit: (known == 0).then(evidence_of_nobody),
            number: tick * 10 + place,
            kind: EventKind::Exit(ExitNoticed::OnExit),
            identity: process.identity,
            program: process.program,
        });
    }
}

/// The evidence of an exit whose process nobody read.
fn evidence_of_nobody() -> ExitEvidence {
    ExitEvidence {
        watched_unique_id: None,
        pid_version: None,
        parent: None,
        exit_awake_ns: Err(ExitTimeUnavailable::Unread),
        cpu: ExitCPU::Unavailable(FinalCPUUnavailable::UnverifiedWatch),
        image: Err(ProgramUnavailable::Gone),
    }
}

#[test]
fn a_torn_source_leaves_the_intact_minute_as_it_is() {
    // Goal: a minute that holds all its open file did stays the same file, whatever order its
    // seconds named things in, so a crash after the seal sets no copy of it aside.
    // Method: tear the last record off the open file and compare the minute before and after.
    use std::os::unix::fs::MetadataExt;
    let seal = InterruptedSeal::record(in_no_order);
    let state = |path: &Path| {
        let inode = path.metadata().unwrap().ino();
        (inode, std::fs::read(path).unwrap())
    };
    let before = state(&seal.minute);
    truncate(&seal.source, length(&seal.source) - 1);

    drop(Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap());

    assert!(!seal.source.exists());
    assert_eq!(state(&seal.minute), before);
}

fn restamp(seal: &InterruptedSeal, stamp: u64) {
    let mut original = DecodedFile::for_detail();
    OpenFileReader::new().read(&File::open(&seal.source).unwrap(), &mut original);
    let mut bytes = Vec::new();
    crate::minute::MinuteEncoder::new()
        .encode(&original, stamp, &mut bytes)
        .unwrap();
    let name = seal.minute.file_name().unwrap().to_str().unwrap();
    let (prefix, _) = name.rsplit_once('-').unwrap();
    let wrong = seal
        .minute
        .with_file_name(format!("{prefix}-{stamp}.minute"));
    std::fs::rename(&seal.minute, &wrong).unwrap();
    std::fs::write(wrong, bytes).unwrap();
}

#[test]
fn an_unverified_minute_cannot_advance_the_retention_clock_through_an_hour_file() {
    // Goal: a summary cannot give an unverified stamp a second name that recovery trusts.
    // Method: leave the first repair unfinished across the hour, then recover without a clock.
    let mut seal = InterruptedSeal::new();
    std::fs::remove_file(seal.path.join("clock")).unwrap();
    restamp(&seal, FIRST_SECOND + 90_000);
    flip_byte(&seal.source, 0);
    seal.mac.wait(3_600);
    crate::directory::FAIL_SYNC.set(4);
    let process = Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap();
    assert_eq!(process.sealer.seals_dropped(), 1);
    assert!(
        files(&seal.path)
            .iter()
            .any(|(_, file)| super::harness::extension(file) == "hour")
    );
    drop(process);
    assert!(!seal.path.join("clock").try_exists().unwrap());

    let process = Process::start(&seal.path, &seal.mac, [3; 16], &mut no_steps).unwrap();

    assert_eq!(process.sealer.clock().stamp(), FIRST_SECOND + 90 + 3_600);
}

#[test]
fn a_failed_header_repair_keeps_the_only_complete_minute_through_retention() {
    // Goal: a damaged open header leaves the other copy as the only source of all 60 ticks.
    // Method: interrupt isolation before the wrongly dated minute can be examined.
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    flip_byte(&seal.source, 0);

    fail_isolation_and_run_retention(&seal);

    seal.check_restarts();
}

#[test]
fn retention_waits_for_a_failed_repair_to_verify_the_minute_stamp() {
    // Goal: a wrong stamp cannot expire the only copy of the last tick during a failed repair.
    // Method: tear the source, fail its isolation sync, then run retention before restarting.
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    truncate(&seal.source, length(&seal.source) - 1);

    fail_isolation_and_run_retention(&seal);

    seal.check_restarts();
}

fn fail_isolation_and_run_retention(seal: &InterruptedSeal) {
    crate::directory::FAIL_SYNC.set(4);
    let mut process = Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap();
    assert_eq!(process.sealer.seals_dropped(), 1);
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();
    let cleanup = process.sealer.cleanup().unwrap();
    assert!(cleanup.failed);
    assert!(cleanup.incomplete);
    assert_eq!(cleanup.remaining, 0);
}

#[test]
fn a_second_interrupted_rename_recovers_the_suffix_from_isolation() {
    // Goal: a damaged new publication cannot hide intact rows in the previous minute.
    // Method: leave the final tick only in a misdated minute and interrupt the repair.
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    truncate(&seal.source, length(&seal.source) - 1);

    interrupt_repair(&seal);

    seal.check_restarts();
}

#[test]
fn a_temporarily_unreadable_suffix_cannot_be_discarded() {
    // Goal: an incomplete list of isolated copies cannot prove a shorter prefix is safe.
    // Method: refuse only the isolated full minute until after recovery and a retry.
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;

    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    truncate(&seal.source, length(&seal.source) - 1);
    interrupt_repair(&seal);
    let source = seal.source.metadata().unwrap().ino();
    let full = std::fs::read_dir(seal.path.join("damaged"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.metadata().unwrap().ino() != source)
        .unwrap();
    let mode =
        |value| std::fs::set_permissions(&full, std::fs::Permissions::from_mode(value)).unwrap();
    mode(0);

    let mut process = Process::start(&seal.path, &seal.mac, [5; 16], &mut no_steps).unwrap();
    for _pass in 0..2 {
        process
            .sealer
            .pass(&seal.mac.reading(), &mut no_steps)
            .unwrap();
    }
    drop(process);

    mode(0o600);
    seal.check_restarts();
}

#[test]
fn a_retry_keeps_the_isolated_suffix_recoverable_at_the_next_start() {
    // Goal: a live retry cannot retire the open name needed to recover an isolated tick.
    // Method: block the torn source at startup, restore it for retry and restart twice.
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    truncate(&seal.source, length(&seal.source) - 1);
    interrupt_repair(&seal);
    let held = seal.path.join("held");
    std::fs::rename(&seal.source, &held).unwrap();
    std::fs::create_dir(&seal.source).unwrap();
    let mut process = Process::start(&seal.path, &seal.mac, [5; 16], &mut no_steps).unwrap();
    assert_eq!(process.sealer.seals_dropped(), 1);

    std::fs::remove_dir(&seal.source).unwrap();
    std::fs::rename(&held, &seal.source).unwrap();
    for _pass in 0..2 {
        process
            .sealer
            .pass(&seal.mac.reading(), &mut no_steps)
            .unwrap();
    }
    drop(process);

    seal.check_restarts();
}

#[test]
fn a_second_interrupted_rename_recovers_an_isolated_minute_without_the_open_header() {
    // Goal: a damaged open header still identifies a unique isolated minute by name.
    // Method: interrupt the repair of a misdated minute after it displaces the intact rows.
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    flip_byte(&seal.source, 0);

    interrupt_repair(&seal);

    seal.check_restarts();
}

#[test]
fn an_unusable_isolated_copy_cannot_hide_the_suffix_before_or_after_it() {
    // Goal: recover the suffix even beside a torn copy or one with only the open prefix.
    // Method: list each unusable copy before and after the suffix and recover twice.
    for after_full in [false, true] {
        let seal = isolated_suffix();
        let torn = isolated_full_bytes(&seal)[..64].to_vec();
        isolate_copy(&seal, &torn, after_full);
        seal.check_restarts();

        let seal = isolated_suffix();
        isolate_copy(&seal, &source_minute_bytes(&seal), after_full);
        seal.check_restarts();
    }
}

#[test]
fn an_unusable_isolated_copy_cannot_hide_a_minute_without_the_open_header() {
    // Goal: the headerless path ignores a torn copy listed before or after the minute.
    // Method: break the source header, interrupt the repair and add a torn copy.
    for after_full in [false, true] {
        let seal = InterruptedSeal::new();
        restamp(&seal, 0);
        flip_byte(&seal.source, 0);
        interrupt_repair(&seal);
        let torn = isolated_full_bytes(&seal)[..64].to_vec();

        isolate_copy(&seal, &torn, after_full);

        seal.check_restarts();
    }
}

#[test]
fn temporary_recovery_buffers_stay_within_their_reserved_space() {
    // Goal: bound requested bytes independently of the physical pages a repair touches.
    // Method: measure full tables and the minute header with its codec, then include
    // the two row mappings and allow for growth of each variable length buffer.
    use crate::allocator_count::bytes_kept_by;
    use crate::bounds::{
        COALITION_ROWS_MAX, COLUMN_BYTES_MAX, COLUMNS_MAX, MACHINE_VALUES_PER_SECOND_MAX,
        PROCESS_ROWS_MAX, SECONDS_MAX,
    };
    use crate::second::{MachineValue, Series};

    let mut full = None;
    let file = bytes_kept_by(|| full = Some(DecodedFile::new()));
    drop(full);
    let mut minute = None;
    let header = bytes_kept_by(|| minute = Some(MinuteFile::with_header_room()));
    let rows = DecodedFile::RECOVERY_ROW_BYTES;
    let tables_and_values = usize::try_from(file).unwrap() - rows;
    // One series may have been added when the decoder finds too many values.
    let placement = PROCESS_ROWS_MAX.max(COALITION_ROWS_MAX) * size_of::<u32>()
        + COLUMNS_MAX * (size_of::<Series>() + size_of::<u16>())
        + SECONDS_MAX * (MACHINE_VALUES_PER_SECOND_MAX + 1) * size_of::<(u32, MachineValue)>();

    // Both decoders can retain twice their logical lengths. Only one buffer grows at
    // a time on the repair thread, so allow one old allocation beside its replacement.
    let growing = 2 * tables_and_values + 2 * COLUMN_BYTES_MAX + placement;
    let largest = tables_and_values.max(COLUMN_BYTES_MAX).max(placement);
    let reserved = 2 * rows + usize::try_from(header).unwrap() + 2 * growing + largest;

    assert!(reserved <= 448 * 1_024 * 1_024, "{reserved} bytes");
}

#[test]
fn two_usable_isolated_histories_block_a_repair() {
    // Goal: preserve the source and both copies when the suffix is ambiguous.
    // Method: isolate a second copy and count simultaneous mappings at both starts.
    let seal = isolated_suffix();
    isolate_copy(&seal, &isolated_full_bytes(&seal), true);
    let damaged = isolated_inodes(&seal);

    for run in [[3; 16], [4; 16]] {
        let peak = crate::open_file::peak_mappings_in(|| {
            let process = Process::start(&seal.path, &seal.mac, run, &mut no_steps).unwrap();
            assert_eq!(process.sealer.seals_dropped(), 1);
        });

        // Six permanent seal buffers and three lists each for the prefix and one candidate.
        assert_eq!(peak, 6 + 2 * 3);
        assert!(seal.source.exists());
        assert_eq!(isolated_inodes(&seal), damaged);
    }
}

/// The final tick survives only in an isolated minute, and the open source is torn.
fn isolated_suffix() -> InterruptedSeal {
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    truncate(&seal.source, length(&seal.source) - 1);
    interrupt_repair(&seal);
    seal
}

/// The name of an isolated copy changes when it is dated, and its inode does not.
fn isolated_inodes(seal: &InterruptedSeal) -> Vec<u64> {
    use std::os::unix::fs::MetadataExt;

    let mut inodes: Vec<u64> = std::fs::read_dir(seal.path.join("damaged"))
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().ino())
        .collect();
    inodes.sort_unstable();
    inodes
}

fn isolated_full(seal: &InterruptedSeal) -> PathBuf {
    let minutes: Vec<PathBuf> = std::fs::read_dir(seal.path.join("damaged"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| MinuteFile::read(&File::open(path).unwrap()).is_ok())
        .collect();
    let [full] = minutes.as_slice() else {
        panic!("one isolated minute");
    };
    full.clone()
}

fn isolated_full_bytes(seal: &InterruptedSeal) -> Vec<u8> {
    std::fs::read(isolated_full(seal)).unwrap()
}

/// A valid minute of the source's own ticks, so it adds nothing to the source.
fn source_minute_bytes(seal: &InterruptedSeal) -> Vec<u8> {
    let mut original = DecodedFile::for_detail();
    OpenFileReader::new().read(&File::open(&seal.source).unwrap(), &mut original);
    let mut bytes = Vec::new();
    crate::minute::MinuteEncoder::new()
        .encode(&original, 0, &mut bytes)
        .unwrap();
    bytes
}

/// Give the two candidates their final names first. Fill the inodes in the order
/// the directory lists them so the test works with either listing order.
fn isolate_copy(seal: &InterruptedSeal, bytes: &[u8], after_full: bool) {
    use crate::names::Name;
    use std::os::unix::fs::MetadataExt;

    let damaged = seal.path.join("damaged");
    let full = isolated_full(seal);
    let mut name = Name::damaged_parse(full.file_name().unwrap().to_str().unwrap()).unwrap();
    let temporary = damaged.join("copy");
    name.inode = File::create_new(&temporary)
        .unwrap()
        .metadata()
        .unwrap()
        .ino();
    let copy = damaged.join(name.name().as_str());
    std::fs::rename(temporary, &copy).unwrap();

    let first = std::fs::read_dir(&damaged)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path == &copy || path == &full)
        .unwrap();
    if (first == full) == after_full {
        std::fs::write(copy, bytes).unwrap();
    } else {
        let complete = std::fs::read(&full).unwrap();
        std::fs::write(copy, complete).unwrap();
        std::fs::write(full, bytes).unwrap();
    }
}

fn interrupt_repair(seal: &InterruptedSeal) {
    let mut damage = |step| {
        if step == Step::MinuteRenamed {
            truncate(&seal.minute, 64);
            return Err(Crash);
        }
        Ok(())
    };

    let attempt = Process::start(&seal.path, &seal.mac, [2; 16], &mut damage);

    assert!(matches!(attempt, Err(super::Failure::Crash)));
}

#[test]
fn a_torn_repair_never_replaces_the_only_copy_of_the_final_tick() {
    // Goal: a damaged repair cannot replace rows that only the longer minute holds.
    // Method: shorten the source, force a rewrite and truncate the temporary output.
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    truncate(&seal.source, length(&seal.source) - 1);
    let name = seal.minute.file_name().unwrap().to_str().unwrap();
    let temporary = seal.path.join("open").join(format!(".{name}.tmp"));
    let mut first = true;
    let mut damage = |step| {
        if step == Step::MinuteWritten && std::mem::take(&mut first) {
            truncate(&temporary, 64);
        }
        Ok(())
    };

    let process = Process::start(&seal.path, &seal.mac, [2; 16], &mut damage).unwrap();
    assert_eq!(process.sealer.seals_dropped(), 1);
    drop(process);

    seal.check_restarts();
}

#[test]
fn the_only_surviving_suffix_stays_reachable_while_correcting_a_stamp() {
    // Goal: a crash while correcting a stale stamp cannot orphan the last complete tick.
    // Method: leave the final tick only in a misdated minute and interrupt the rewrite.
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    truncate(&seal.source, length(&seal.source) - 1);
    let mut interrupt = |step| {
        if step == Step::MinuteWritten {
            Err(Crash)
        } else {
            Ok(())
        }
    };

    let attempt = Process::start(&seal.path, &seal.mac, [2; 16], &mut interrupt);

    assert!(matches!(attempt, Err(super::Failure::Crash)));
    seal.check_restarts();
}

#[test]
fn a_misdated_minute_outlives_the_loss_of_its_open_header() {
    // Goal: the remaining raw ticks provide enough information to correct their age.
    // Method: break the source header, make the minute appear expired, and run retention.
    let seal = InterruptedSeal::new();
    restamp(&seal, 0);
    flip_byte(&seal.source, 0);

    let mut process = Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap();
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();
    drop(process);

    seal.check_restarts();
}

#[test]
fn the_replacement_cannot_choose_its_own_age() {
    // Goal: neither a forged header nor the clock floor may expire a recovered minute.
    // Method: encode the right data with a different stamp in both the name and header.
    for stamp in [0, FIRST_SECOND + 90_000] {
        let seal = InterruptedSeal::new();
        restamp(&seal, stamp);

        let mut process = Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap();
        process
            .sealer
            .pass(&seal.mac.reading(), &mut no_steps)
            .unwrap();
        drop(process);

        assert!(seal.minute.exists());
        seal.check_restarts();
    }
}

#[test]
fn only_a_summary_is_damaged_and_the_last_tick_survives() {
    // Goal: damage outside the original readings does not cost the last source tick.
    // Method: tear the last source record and damage a derived column in the longer minute.
    let seal = InterruptedSeal::new();
    truncate(&seal.source, length(&seal.source) - 1);
    let minute = MinuteFile::read(&File::open(&seal.minute).unwrap()).unwrap();
    let summary = minute
        .columns()
        .entries()
        .iter()
        .find(|entry| matches!(ids::column_of(entry.id), Some(ids::Column::GroupSums(_))))
        .unwrap();

    flip_byte(&seal.minute, u64::from(summary.offset));

    seal.check_restarts();
}

#[test]
fn a_bad_open_header_and_damaged_summary_leave_the_original_rows() {
    // Goal: summary damage cannot hide readable rows even without an open header.
    // Method: damage the source header and one derived column in the published file.
    let seal = InterruptedSeal::new();
    flip_byte(&seal.source, 0);
    let minute = MinuteFile::read(&File::open(&seal.minute).unwrap()).unwrap();
    let summary = minute
        .columns()
        .entries()
        .iter()
        .find(|entry| matches!(ids::column_of(entry.id), Some(ids::Column::GroupSums(_))))
        .unwrap();

    flip_byte(&seal.minute, u64::from(summary.offset));

    seal.check_restarts();
}

#[test]
fn a_wrong_filename_cannot_expire_the_rebuilt_minute() {
    // Goal: the retention clock rather than an unchecked name decides the new stamp.
    // Method: forge a stamp of zero and run retention before checking the two restarts.
    let seal = InterruptedSeal::new();
    let name = seal.minute.file_name().unwrap().to_str().unwrap();
    let (prefix, _) = name.rsplit_once('-').unwrap();
    let wrong = seal.minute.with_file_name(format!("{prefix}-0.minute"));
    std::fs::rename(&seal.minute, wrong).unwrap();
    let mut process = Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap();
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();
    drop(process);

    seal.check_restarts();
}

#[test]
fn a_damaged_minute_header_is_replaced_once_across_a_reboot() {
    // Goal: a new retention clock cannot cause a second copy of the same readings.
    // Method: damage the renamed header and reboot before the first restart.
    let mut seal = InterruptedSeal::new();

    flip_byte(&seal.minute, 0);
    seal.mac.reboot(10);

    seal.check_restarts();
}

#[test]
fn interior_damage_to_the_renamed_minute_is_repaired() {
    // Goal: checking only the header cannot hide damage farther into the file.
    // Method: flip a bit in a process column and read both restarts.
    let seal = InterruptedSeal::new();
    let minute = MinuteFile::read(&File::open(&seal.minute).unwrap()).unwrap();
    let cpu = minute
        .columns()
        .entries()
        .iter()
        .find(|entry| entry.id == ids::row_values(crate::minute::RowKind::Process, 0))
        .unwrap();

    flip_byte(&seal.minute, u64::from(cpu.offset + cpu.stored_bytes / 2));

    seal.check_restarts();
}

#[test]
fn a_torn_source_cannot_shorten_a_complete_minute() {
    // Goal: a partial last record in the source costs none of the sealed readings.
    // Method: take a byte off the open file and read both restarts.
    let seal = InterruptedSeal::new();

    truncate(&seal.source, length(&seal.source) - 1);

    seal.check_restarts();
}

#[test]
fn losing_the_last_whole_record_of_the_source_keeps_the_longer_minute() {
    // Goal: a clean end of file does not prove that the source has every reading.
    // Method: cut at the preceding whole record and read both restarts.
    let seal = InterruptedSeal::new();
    let source = std::fs::read(&seal.source).unwrap();
    let mut prefix = DecodedFile::for_detail();
    let torn = OpenFileReader::new().read(&source[..source.len() - 1], &mut prefix);
    assert_eq!(prefix.seconds.len(), 59);

    truncate(&seal.source, torn.whole_length);

    seal.check_restarts();
}

#[test]
fn a_header_only_source_still_requires_a_synced_minute() {
    // Goal: a clean cut just after the header still needs a durable replacement.
    // Method: leave only the first open record. Fail the minute sync after the startup and
    // preservation syncs, then check for the source and verify both restarts.
    let seal = InterruptedSeal::new();
    let source = std::fs::read(&seal.source).unwrap();
    let header = u32::from_le_bytes(source[..4].try_into().unwrap());
    truncate(&seal.source, 8 + u64::from(header));
    crate::directory::FAIL_SYNC.set(7);

    drop(Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap());

    assert!(seal.source.exists());
    seal.check_restarts();
}

#[test]
fn an_unreadable_column_after_a_clean_cut_is_kept_until_expiry() {
    // Goal: a cleanly shortened source can lack data still present in other columns.
    // Method: lose the last record and damage one column. Find that inode's content after
    // recovery and its notice on restart, then advance beyond the retention period.
    let mut seal = InterruptedSeal::new();
    let source = std::fs::read(&seal.source).unwrap();
    let mut prefix = DecodedFile::for_detail();
    let torn = OpenFileReader::new().read(&source[..source.len() - 1], &mut prefix);
    truncate(&seal.source, torn.whole_length);
    flip_byte(&seal.minute, length(&seal.minute) - 1);
    let bytes = std::fs::read(&seal.minute).unwrap();

    drop(Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap());
    let mut process = Process::start(&seal.path, &seal.mac, [3; 16], &mut no_steps).unwrap();

    let saved = seal.path.join("damaged");
    assert!(
        std::fs::read_dir(&saved)
            .unwrap()
            .flatten()
            .any(|entry| { std::fs::read(entry.path()).unwrap() == bytes })
    );
    let mut reported = false;
    process.sealer.notices(|notice| {
        reported |= matches!(notice, super::Notice::IsolatedFiles { count: 2 });
    });
    assert!(reported);
    seal.mac.wait(90_000);
    crate::directory::FAIL_LIST_AFTER.set((super::OPEN_ENTRIES_MAX * 2, 1));
    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();
    let partial = process.sealer.cleanup().unwrap();
    assert!(partial.failed);
    assert!(partial.incomplete);
    assert_eq!(partial.remaining, 1);
    assert_eq!(std::fs::read_dir(&saved).unwrap().count(), 2);

    process
        .sealer
        .pass(&seal.mac.reading(), &mut no_steps)
        .unwrap();
    assert_eq!(std::fs::read_dir(saved).unwrap().count(), 0);
    assert!(process.sealer.cleanup().unwrap().removed >= 2);
}

#[test]
fn a_partial_day_listing_leaves_a_damaged_header_for_the_next_start() {
    // Goal: a search that missed a day cannot prove the replacement is unique or absent.
    // Method: exceed the root listing bound, then make the full listing available again.
    let seal = InterruptedSeal::new();
    flip_byte(&seal.source, 0);
    for index in 0..super::DAY_DIRECTORIES_MAX {
        File::create_new(seal.path.join(format!("extra-{index}"))).unwrap();
    }

    drop(Process::start(&seal.path, &seal.mac, [2; 16], &mut no_steps).unwrap());

    assert!(seal.source.exists());
    for index in 0..super::DAY_DIRECTORIES_MAX {
        std::fs::remove_file(seal.path.join(format!("extra-{index}"))).unwrap();
    }
    seal.check_restarts();
}

#[test]
fn a_damaged_source_header_leaves_the_complete_minute_readable() {
    // Goal: damage to either header leaves the other copy usable.
    // Method: flip a bit in the open file's header and read both restarts.
    let seal = InterruptedSeal::new();

    flip_byte(&seal.source, 0);

    seal.check_restarts();
}

#[test]
fn interior_damage_to_the_source_cannot_replace_the_minute_with_a_prefix() {
    // Goal: a failed check partway through the source cannot discard later readings.
    // Method: flip a bit halfway through the open file and read both restarts.
    let seal = InterruptedSeal::new();

    flip_byte(&seal.source, length(&seal.source) / 2);

    seal.check_restarts();
}

fn length(path: &Path) -> u64 {
    std::fs::metadata(path).unwrap().len()
}

fn flip_byte(path: &Path, offset: u64) {
    let mut bytes = std::fs::read(path).unwrap();
    bytes[usize::try_from(offset).unwrap()] ^= 1;
    std::fs::write(path, bytes).unwrap();
}

fn truncate(path: &Path, length: u64) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_len(length).unwrap();
}

/// The first minute has both copies, the next half minute only an open file.
pub(super) struct InterruptedSeal {
    pub(super) path: PathBuf,
    pub(super) mac: Mac,
    pub(super) minute: PathBuf,
    pub(super) source: PathBuf,
    _scratch: Scratch,
}

const BOOT_SECOND: u64 = 1_796_119_200;
const FIRST_SECOND: u64 = BOOT_SECOND + 60;
const TICKS: u32 = 90;
const RUN: [u8; 16] = [1; 16];

impl InterruptedSeal {
    pub(super) fn new() -> Self {
        Self::record(|_| {})
    }

    fn record(mut change: impl FnMut(&mut Second)) -> Self {
        let scratch = Scratch::new("interrupted");
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(BOOT_SECOND);
        let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
        let mut second = Second::new();
        for tick in 0..TICKS {
            reading(&mut second, &mac, tick);
            change(&mut second);
            assert_eq!(process.append(&second), Outcome::Written);
            mac.wait(1);
        }
        let interrupted = process.sealer.pass(&mac.reading(), &mut |step| {
            if step == Step::MinuteRenamed {
                Err(Crash)
            } else {
                Ok(())
            }
        });
        assert_eq!(interrupted, Err(Crash));
        drop(process);
        let (source, ..) = open_listing(&path)
            .into_iter()
            .find(|open| open.3 == 0)
            .unwrap();
        let minutes = files(&path);
        let [(date, minute)] = minutes.as_slice() else {
            panic!("only the first minute has been renamed");
        };
        Self {
            source: path.join("open").join(source),
            minute: path.join(date).join(minute),
            path,
            mac,
            _scratch: scratch,
        }
    }

    pub(super) fn check_restarts(&self) {
        for run in [[3; 16], [4; 16]] {
            drop(Process::start(&self.path, &self.mac, run, &mut no_steps).unwrap());
            check_history(&self.path);
            check_minutes(&self.path);
        }
    }
}

fn reading(second: &mut Second, mac: &Mac, tick: u32) {
    second_at(second, mac, u64::from(tick), 1);
    second.machine[0].series.reading = code("memory_wired_bytes");
    second.machine[0].value = i64::from(tick);
}

fn check_history(path: &Path) {
    let mut points = Points::new(&[Line::MemoryWired]);
    let range = FIRST_SECOND..FIRST_SECOND + u64::from(TICKS);
    Reader::new()
        .read_seconds(path, range, &mut points)
        .unwrap();

    assert_eq!(points.count(), usize_from_u32(TICKS));
    for tick in 0..TICKS {
        let index = usize_from_u32(tick);
        let expected = Place {
            wall_ns: (FIRST_SECOND + u64::from(tick)) * SECOND_NS,
            boot: 1,
            run: RUN,
            part: tick / 60,
            tick: u64::from(tick),
        };
        assert_eq!(*points.place(index), expected);
        assert_eq!(
            points.value(index, Line::MemoryWired),
            Some(f64::from(tick))
        );
    }
}

fn check_minutes(path: &Path) {
    let mut decoded = DecodedFile::for_detail();
    let mut original = Second::new();
    let mut mac = Mac::booted_at(BOOT_SECOND);
    let mut tick = 0;
    for (date, minute) in files(path) {
        let file = File::open(path.join(date).join(minute)).unwrap();
        let mut minute = MinuteFile::read(&file).unwrap();
        minute.decode_whole(&file, &mut decoded).unwrap();
        for (index, rows) in decoded.seconds.iter().enumerate() {
            reading(&mut original, &mac, tick);
            assert_eq!(decoded.tables.ticks[index], original.tick);
            assert_eq!(rows.machine.len(), 1);
            assert_eq!(
                decoded.machine[usize_from_u32(rows.machine.start)],
                original.machine[0]
            );
            assert_eq!(rows.processes.len(), 1);
            let row = &decoded.process_rows[usize_from_u32(rows.processes.start)];
            let process = &decoded.tables.processes[usize_from_u32(row.process)];
            assert_eq!(process.identity, original.processes[0].identity);
            assert_eq!(process.program, Some(original.processes[0].program));
            assert_eq!(row.usage, original.processes[0].usage, "tick {tick}");
            assert_eq!(row.attribution, original.processes[0].attribution);
            mac.wait(1);
            tick += 1;
        }
    }
    assert_eq!(tick, TICKS);
}
