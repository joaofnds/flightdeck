use std::ops::Range;
use std::path::Path;

use model::programs::Program;

use super::gaps_tests::{column_damaged, minute_file_of};
use super::tests::open_header;
use super::{
    By, Evidence, OwnerLine, OwnerPoints, OwnerReading, Points, RankedOwners, Reader, ReadingName,
};
use crate::allocator_count::bytes_kept_by;
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, files, names, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::lines::Line;
use crate::minute::{MINUTE_MAGIC, RowKind, ids};
use crate::names::{FileName, name_parse};
use crate::open_file::{Appended, DecodedFile, OpenFileReader, OpenFileWriter};
use crate::second::{
    Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, PROCESS_READINGS, ProcessIdentity,
    RESIDENT_BYTES, Second, SecondProcess, USER_NS, Usage,
};
use crate::summary::MEASURES;
use crate::test_files::minute_with_header;

/// 2026-12-01 at 10:00 UTC.
pub(super) const MORNING: u64 = 1_796_119_200;
/// 2026-12-02 at 00:00 UTC.
const MIDNIGHT: u64 = MORNING + 14 * HOUR;
pub(super) const MINUTE: u64 = 60;
pub(super) const HOUR: u64 = 60 * MINUTE;
/// The measures the tests rank under, as indexes into `MEASURES`.
pub(super) const CPU: usize = 0;
pub(super) const MEMORY: usize = 1;
pub(super) const DISK: usize = 2;
const ENERGY: usize = 3;
const DISK_READ: usize = 4;
const DISK_WRITTEN: usize = 5;
pub(super) const STEADY: &str = "/Applications/Steady.app";
pub(super) const SURGE: &str = "/Applications/Surge.app";

#[test]
fn reading_an_unchanged_open_part_reuses_the_app_readings() {
    // Count the process rows ranked while narrowing a range within one open part.
    let scratch = Scratch::new("open-reread");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 1..5), |_| {
        [Ran::Using(10), Ran::Using(20)]
    });
    let mut reader = Reader::new();
    let mut points = Points::with_apps(&[Line::CpuBusy], &[CPU, MEMORY]);
    reader
        .read_seconds(&path, first..first + 4, &mut points)
        .unwrap();

    super::apps::OPEN_ROWS.set(0);
    reader
        .read_seconds(&path, first + 2..first + 4, &mut points)
        .unwrap();

    assert_eq!(points.count(), 2);
    assert_eq!(readings(&points.ranked_apps(CPU).unwrap())[0].1.sum, 40);
    assert_eq!(super::apps::OPEN_ROWS.get(), 0);
}

#[test]
fn a_new_interface_label_leaves_earlier_app_rankings_reusable() {
    // Introduce en0 on the fifth tick. An App-only request needs to rank
    // just that tick's process row and must agree with a fresh read.
    let scratch = Scratch::new("open-label");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING - MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut reader = Reader::new();
    let read =
        |reader: &mut Reader| ranked_apps(reader, &path, MORNING..MORNING + 5, Level::Second, CPU);
    let mut second = Second::new();
    for tick in 1..5 {
        second_at(&mut second, &mac, tick, 1);
        assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
        mac.wait(1);
    }
    let before = read(&mut reader);
    second_at(&mut second, &mac, 5, 1);
    second.machine[0].series.reading = crate::machine::code("interface_received_bytes");
    second.label_text.extend_from_slice(b"en0");
    second.labels.push(crate::second::Label {
        series: second.machine[0].series,
        number: 0,
        text: 0..3,
    });
    assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
    let expected = read(&mut Reader::new());

    super::apps::OPEN_ROWS.set(0);
    let updated = read(&mut reader);

    assert_eq!(super::apps::OPEN_ROWS.get(), 1);
    assert_ne!(readings(&before), readings(&updated));
    assert_eq!(readings(&updated), readings(&expected));
}

#[test]
fn an_append_ranks_only_new_process_rows_even_when_app_keys_shift() {
    // Introduce Steady ahead of Surge on a repeated wall second. Compare the
    // range and every held tick to a fresh read, including the selected App.
    let scratch = Scratch::new("open-append");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut reader = Reader::new();
    let read = |reader: &mut Reader| {
        let mut points = Points::with_apps(&[Line::CpuBusy], &[CPU, MEMORY])
            .with_groups((KeyKind::Bundle, SURGE.into()), &[CPU]);
        reader
            .read_seconds(&path, first..first + 60, &mut points)
            .unwrap();
        points
    };
    record_apps(&mut process, &mut mac, (USER_NS, 1..5), |_| {
        [Ran::Not, Ran::Using(20)]
    });
    let before = read(&mut reader);
    mac.step_wall(-1);
    record_apps(&mut process, &mut mac, (USER_NS, 5..6), |_| {
        [Ran::Using(30), Ran::Withheld]
    });
    let expected = read(&mut Reader::new());

    super::apps::OPEN_ROWS.set(0);
    let updated = read(&mut reader);

    assert_eq!(super::apps::OPEN_ROWS.get(), 6);
    assert_eq!(keys(&before.ranked_apps(CPU).unwrap()), [SURGE]);
    assert_eq!(updated.count(), 5);
    assert_eq!(updated.values, expected.values);
    assert_eq!(updated.evidence, expected.evidence);
    for measure in [CPU, MEMORY] {
        assert_eq!(
            readings(&updated.ranked_apps(measure).unwrap()),
            readings(&expected.ranked_apps(measure).unwrap())
        );
    }
    for index in 0..updated.count() {
        let name = updated.place(index).name();
        assert_eq!(
            readings(&updated.ranked_groups_of(CPU, name).unwrap()),
            readings(&expected.ranked_groups_of(CPU, name).unwrap())
        );
        assert_eq!(
            readings(&updated.ranked_apps_of(CPU, name).unwrap()),
            readings(&expected.ranked_apps_of(CPU, name).unwrap())
        );
    }
}

#[test]
fn a_summary_takes_the_last_append_before_reusing_a_closed_part() {
    // Cross a minute boundary between reads. Two of the six new rows
    // belong to the part that was active on the earlier read.
    let scratch = Scratch::new("open-closed");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut reader = Reader::new();
    let first = mac.wall_ns / SECOND_NS;
    let range = first..first + 70;
    record_apps(&mut process, &mut mac, (USER_NS, 1..59), |_| {
        [Ran::Using(10), Ran::Not]
    });
    let before = ranked_apps(&mut reader, &path, range.clone(), Level::Second, CPU);
    record_apps(&mut process, &mut mac, (USER_NS, 59..65), |_| {
        [Ran::Using(20), Ran::Not]
    });
    let summary =
        |reader: &mut Reader| ranked_apps(reader, &path, range.clone(), Level::TenSeconds, CPU);
    let expected = summary(&mut Reader::new());

    super::apps::OPEN_ROWS.set(0);
    let updated = summary(&mut reader);

    assert_eq!(super::apps::OPEN_ROWS.get(), 6);
    assert_eq!(readings(&before)[0].1.sum, 580);
    assert_eq!(readings(&updated)[0].1.sum, 700);
    assert_eq!(readings(&updated), readings(&expected));
}

#[test]
fn a_replacement_between_listing_and_open_changes_the_files_revision() {
    // Replace one open part with another of the same name and tick count.
    // Resume at the file read so the reader still has the first listing.
    let write = |scratch: &Scratch, cpu| {
        let path = recording_path(&scratch.0);
        let mut mac = Mac::booted_at(MORNING);
        let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
        record_apps(&mut process, &mut mac, (USER_NS, 1..3), |_| {
            [Ran::Using(cpu), Ran::Not]
        });
        path
    };
    let scratch = Scratch::new("open-generation");
    let second = Scratch::new("open-replacement");
    let path = write(&scratch, 10);
    let other = write(&second, 30);
    let mut reader = Reader::new();
    let mut points = Points::with_apps(&[], &[CPU]);
    reader
        .read_seconds(&path, MORNING..MORNING + 120, &mut points)
        .unwrap();
    let revision = reader.files_revision();
    let mut held = reader.opens.take().pop().unwrap();
    let kept = reader.open_points.pop();
    let original = path.join("open");
    let open = crate::directory::Directory::open(&original).unwrap();
    let file = &names(&original)[0];
    std::fs::rename(other.join("open").join(file), original.join(file)).unwrap();

    let mut left = super::open_cache::POINT_BYTES_MAX;
    let (_, mut updated) = reader
        .read_opens_file(&open, (&points, false), &mut held, &mut left, kept)
        .unwrap()
        .unwrap();
    updated.seconds = MORNING..MORNING + 120;

    assert_eq!(readings(&points.ranked_apps(CPU).unwrap())[0].1.sum, 20);
    assert_eq!(readings(&updated.ranked_apps(CPU).unwrap())[0].1.sum, 60);
    assert_ne!(reader.files_revision(), revision);
}

#[test]
fn the_same_member_counts_explain_a_subtotal_at_every_level() {
    // Goal: a change in chart width cannot turn an incomplete subtotal into a measured total.
    // Method: seal one measured member with one each missing, refused and dropped. Read the
    // App, its group and Other from the ended minute, hour and day.
    use crate::second::{Absence, ENERGY_NJ};
    use crate::steps::ENERGY_STEP_NJ;
    let scratch = Scratch::new("evidence-levels");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MIDNIGHT - 2 * MINUTE - 30);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 4);
    second.processes[0].usage.values[ENERGY_NJ] = 9 * ENERGY_STEP_NJ;
    second.processes[1]
        .usage
        .withhold(ENERGY_NJ, Absence::WentBack);
    second.processes[2]
        .usage
        .withhold(ENERGY_NJ, Absence::Refused);
    second.processes[3]
        .usage
        .withhold(ENERGY_NJ, Absence::Overflow);
    assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
    mac.wait(1);
    record_apps(&mut process, &mut mac, (USER_NS, 2..191), |_| {
        [Ran::Not, Ran::Not]
    });
    for _ in 0..3 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    assert!(holds(&path, |name| matches!(name, FileName::Day { .. })));

    let expected = Evidence {
        measured: 1,
        missing: 1,
        refused: 1,
        dropped: 1,
    };
    for level in Level::ALL {
        let mut points = Points::with_apps(&[], &[ENERGY])
            .with_groups((KeyKind::Bundle, STEADY.into()), &[ENERGY]);
        Reader::new()
            .read_at(&path, MIDNIGHT - HOUR..MIDNIGHT, level, &mut points)
            .unwrap();
        let apps = points.ranked_apps(ENERGY).unwrap();
        let groups = points.ranked_groups(ENERGY).unwrap();

        assert_eq!(apps.evidence(), expected, "{level:?}");
        assert_eq!(groups.evidence(), expected, "{level:?}");
        assert_eq!(readings(&apps)[0].1.sum, 9 * ENERGY_STEP_NJ);
        let other = points.app_points(ENERGY, &[]).unwrap();
        assert_eq!(other.evidence(0, OwnerLine::Other), expected);
        let drawn = points
            .app_points(ENERGY, &[(KeyKind::Bundle, STEADY.into())])
            .unwrap();
        assert_eq!(drawn.evidence(0, OwnerLine::Drawn(0)), expected);
        assert_eq!(drawn.evidence(0, OwnerLine::Other), Evidence::default());
    }
}

#[test]
fn refused_energy_is_a_gap_in_other_while_measured_inactivity_is_zero() {
    // Goal: a chart can tell refused energy from a measured zero, even in Other.
    // Method: compare two wholly refused members, one idle and one refused, then
    // both idle, in the same open file and after its minute is sealed.
    let scratch = Scratch::new("other-refused");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=3 {
        second_at(&mut second, &mac, tick, 2);
        for row in &mut second.processes[usize::try_from(tick - 1).unwrap()..] {
            row.usage
                .withhold(crate::second::ENERGY_NJ, crate::second::Absence::Refused);
        }
        assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
        mac.wait(1);
    }
    let check = || {
        let points = app_points(
            &mut Reader::new(),
            &path,
            first..first + 3,
            Level::Second,
            (ENERGY, &[]),
        );
        assert_eq!(points.value(0, OwnerLine::Other), None);
        assert_eq!(points.value(1, OwnerLine::Other), Some(0.0));
        assert_eq!(points.value(2, OwnerLine::Other), Some(0.0));
        let counts = |measured, refused| Evidence {
            measured,
            refused,
            ..Evidence::default()
        };
        for index in 0..3 {
            let measured = u64::try_from(index).unwrap();
            assert_eq!(
                points.evidence(index, OwnerLine::Other),
                counts(measured, 2 - measured)
            );
        }
        let apps = ranked_apps(
            &mut Reader::new(),
            &path,
            first..first + 3,
            Level::Second,
            ENERGY,
        );
        assert_eq!(apps.evidence(), counts(3, 3));
        assert_eq!(readings(&apps)[0].1.evidence, counts(3, 3));
    };

    check();
    mac.wait(MINUTE);
    record_apps(&mut process, &mut mac, (USER_NS, 4..5), |_| {
        [Ran::Not, Ran::Not]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(minute_files(&path), 1);
    check();
}

#[test]
fn the_recovered_app_gets_only_the_change_between_two_named_samples() {
    // Goal: a refused lookup cannot hide later CPU or move an uncertain change to the App.
    // Method: read the same three ticks from the open file and the sealed minute.
    let scratch = Scratch::new("recovered-name");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=3 {
        second_at(&mut second, &mac, tick, 1);
        let row = &mut second.processes[0];
        row.usage.values[USER_NS] = 300_000_000;
        if tick == 1 {
            row.program = crate::second::PROGRAM_UNREAD;
            row.attribution =
                Attribution::ProgramUnread(crate::second::ProgramUnavailable::Refused);
        } else if tick == 2 {
            row.attribution = Attribution::WithheldAcrossExec;
        }
        assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
        mac.wait(1);
    }

    let read = || {
        ranked_apps(
            &mut Reader::new(),
            &path,
            first..first + 3,
            Level::Second,
            CPU,
        )
    };
    let open = read();
    mac.wait(MINUTE);
    second_at(&mut second, &mac, 4, 0);
    assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let sealed = read();

    assert!(holds(&path, |name| matches!(name, FileName::Minute { .. })));
    assert_eq!(keys(&open), [STEADY, ""]);
    assert_eq!(readings(&open)[0].1.sum, 300_000_000);
    assert_eq!(readings(&sealed), readings(&open));
}

#[test]
fn retention_removes_an_expired_surge_from_the_ranking_and_its_denominator() {
    // Goal: a chart and its App totals take the same ticks even if one span straddles expiry.
    // Method: cut through an open or sealed minute after a five-second surge and reread it.
    for start in [70, 120] {
        let scratch = Scratch::new("expiry-rank");
        let (path, first) = recording_of_a_surge(&scratch, start..start + 5);
        let mut reader = Reader::new();
        let range = first + start..first + start + 10;
        for level in [Level::Second, Level::TenSeconds] {
            super::retention_tests::retention_saved(&path, b"600", range.start + 65);
            let before = ranked_apps(&mut reader, &path, range.clone(), level, CPU);
            assert_eq!(keys(&before), [SURGE, STEADY]);

            super::retention_tests::retention_saved(&path, b"60", range.start + 65);
            let after = ranked_apps(&mut reader, &path, range.clone(), level, CPU);

            assert_eq!(keys(&after), [STEADY, SURGE], "{start} {level:?}");
            assert_eq!(after.elapsed_ns(), 5 * SECOND_NS);
            assert_eq!(readings(&after)[1].1.sum, 0);
        }
    }
}

#[test]
fn a_range_ranks_its_apps_by_their_mean_over_its_seconds() {
    // Goal: a chart by App over a range of sixteen minutes or less ranks its Apps by their mean
    // over the range's seconds, so an App that surged within the range ranks above one that
    // used more over the whole recording (decision 9).
    // Method: record two Apps for 130 seconds, Steady at 0.3 s of CPU each second and Surge at
    // a second of CPU for five seconds only, seal the ended minutes, and rank the ten seconds
    // around the surge.
    let scratch = Scratch::new("read-apps-rank");
    let (path, first) = recording_of_a_surge(&scratch, 75..80);

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::Second,
        CPU,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

#[test]
fn a_page_s_read_ranks_its_apps_from_the_files_it_reads_for_its_lines() {
    // Goal: the read of a page's lines ranks the Apps of the page's chart by App too, opening
    // each file once, since the charts of one page read their range together (decision 6).
    // Method: record two Apps for 130 seconds, Surge surging for five of them, seal the ended
    // minutes, and read the CPU line and the Apps' CPU time of ten seconds of one minute file.
    let scratch = Scratch::new("read-apps-page");
    let (path, first) = recording_of_a_surge(&scratch, 75..80);
    let mut points = Points::with_apps(&[Line::CpuBusy], &[CPU]);
    let mut reader = Reader::new();

    reader
        .read_at(&path, first + 70..first + 80, Level::Second, &mut points)
        .unwrap();

    assert_eq!(
        (
            points.count(),
            keys(&points.ranked_apps(CPU).unwrap()),
            reader.files_read()
        ),
        (10, vec![SURGE, STEADY], 1)
    );
}

#[test]
fn a_page_s_read_ranks_its_apps_under_each_measure_it_asks() {
    // Goal: the Overview, whose charts by App draw four measures, ranks the Apps of each from one
    // read that opens each file once (decision 6).
    // Method: record two Apps for 130 seconds, each process's memory and CPU time the same value,
    // Steady at 0.3 s and 300 MB each second and Surge at 1 s and 1 GB for two seconds and zero
    // otherwise, so that Surge's peak ranks it first under memory and Steady's higher mean ranks
    // it first under CPU time, though its highest second is the higher one under both. Seal the
    // ended minutes, and read ten seconds of one minute file asking for memory first and CPU time
    // second.
    let scratch = Scratch::new("read-apps-measures");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let readings_recorded = [RESIDENT_BYTES, USER_NS];
    record_programs(
        &mut process,
        &mut mac,
        (&readings_recorded, 0..130, two_apps),
        |tick| {
            let surge = if (75..77).contains(&tick) {
                SECOND_NS
            } else {
                0
            };
            [Ran::Using(300_000_000), Ran::Using(surge)]
        },
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut points = Points::with_apps(&[Line::CpuBusy], &[MEMORY, CPU]);
    let mut reader = Reader::new();

    reader
        .read_at(&path, first + 70..first + 80, Level::Second, &mut points)
        .unwrap();

    let reading = |value: f64, sum: i64| OwnerReading {
        value: Some(value),
        sum,
        known: Some(10),
        unknown: 0,
        evidence: Evidence {
            measured: 10,
            missing: 0,
            ..Evidence::default()
        },
    };
    let highest = |measure: usize| -> Vec<Option<f64>> {
        let apps = points.ranked_apps(measure).unwrap();
        apps.ranked().iter().map(|app| apps.highest(app)).collect()
    };
    assert_eq!(highest(MEMORY), [Some(1e9), Some(3e8)]);
    assert_eq!(highest(CPU), [Some(3e8), Some(1e9)]);
    let memory = [
        (SURGE, reading(1e9, 2_000_000_000)),
        (STEADY, reading(3e8, 3_000_000_000)),
    ];
    let cpu = [
        (STEADY, reading(3e8, 3_000_000_000)),
        (SURGE, reading(2e8, 2_000_000_000)),
    ];
    assert_eq!(
        (
            readings(&points.ranked_apps(MEMORY).unwrap()),
            readings(&points.ranked_apps(CPU).unwrap()),
            reader.files_read()
        ),
        (memory.to_vec(), cpu.to_vec(), 1)
    );
}

#[test]
fn a_refused_app_only_read_reports_the_missing_evidence() {
    // Goal: a partial ranking needs an explicit signal even without any machine lines.
    // Method: damage the sums of the process groups, which both levels read.
    let scratch = Scratch::new("missing-app");
    let (path, first) = recording_of_a_surge(&scratch, 60..70);
    let damaged = minute_file_of(&path, (first + MINUTE) / MINUTE);
    column_damaged(&damaged, MINUTE_MAGIC, ids::group_sums(CPU));
    let mut points = Points::with_apps(&[], &[CPU]);
    for level in [Level::Second, Level::TenSeconds] {
        Reader::new()
            .read_at(&path, first + 50..first + 70, level, &mut points)
            .unwrap();
        assert!(points.gaps().is_empty());
        assert!(points.incomplete());
    }
}

#[test]
fn a_group_cannot_claim_a_reading_for_a_missing_member() {
    // Goal: a sum nobody read never draws as one somebody did.
    // Method: give the only member's energy, which was not read, a sum of three steps.
    check_conflicting_group_sum(4);
}

/// Seal one missing energy reading, then give its group's sum the code `code`, with a checksum to
/// match. Both views must refuse that tick.
fn check_conflicting_group_sum(code: u64) {
    use crate::second::{Absence, ENERGY_NJ};
    use crate::test_files::minute_with_codes;
    let scratch = Scratch::new("conflicting-group");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 1);
    second.processes[0]
        .usage
        .withhold(ENERGY_NJ, Absence::WentBack);
    assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
    mac.wait(MINUTE);
    record_apps(&mut process, &mut mac, (USER_NS, 2..3), |_| {
        [Ran::Not, Ran::Not]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let minute = minute_file_of(&path, first / MINUTE);
    let sums = ids::group_sums(ENERGY);
    let bytes = minute_with_codes(&std::fs::read(&minute).unwrap(), sums, |codes| {
        // The layout's two codes, then the one group's sum in the one second.
        assert_eq!(codes[2..], [0]);
        codes[2] = code;
    });
    std::fs::write(&minute, bytes).unwrap();

    let mut points =
        Points::with_apps(&[], &[ENERGY]).with_groups((KeyKind::Bundle, STEADY.into()), &[ENERGY]);
    Reader::new()
        .read_at(&path, first..first + 1, Level::Second, &mut points)
        .unwrap();
    let apps = points.ranked_apps(ENERGY).unwrap();
    let groups = points.ranked_groups(ENERGY).unwrap();

    let expected = Evidence {
        refused: 1,
        ..Evidence::default()
    };
    assert_eq!(apps.evidence(), expected);
    assert_eq!(groups.evidence(), expected);
    assert!(readings(&apps).is_empty());
    assert!(readings(&groups).is_empty());
}

#[test]
fn a_minute_whose_groups_seconds_fail_their_checks_adds_no_app_and_keeps_its_lines() {
    // Goal: a minute file whose App columns fail their checks adds no App to the page, and its
    // lines read as they would (docs/recording-format.md, The minute file).
    // Method: record Steady at 0.3 s of CPU each second and Surge at a second of CPU only in
    // the second minute's first ten seconds, seal the ended minutes, flip a byte of the second
    // minute's column of the groups' CPU seconds, and read the CPU line and the Apps' CPU time of
    // the ten seconds either side of that minute's start.
    let scratch = Scratch::new("read-apps-damaged-seconds");
    let (path, first) = recording_of_a_surge(&scratch, 60..70);
    let damaged = minute_file_of(&path, (first + MINUTE) / MINUTE);
    column_damaged(&damaged, MINUTE_MAGIC, ids::group_sums(CPU));
    let mut points = Points::with_apps(&[Line::CpuBusy], &[CPU]);

    Reader::new()
        .read_at(&path, first + 50..first + 70, Level::Second, &mut points)
        .unwrap();

    let steady = OwnerReading {
        value: Some(3e8),
        sum: 3_000_000_000,
        known: Some(10),
        unknown: 0,
        evidence: Evidence {
            measured: 10,
            refused: 10,
            ..Evidence::default()
        },
    };
    let surge = OwnerReading {
        value: Some(0.0),
        sum: 0,
        known: Some(10),
        unknown: 0,
        evidence: Evidence {
            measured: 10,
            refused: 10,
            ..Evidence::default()
        },
    };
    assert_eq!(
        (
            points.gaps().is_empty(),
            points.count(),
            readings(&points.ranked_apps(CPU).unwrap())
        ),
        (true, 20, vec![(STEADY, steady), (SURGE, surge)])
    );
}

#[test]
fn a_minute_file_cut_short_marks_every_app_of_its_hour() {
    // Goal: an App whose readings a lost file may have held never looks whole.
    // Method: record Steady and Surge each second, seal the ended minutes, cut the second
    // minute's file in half, and read the Apps of the hour from the minutes left.
    let scratch = Scratch::new("read-apps-lost-minute");
    let (path, first) = recording_of_a_surge(&scratch, 0..10);
    let lost = minute_file_of(&path, (first + MINUTE) / MINUTE);
    let bytes = std::fs::read(&lost).unwrap();
    std::fs::write(&lost, &bytes[..bytes.len() / 2]).unwrap();
    let hour = first - first % HOUR;
    let mut points = Points::with_apps(&[], &[CPU]);

    Reader::new()
        .read_at(&path, hour..hour + HOUR, Level::Hour, &mut points)
        .unwrap();

    let apps = points.ranked_apps(CPU).unwrap();
    let refused: Vec<(&str, u64)> = readings(&apps)
        .into_iter()
        .map(|(app, reading)| (app, reading.evidence.refused))
        .collect();
    assert_eq!(refused, [(STEADY, 1), (SURGE, 1)]);
    let steady = [(KeyKind::Bundle, STEADY.into())];
    let drawn = points.app_points(CPU, &steady).unwrap();
    assert_eq!(drawn.evidence(0, OwnerLine::Drawn(0)).refused, 1);
}

#[test]
fn a_point_that_lost_more_processes_than_32_bits_count_still_draws_its_apps() {
    // Goal: a file that counts as many lost processes as it can does not make a chart that draws an
    // App refuse the page. Method: lose the most a second can say in two seconds of one point.
    const LOST: u32 = u32::MAX;
    let scratch = Scratch::new("read-apps-drawn-losses");
    let path = recording_path(&scratch.0);
    let second = |second: u64| {
        format!(
            "second {second}\nreading process_rows_left_out {LOST}\n\
             process 100 steady {STEADY}\nusage user_ns 100000000\n"
        )
    };
    let stated = ["cpus 1 1\nsecond 6000\n", &second(6_001), &second(6_002)].concat();
    crate::stated::write(&stated, &path).unwrap();
    let steady = [(KeyKind::Bundle, STEADY.into())];

    let points = app_points(
        &mut Reader::new(),
        &path,
        6_000..6_010,
        Level::TenSeconds,
        (CPU, &steady),
    );

    let line = OwnerLine::Drawn(0);
    assert!(points.value(0, line).is_some());
    assert_eq!(points.evidence(0, line).dropped, 2 * u64::from(LOST));
}

#[test]
fn a_point_in_which_nobody_read_a_drawn_app_has_no_value_of_it() {
    // Goal: an App that ran in a point and was never read there is unknown, not idle.
    // Method: over ten seconds, run Surge in each and Steady in one, whose change its App does not
    // take, and draw both over the ten seconds as one point.
    let scratch = Scratch::new("read-apps-drawn-unread");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 1..11), |tick| {
        let steady = if tick == 5 { Ran::Withheld } else { Ran::Not };
        [steady, Ran::Using(SECOND_NS / 2)]
    });
    let apps = [STEADY, SURGE].map(|app| (KeyKind::Bundle, app.into()));

    let points = app_points(
        &mut Reader::new(),
        &path,
        first..first + 10,
        Level::TenSeconds,
        (CPU, &apps),
    );

    assert_eq!(points.value(0, OwnerLine::Drawn(0)), None);
    assert!(points.value(0, OwnerLine::Drawn(1)).is_some());
}

#[test]
fn a_refused_second_keeps_its_place_and_has_no_app_value() {
    // Goal: an unavailable reading keeps its reason and cannot show an older value.
    // Method: record Steady and Surge each second, seal the ended minutes, flip a byte of the
    // second minute's column of the groups' CPU seconds, read the ten seconds either side of that
    // minute's start, and find the Apps' points at the last second before it and at its first.
    let scratch = Scratch::new("read-apps-index-damaged");
    let (path, first) = recording_of_a_surge(&scratch, 60..70);
    let damaged = minute_file_of(&path, (first + MINUTE) / MINUTE);
    column_damaged(&damaged, MINUTE_MAGIC, ids::group_sums(CPU));
    let mut points = Points::with_apps(&[Line::CpuBusy], &[CPU]);
    Reader::new()
        .read_at(&path, first + 50..first + 70, Level::Second, &mut points)
        .unwrap();

    let apps = points.app_points(CPU, &[]).unwrap();

    assert_eq!(
        (apps.index_at(first + 59), apps.index_at(first + 60)),
        (Some(9), Some(10))
    );
    assert_eq!(apps.value(10, OwnerLine::Other), None);
    assert_eq!(apps.evidence(10, OwnerLine::Other).refused, 1);
}

#[test]
fn the_newest_sixteen_minutes_rank_their_apps_from_the_groups_seconds() {
    // Goal: a chart by App over sixteen minutes or less ranks a sealed minute's Apps from the
    // minute file's columns of each process group's seconds, without decoding the file's
    // process rows (TASK-224 AC #8).
    // Method: record Steady at 0.3 s of CPU each second and Surge at a second of CPU for five
    // seconds, seal the ended minutes, flip a byte of the surge's minute's column of the
    // processes' CPU time, and rank the ten seconds around the surge.
    let scratch = Scratch::new("read-apps-from-seconds");
    let (path, first) = recording_of_a_surge(&scratch, 75..80);
    let damaged = minute_file_of(&path, (first + MINUTE) / MINUTE);
    column_damaged(
        &damaged,
        MINUTE_MAGIC,
        ids::row_values(RowKind::Process, USER_NS),
    );

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::Second,
        CPU,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

#[test]
fn the_apps_of_one_second_read_with_their_known_and_unknown_members() {
    // Goal: the Top apps cards rank the Apps of one second from the read of the page's range,
    // each with what it read and how many of its processes the reading knew and did not
    // (TASK-224.6 scenario 8).
    // Method: record Steady at 0.3 s of CPU each second for ten seconds, and Surge at 0.1 s
    // except in its sixth, where its change is withheld, as across an exec. Read the ten seconds
    // from the open file and rank the sixth alone.
    let scratch = Scratch::new("read-apps-second");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..10), |tick| {
        let surge = if tick == 5 {
            Ran::Withheld
        } else {
            Ran::Using(100_000_000)
        };
        [Ran::Using(300_000_000), surge]
    });
    let mut points = Points::with_apps(&[], &[CPU]);
    Reader::new()
        .read_at(&path, first..first + 10, Level::Second, &mut points)
        .unwrap();

    let apps = points.ranked_apps_in(CPU, first + 5..first + 6).unwrap();

    let readings: Vec<(&str, OwnerReading)> = apps
        .ranked()
        .iter()
        .map(|app| (std::str::from_utf8(&app.key).unwrap(), apps.reading(app)))
        .collect();
    let steady = OwnerReading {
        value: Some(300_000_000.0),
        sum: 300_000_000,
        known: Some(1),
        unknown: 0,
        evidence: Evidence {
            measured: 1,
            missing: 0,
            ..Evidence::default()
        },
    };
    let surge = OwnerReading {
        value: None,
        sum: 0,
        known: Some(0),
        unknown: 1,
        evidence: Evidence {
            measured: 0,
            missing: 1,
            ..Evidence::default()
        },
    };
    assert_eq!(readings, [(STEADY, steady), (SURGE, surge)]);
}

#[test]
fn the_apps_of_a_reading_are_those_of_the_run_that_read_it() {
    // Goal: the Apps of one reading rank the run that read it alone where two runs read its
    // second, as a page that holds the reading shows them (GLOSSARY Hold).
    // Method: record run 1 for twenty seconds, Steady at 0.3 s of CPU each, crash, set the clock
    // back ten seconds, record run 2 past the minute's end, Surge at a second of CPU each, and
    // seal, so the minute files of both runs hold second 15. Rank the Apps of run 1's reading of
    // it.
    let scratch = Scratch::new("read-apps-reading");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut run_1 = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut run_1, &mut mac, (USER_NS, 0..20), |_| {
        [Ran::Using(300_000_000), Ran::Not]
    });
    drop(run_1);
    mac.wall_ns -= 10 * SECOND_NS;
    let mut run_2 = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    record_apps(&mut run_2, &mut mac, (USER_NS, 0..60), |_| {
        [Ran::Not, Ran::Using(SECOND_NS)]
    });
    run_2.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(minute_files(&path), 2);
    let mut points = Points::with_apps(&[], &[CPU]);
    Reader::new()
        .read_at(&path, first + 15..first + 16, Level::Second, &mut points)
        .unwrap();
    let name = ReadingName {
        wall_second: first + 15,
        run: [1; 16],
        part: 0,
        tick: 15,
    };

    let apps = points.ranked_apps_of(CPU, name).unwrap();

    assert_eq!(keys(&apps), [STEADY]);
}

#[test]
fn the_held_app_and_group_rank_only_the_named_tick_of_a_repeated_second() {
    // Goal: a hold distinguishes two changes even in the same part and wall second.
    // Method: roll back the clock between full CPU and idle. Compare each hold with
    // the combined range, then repeat after sealing.
    let scratch = Scratch::new("held-tick");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 1..2), |_| {
        [Ran::Using(SECOND_NS), Ran::Not]
    });
    mac.step_wall(-1);
    record_apps(&mut process, &mut mac, (USER_NS, 2..3), |_| {
        [Ran::Using(0), Ran::Not]
    });

    let mut reader = Reader::new();
    let mut check = || {
        let mut points =
            Points::with_apps(&[], &[CPU]).with_groups((KeyKind::Bundle, STEADY.into()), &[CPU]);
        reader
            .read_at(&path, first..first + 1, Level::Second, &mut points)
            .unwrap();
        let both = points.ranked_apps(CPU).unwrap();
        assert_eq!(points.app_points(CPU, &[]).unwrap().ticks(0), 2);
        assert_eq!(readings(&both)[0].1.value, Some(500_000_000.0));
        for (tick, value) in [(1, 1e9), (2, 0.0)] {
            let name = ReadingName {
                wall_second: first,
                run: [1; 16],
                part: 0,
                tick,
            };
            let apps = points.ranked_apps_of(CPU, name).unwrap();
            let groups = points.ranked_groups_of(CPU, name).unwrap();
            assert_eq!(apps.elapsed_ns(), SECOND_NS);
            assert_eq!(readings(&apps)[0].1.value, Some(value));
            assert_eq!(readings(&groups)[0].1.value, Some(value));
        }
    };
    check();
    mac.wait(MINUTE);
    record_apps(&mut process, &mut mac, (USER_NS, 3..4), |_| {
        [Ran::Not, Ran::Not]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert_eq!(minute_files(&path), 1);
    check();
}

/// The count of minute files the recording at `path` holds.
fn minute_files(path: &Path) -> usize {
    let named = files(path)
        .into_iter()
        .map(|(directory, name)| name_parse(&directory, &name));
    named
        .filter(|name| matches!(name, Ok(FileName::Minute { .. })))
        .count()
}

#[test]
fn the_apps_of_seconds_past_the_read_rank_none() {
    // Goal: the Apps of seconds the read did not take rank none, as a page asks of a second past
    // the read, rather than stopping the program (TASK-224.6 review, finding S2).
    // Method: record Steady and Surge for ten seconds, read them, and rank the Apps of a second
    // ten seconds past the read.
    let scratch = Scratch::new("read-apps-past");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..10), |_| {
        [Ran::Using(300_000_000), Ran::Using(100_000_000)]
    });
    let mut points = Points::with_apps(&[], &[CPU]);
    Reader::new()
        .read_at(&path, first..first + 10, Level::Second, &mut points)
        .unwrap();

    let apps = points.ranked_apps_in(CPU, first + 20..first + 21).unwrap();

    assert_eq!(keys(&apps), Vec::<&str>::new());
}

#[test]
fn an_app_ranked_from_the_summaries_counts_each_measured_member() {
    // Goal: a summarized App keeps the same member count as the exact read.
    // Method: record Steady's CPU time for 130 seconds, seal the ended minutes, and rank ten
    // seconds of the first sealed minute at the ten-second level.
    let scratch = Scratch::new("read-apps-span-known");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |_| {
        [Ran::Using(300_000_000), Ran::Not]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 10..first + 20,
        Level::TenSeconds,
        CPU,
    );

    let known: Vec<Option<u64>> = apps
        .ranked()
        .iter()
        .map(|app| apps.reading(app).known)
        .collect();
    assert_eq!(known, [Some(10)]);
}

#[test]
fn an_app_ranked_over_a_whole_minute_file_knows_its_processes_of_every_second() {
    // Goal: an App ranked at the second level over a range that holds a minute file whole, which
    // ranks it from the file's summary of the App, reads the count of its processes over the
    // minute, as a range that holds part of the file reads it over that part.
    // Method: record Steady's CPU time, one process, for 130 seconds, seal the ended minutes, and
    // rank the whole of the second minute at the second level.
    let scratch = Scratch::new("read-apps-whole-known");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |_| {
        [Ran::Using(300_000_000), Ran::Not]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + MINUTE..first + 2 * MINUTE,
        Level::Second,
        CPU,
    );

    let known: Vec<Option<u64>> = apps
        .ranked()
        .iter()
        .map(|app| apps.reading(app).known)
        .collect();
    assert_eq!(known, [Some(MINUTE)]);
}

#[test]
fn an_impossible_withheld_time_recovers_the_exact_app_ranking() {
    // Goal: a refused App summary cannot hide an App measured in the exact rows.
    // Method: record Steady withheld in seconds 10 to 19 and Surge running for 130 seconds, seal
    // the ended minutes, move the first minute's second span's elapsed time to its third, every
    // CRC made to match, and rank the second span at the ten-second level.
    let scratch = Scratch::new("read-apps-withheld-past-span");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |tick| {
        let steady = if (10..20).contains(&tick) {
            Ran::Withheld
        } else {
            Ran::Using(300_000_000)
        };
        [steady, Ran::Using(100_000_000)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let file = minute_file_of(&path, first / MINUTE);
    let crafted = minute_with_header(&std::fs::read(&file).unwrap(), |header| {
        header.spans[2].elapsed_ns += header.spans[1].elapsed_ns;
        header.spans[1].elapsed_ns = 0;
    });
    std::fs::write(&file, crafted).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 10..first + 20,
        Level::TenSeconds,
        CPU,
    );

    let exact = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 10..first + 20,
        Level::Second,
        CPU,
    );
    assert!(!keys(&exact).is_empty());
    assert_eq!(keys(&apps), keys(&exact));
    for (app, second) in apps.ranked().iter().zip(exact.ranked()) {
        assert_eq!(apps.reading(app), exact.reading(second));
    }
}

#[test]
fn an_open_file_whose_elapsed_times_pass_a_u64_adds_no_app() {
    // Goal: an open file whose ticks of one second add up to an elapsed time past a u64, which
    // only a hand or a fault makes, adds no App to the read rather than stopping the program
    // (TASK-224.6 review, finding S1).
    // Method: record Steady's first tick, then two ticks in the next wall second, each with the
    // largest elapsed time, and rank the read's Apps.
    let scratch = Scratch::new("read-apps-elapsed-past-u64");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..1), |_| {
        [Ran::Using(300_000_000), Ran::Not]
    });
    let mut second = Second::new();
    for tick in 1..3 {
        second_at(&mut second, &mac, tick, 0);
        second.tick.elapsed_ns = Some(u64::MAX);
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: 100,
                unique_id: 100,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: 0,
            usage: Usage::read([0; PROCESS_READINGS]),
            attribution: Attribution::App,
        });
        assert_eq!(process.appender.append(&second, two_apps), Outcome::Written);
    }

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first..first + 2,
        Level::Second,
        CPU,
    );

    assert_eq!(keys(&apps), Vec::<&str>::new());
}

#[test]
fn an_app_that_ran_only_outside_the_range_is_not_ranked() {
    // Goal: a chart by App lists only the Apps that ran within its range.
    // Method: record Steady for 130 seconds and Surge for five of them, seal the ended
    // minutes, and rank ten seconds after Surge stopped.
    let scratch = Scratch::new("read-apps-absent");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |tick| {
        let surge = if (75..80).contains(&tick) {
            Ran::Using(SECOND_NS)
        } else {
            Ran::Not
        };
        [Ran::Using(300_000_000), surge]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 100..first + 110,
        Level::Second,
        CPU,
    );

    assert_eq!(keys(&apps), [STEADY]);
}

#[test]
fn an_app_ranks_by_its_mean_over_the_seconds_its_share_was_known() {
    // Goal: an App whose share of some seconds was withheld, as across an exec, ranks by its
    // mean over the other seconds, so the withheld seconds do not pull it down
    // (docs/recording-format.md, Summaries).
    // Method: record Steady at 0.5 s of CPU each second and Surge at 0.6 s every other second,
    // its share withheld in the seconds between, seal the ended minutes, and rank ten seconds.
    // Surge's sum is the smaller and its mean the larger.
    let scratch = Scratch::new("read-apps-withheld");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |tick| {
        let surge = if tick % 2 == 0 {
            Ran::Using(600_000_000)
        } else {
            Ran::Withheld
        };
        [Ran::Using(500_000_000), surge]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::Second,
        CPU,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

#[test]
fn the_open_minute_s_seconds_rank_as_the_sealed_ones_do() {
    // Goal: the newest minute, which no seal has taken yet, ranks its Apps as a sealed minute
    // would, so a chart by App of the newest seconds ranks the App that surged in them first
    // (decision 9, "the open minute's seconds count as well").
    // Method: record 130 seconds, Surge at a second of CPU for five of the last ten only, seal
    // the ended minutes, which leaves the last ten seconds in an open file, and rank them.
    let scratch = Scratch::new("read-apps-open");
    let (path, first) = recording_of_a_surge(&scratch, 122..127);

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 120..first + 130,
        Level::Second,
        CPU,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

#[test]
fn a_reader_that_reads_the_open_minutes_as_they_grow_gives_what_a_new_reader_gives() {
    // Goal: a chart that reads the open minutes each second, through a reader that keeps what it
    // read of them, draws and ranks the Apps as a reader that reads each minute whole does, though
    // an App that starts mid-minute ranks before one already there by key, and a minute's seal
    // hands what the reader kept of it to the next minute.
    // Method: record 70 seconds across a minute's end, Surge throughout and Steady from the 25th,
    // read them through one reader after every ten, seal the first minute, record into a third
    // minute, and compare the reader's read with a new reader's.
    let scratch = Scratch::new("read-apps-growing");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let ran = |tick: u64| {
        let steady = if tick >= 25 {
            Ran::Using(300_000_000)
        } else {
            Ran::Not
        };
        [steady, Ran::Using(SECOND_NS)]
    };
    let drawn = [(KeyKind::Bundle, SURGE.as_bytes().to_vec())];
    let seconds = first..first + 130;
    let mut reader = Reader::new();
    for start in (0..70).step_by(10) {
        record_apps(&mut process, &mut mac, (USER_NS, start..start + 10), ran);
        app_points(
            &mut reader,
            &path,
            seconds.clone(),
            Level::Second,
            (CPU, &drawn),
        );
    }
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 70..130), ran);

    let kept = app_points(
        &mut reader,
        &path,
        seconds.clone(),
        Level::Second,
        (CPU, &drawn),
    );
    let kept_apps = ranked_apps(&mut reader, &path, seconds.clone(), Level::Second, CPU);

    let mut new_reader = Reader::new();
    let whole = app_points(
        &mut new_reader,
        &path,
        seconds.clone(),
        Level::Second,
        (CPU, &drawn),
    );
    let whole_apps = ranked_apps(&mut new_reader, &path, seconds, Level::Second, CPU);
    assert!(holds(&path, |name| matches!(name, FileName::Minute { .. })));
    assert_eq!(drawn_and_other(&kept), drawn_and_other(&whole));
    assert_eq!(kept_apps.ranked(), whole_apps.ranked());
    assert_eq!(keys(&whole_apps), [SURGE, STEADY]);
}

#[test]
fn a_reader_reads_a_minute_it_never_read_from_its_start_though_it_read_part_of_a_sealed_one() {
    // Goal: a reader that read part of a minute that has since sealed reads the next minute it
    // meets from that minute's start, though it reads it into what it kept of the sealed one.
    // Method: record ten seconds and read them, record on into a third minute and seal the
    // first, so the second minute holds more than the reader read of the first, and compare the
    // reader's read with a new reader's.
    let scratch = Scratch::new("read-apps-handed-on");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let ran = |_| [Ran::Using(300_000_000), Ran::Using(SECOND_NS)];
    let drawn = [(KeyKind::Bundle, SURGE.as_bytes().to_vec())];
    let seconds = first..first + 130;
    let mut reader = Reader::new();
    record_apps(&mut process, &mut mac, (USER_NS, 0..10), ran);
    app_points(
        &mut reader,
        &path,
        seconds.clone(),
        Level::Second,
        (CPU, &drawn),
    );
    record_apps(&mut process, &mut mac, (USER_NS, 10..70), ran);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 70..130), ran);

    let kept = app_points(
        &mut reader,
        &path,
        seconds.clone(),
        Level::Second,
        (CPU, &drawn),
    );

    let whole = app_points(
        &mut Reader::new(),
        &path,
        seconds,
        Level::Second,
        (CPU, &drawn),
    );
    assert_eq!(drawn_and_other(&kept), drawn_and_other(&whole));
}

#[test]
fn an_app_spiking_in_the_open_minute_ranks_first_over_the_last_hour_at_ten_seconds() {
    // Goal: a chart by App of the last hour, which reads ten-second spans, ranks first an App
    // whose use lies only in the open minute's last seconds, since the open minute's seconds
    // count as well at every level (TASK-224 AC #8; decision 9).
    // Method: record 130 seconds, Steady at a tenth of a core throughout and Surge at four
    // cores for five of the last ten only, seal the ended minutes, which leaves the last ten
    // seconds in an open file, and rank the hour ending at the newest second at ten seconds.
    let scratch = Scratch::new("read-apps-open-hour");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |tick| {
        let surge_ns = if (122..127).contains(&tick) {
            4_000_000_000
        } else {
            0
        };
        [Ran::Using(100_000_000), Ran::Using(surge_ns)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 130 - HOUR..first + 130,
        Level::TenSeconds,
        CPU,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

macro_rules! ranks_by_the_mean_cases {
    ($($name:ident: $measure:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a chart of power or disk by App ranks its Apps by their mean over the
                // range, as CPU does, so a short burst does not outrank an App that used more
                // over the range (decision 9, "the mean for CPU, power and disk").
                // Method: record each of the measure's readings, Steady at 300 million each
                // second and Surge at a billion for two seconds and nothing otherwise, so
                // Steady's mean is the higher and Surge's peak the higher. Seal the ended
                // minutes, and rank ten seconds that hold Surge's burst.
                let scratch = Scratch::new("read-apps-mean");
                let path = recording_path(&scratch.0);
                let mut mac = Mac::booted_at(MORNING);
                let first = mac.wall_ns / SECOND_NS;
                let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
                let readings = MEASURES[$measure].readings;
                record_programs(&mut process, &mut mac, (readings, 0..130, two_apps), |tick| {
                    let surge = if (75..77).contains(&tick) { SECOND_NS } else { 0 };
                    [Ran::Using(300_000_000), Ran::Using(surge)]
                });
                process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

                let apps = ranked_apps(
                    &mut Reader::new(),
                    &path,
                    first + 70..first + 80,
                    Level::Second,
                    $measure,
                );

                assert_eq!(keys(&apps), [STEADY, SURGE]);
            }
        )*
    };
}

ranks_by_the_mean_cases! {
    disk_ranks_by_the_mean_over_the_range: DISK;
    disk_reads_rank_by_the_mean_over_the_range: DISK_READ;
    disk_writes_rank_by_the_mean_over_the_range: DISK_WRITTEN;
    power_ranks_by_the_mean_over_the_range: ENERGY;
}

#[test]
fn memory_ranks_by_the_highest_reading_in_the_range() {
    // Goal: a chart of memory by App ranks its Apps by their highest reading over the range,
    // so an App whose memory peaked ranks above one that held more on average (decision 9,
    // "the highest for memory").
    // Method: record Steady at 500 MB resident each second and Surge at 100 MB but for three
    // seconds at 800 MB, seal the ended minutes, and rank ten seconds that hold the peak.
    let scratch = Scratch::new("read-apps-memory");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (RESIDENT_BYTES, 0..130), |tick| {
        let surge_bytes = if (75..78).contains(&tick) {
            800 << 20
        } else {
            100 << 20
        };
        [Ran::Using(500 << 20), Ran::Using(surge_bytes)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::Second,
        MEMORY,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

#[test]
fn memory_of_an_ended_hour_ranks_by_the_highest_reading_its_hour_file_keeps() {
    // Goal: a chart of memory by App at the minute level ranks an ended hour's Apps by their
    // highest reading, which the hour file keeps in its frames rather than its rankings
    // (decision 9; docs/recording-format.md, Hour and day files).
    // Method: record from 10:57 to past 11:00, Steady at 500 MB resident each second and Surge
    // at 100 MB but for three seconds of 10:58 at 800 MB, seal, which builds hour 10's file, and
    // rank 10:58 at the minute level.
    let scratch = Scratch::new("read-apps-hour-memory");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING + 56 * MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (RESIDENT_BYTES, 0..200), |tick| {
        let surge_bytes = if (75..78).contains(&tick) {
            800 << 20
        } else {
            100 << 20
        };
        [Ran::Using(500 << 20), Ran::Using(surge_bytes)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(holds(&path, |name| matches!(name, FileName::Hour { .. })));

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        MORNING + 58 * MINUTE..MORNING + 59 * MINUTE,
        Level::Minute,
        MEMORY,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

#[test]
fn a_range_read_at_the_second_level_ranks_apps_under_a_measure_the_overview_does_not_draw() {
    // Goal: a chart by App over sixteen minutes or less ranks its Apps under every measure from
    // the seconds, not only under the Overview's four, since a minute file keeps each process
    // group's seconds under every measure (decision 9; docs/recording-format.md, The minute
    // file).
    // Method: record Steady reading 300 kB from disk each second and Surge 1 MB for five seconds
    // only, seal the ended minutes, and rank ten seconds that hold the surge at the second level
    // by the bytes read.
    let scratch = Scratch::new("read-apps-rows");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (DISK_READ_BYTES, 0..130), |tick| {
        let surge_bytes = if (75..80).contains(&tick) {
            1_000_000
        } else {
            0
        };
        [Ran::Using(300_000), Ran::Using(surge_bytes)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::Second,
        DISK_READ,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

macro_rules! owner_columns_damaged_cases {
    ($($name:ident: $damaged:expr => $read:expr, $written:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a chart by App over sixteen minutes or less ranks its Apps from a minute
                // file's process groups' seconds under its measure wherever that column passes
                // its checks, whatever another column holds, the process rows' included, and
                // draws a gap where it fails, since a read checks only the columns it reads
                // (docs/recording-format.md, The minute file).
                // Method: record Steady reading and writing 300 kB and using as much CPU time
                // each second and Surge 1 MB for five seconds only, seal the ended minutes, flip
                // a byte of a column of the second minute, and rank ten seconds of that minute
                // that hold the surge at the second level by the bytes read and by the bytes
                // written in one read.
                let scratch = Scratch::new("read-apps-owner-columns-damaged");
                let path = recording_path(&scratch.0);
                let mut mac = Mac::booted_at(MORNING);
                let first = mac.wall_ns / SECOND_NS;
                let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
                let readings = [DISK_READ_BYTES, DISK_WRITTEN_BYTES, USER_NS];
                record_programs(
                    &mut process,
                    &mut mac,
                    (&readings, 0..130, two_apps),
                    |tick| {
                        let surge = if (75..80).contains(&tick) { 1_000_000 } else { 0 };
                        [Ran::Using(300_000), Ran::Using(surge)]
                    },
                );
                process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
                let damaged = minute_file_of(&path, (first + MINUTE) / MINUTE);
                column_damaged(&damaged, MINUTE_MAGIC, $damaged);
                let mut points = Points::with_apps(&[], &[DISK_READ, DISK_WRITTEN]);

                Reader::new()
                    .read_at(&path, first + 70..first + 80, Level::Second, &mut points)
                    .unwrap();

                let read: &[&str] = $read;
                let written: &[&str] = $written;
                assert_eq!(keys(&points.ranked_apps(DISK_READ).unwrap()), read);
                assert_eq!(keys(&points.ranked_apps(DISK_WRITTEN).unwrap()), written);
            }
        )*
    };
}

owner_columns_damaged_cases! {
    a_read_of_the_apps_seconds_ranks_every_measure_where_the_column_of_another_fails:
        ids::group_sums(CPU) => &[SURGE, STEADY], &[SURGE, STEADY];
    a_read_of_the_apps_seconds_ranks_the_bytes_read_where_the_column_of_the_bytes_written_fails:
        ids::group_sums(DISK_WRITTEN) => &[SURGE, STEADY], &[];
    a_read_of_the_apps_seconds_ranks_the_bytes_written_where_the_column_of_the_bytes_read_fails:
        ids::group_sums(DISK_READ) => &[], &[SURGE, STEADY];
    a_read_of_the_apps_seconds_ranks_every_measure_where_a_column_of_the_process_readings_fails:
        ids::row_values(RowKind::Process, DISK_READ_BYTES) => &[SURGE, STEADY], &[SURGE, STEADY];
    a_read_of_the_apps_seconds_ranks_every_measure_where_the_column_placing_the_rows_fails:
        ids::row_seconds(RowKind::Process) => &[SURGE, STEADY], &[SURGE, STEADY];
    a_read_of_the_apps_seconds_ranks_every_measure_where_the_column_of_the_processes_fails:
        ids::PROCESSES => &[SURGE, STEADY], &[SURGE, STEADY];
}

#[test]
fn a_range_read_at_ten_seconds_ranks_from_the_minute_summaries() {
    // Goal: a chart by App over a range longer than sixteen minutes ranks its Apps from the
    // minute files' ten-second summaries, which keep every measure, while their seconds keep
    // only the Overview's four (decision 9).
    // Method: record Steady reading 300 kB from disk each second and Surge 1 MB for five
    // seconds only, seal the ended minutes, and rank ten seconds that hold the surge at the
    // ten-second level by the bytes read.
    let scratch = Scratch::new("read-apps-spans");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (DISK_READ_BYTES, 0..130), |tick| {
        let surge_bytes = if (75..80).contains(&tick) {
            1_000_000
        } else {
            0
        };
        [Ran::Using(300_000), Ran::Using(surge_bytes)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::TenSeconds,
        DISK_READ,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

#[test]
fn an_app_s_highest_stretch_is_of_every_file_and_span_that_holds_it() {
    // Goal: a chart learns how high an App stands at its highest point, whether a point holds
    // several spans, lies across two files or is a part of one span, which then counts whole.
    // Method: record Steady at 0.3 s of CPU each second and Surge at a second of CPU for the five
    // seconds on each side of a minute's end, seal the ended minutes, and read stretches shorter
    // than a file, longer than one and than the recording, and shorter than a span.
    let scratch = Scratch::new("read-apps-stretch-means");
    let (path, first) = recording_of_a_surge(&scratch, 55..65);
    let means = |level, stretch_seconds| {
        let seconds = first..first + 120;
        let mut points = Points::with_apps(&[], &[CPU]);
        let mut reader = Reader::new();
        reader
            .read_at(&path, seconds.clone(), level, &mut points)
            .unwrap();
        let apps = points.question(By::App).unwrap();
        let means = points.stretch_means_in(apps, CPU, (seconds, stretch_seconds));
        let means = means.unwrap().into_values();
        means.map(|mean| (mean / 1e7).round()).collect::<Vec<_>>()
    };

    // Each in percent of a core, Steady's first.
    assert_eq!(means(Level::TenSeconds, 10), [30.0, 50.0]);
    assert_eq!(means(Level::TenSeconds, 60), [30.0, 8.0]);
    // The two minutes recorded of ten.
    assert_eq!(means(Level::TenSeconds, 600), [30.0, 8.0]);
    assert_eq!(means(Level::Minute, 10), [180.0, 50.0]);
}

#[test]
fn six_minutes_of_four_hundred_apps_fit_within_a_quarter_mib() {
    // Read one tick per minute from an ended hour. Even without counting the keys and
    // indexes, a full summary and its index for every App and minute nearly fill this limit.
    let scratch = Scratch::new("hour-app-storage");
    let path = recording_path(&scratch.0);
    let first = MORNING + 54 * MINUTE;
    let mut mac = Mac::booted_at(first - MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=6 {
        second_at(&mut second, &mac, tick, 400);
        for (index, row) in second.processes.iter_mut().enumerate() {
            row.program = u32::try_from(index).unwrap();
        }
        assert_eq!(
            process.appender.append(&second, many_apps),
            Outcome::Written
        );
        mac.wait(MINUTE);
    }
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(holds(&path, |name| matches!(name, FileName::Hour { .. })));

    let mut points = Points::with_apps(&[], &[MEMORY]);
    Reader::new()
        .read_at(&path, first..MORNING + HOUR, Level::Minute, &mut points)
        .unwrap();
    let bytes = points
        .owners
        .iter()
        .map(|file| file.kept_bytes())
        .sum::<usize>();

    assert_eq!(points.count(), 6);
    let ranked = points.ranked_apps(MEMORY).unwrap();
    assert_eq!(ranked.ranked().len(), 400);
    assert_eq!(ranked.evidence().measured, 2_400);
    assert!(bytes <= 256 * 1024, "kept {bytes} bytes");
}

#[test]
fn an_ended_hour_ranks_from_its_hour_file() {
    // Goal: a chart by App at the minute level ranks an ended hour's Apps from its hour file,
    // which replaces the hour's minute files (docs/recording-format.md, Which file a reader
    // takes).
    // Method: record from 10:57 to past 11:00, Steady reading 300 kB from disk each second and
    // Surge 10 MB for five seconds of 10:58 only, seal, which builds hour 10's file, and rank
    // 10:58 at the minute level by the bytes read.
    let scratch = Scratch::new("read-apps-hour");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING + 56 * MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (DISK_READ_BYTES, 0..200), |tick| {
        let surge_bytes = if (75..80).contains(&tick) {
            10_000_000
        } else {
            0
        };
        [Ran::Using(300_000), Ran::Using(surge_bytes)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(holds(&path, |name| matches!(name, FileName::Hour { .. })));

    let apps = ranked_apps(
        &mut Reader::new(),
        &path,
        MORNING + 58 * MINUTE..MORNING + 59 * MINUTE,
        Level::Minute,
        DISK_READ,
    );

    assert_eq!(keys(&apps), [SURGE, STEADY]);
}

#[test]
fn an_open_file_left_beside_its_minute_file_adds_nothing_to_an_hour_file_s_apps() {
    // Goal: an open file left after its seal renamed its minute file in, as when deleting it
    // fails until the hour's file is built from the minute files, adds nothing to the Apps a read
    // takes from that hour file, since a minute file replaces the open file of its minute, run
    // and part whether or not the read took the minute file (docs/recording-format.md, Which file
    // a reader takes).
    // Method: record from 10:56 to past 11:00 as `an_ended_hour_ranks_from_its_hour_file` does,
    // copy 10:58's open file before the seal, seal, which builds hour 10's file and deletes the
    // open file, rank 10:58 at the minute level, put the copy back, and rank it again.
    let scratch = Scratch::new("read-apps-hour-open-left");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING + 56 * MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (DISK_READ_BYTES, 0..200), |tick| {
        let surge_bytes = if (75..80).contains(&tick) {
            10_000_000
        } else {
            0
        };
        [Ran::Using(300_000), Ran::Using(surge_bytes)]
    });
    let open = path.join("open");
    let (name, bytes) = open_file_of_minute(&open, (MORNING + 58 * MINUTE) / MINUTE);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(holds(&path, |name| matches!(name, FileName::Hour { .. })));
    assert!(!open.join(&name).exists());
    let range = MORNING + 58 * MINUTE..MORNING + 59 * MINUTE;
    let sealed = ranked_apps(
        &mut Reader::new(),
        &path,
        range.clone(),
        Level::Minute,
        DISK_READ,
    );

    std::fs::write(open.join(&name), bytes).unwrap();
    let apps = ranked_apps(&mut Reader::new(), &path, range, Level::Minute, DISK_READ);

    assert_eq!(readings(&apps), readings(&sealed));
}

#[test]
fn an_ended_day_ranks_from_its_day_file_alone() {
    // Goal: a chart by App at the hour level reads an ended day from its day file, not from the
    // hour files it replaces (docs/recording-format.md, Which file a reader takes).
    // Method: record hour 22 into its last seconds, Surge reading 100 MB from disk for five of
    // them, crash, record again from 23:58 past midnight, and seal, which builds the files of
    // hours 22 and 23 and the day's; then rank the day's last two hours at the hour level by
    // the bytes read, and count the files the read opened.
    let scratch = Scratch::new("read-apps-day");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MIDNIGHT - HOUR - 2 * MINUTE - 30);
    let mut first = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut first, &mut mac, (DISK_READ_BYTES, 0..90), |tick| {
        let surge_bytes = if (40..45).contains(&tick) {
            100_000_000
        } else {
            0
        };
        [Ran::Using(300_000), Ran::Using(surge_bytes)]
    });
    drop(first);
    mac.wait(58 * MINUTE);
    let mut second = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    record_apps(
        &mut second,
        &mut mac,
        (DISK_READ_BYTES, 0..5 * MINUTE),
        |_| [Ran::Using(300_000), Ran::Not],
    );
    for _ in 0..3 {
        second.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    assert!(holds(&path, |name| matches!(name, FileName::Day { .. })));
    let mut reader = Reader::new();

    let apps = ranked_apps(
        &mut reader,
        &path,
        MIDNIGHT - 2 * HOUR..MIDNIGHT,
        Level::Hour,
        DISK_READ,
    );

    assert_eq!((keys(&apps), reader.files_read()), (vec![SURGE, STEADY], 1));
}

#[test]
fn a_chart_by_app_draws_its_drawn_apps_and_the_others_together_second_by_second() {
    // Goal: a chart by App over sixteen minutes or less draws each App it draws at each second's
    // rate, and every other App together as one Other line, so the lines add up to the Apps' use.
    // Method: record Steady at 0.3 s of CPU each second and Surge at a second of CPU for five
    // seconds only, seal the ended minutes, and read ten seconds around the surge with Surge
    // drawn and Steady left to Other.
    let scratch = Scratch::new("read-app-points");
    let (path, first) = recording_of_a_surge(&scratch, 75..80);
    let drawn = [(KeyKind::Bundle, SURGE.as_bytes().to_vec())];

    let points = app_points(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::Second,
        (CPU, &drawn),
    );

    let surge = |second: u64| if second >= 75 { 1e9 } else { 0.0 };
    let expected: Vec<_> = (70..80)
        .map(|second| (first + second, Some(surge(second)), Some(3e8)))
        .collect();
    assert_eq!(drawn_and_other(&points), expected);
}

#[test]
fn a_chart_by_app_at_ten_seconds_draws_each_span_s_mean() {
    // Goal: a chart by App over more than sixteen minutes draws each App at its mean over each
    // ten-second span, from the minute files' App summaries.
    // Method: record Steady at 0.3 s of CPU each second and Surge at a second of CPU for five
    // seconds only, seal the ended minutes, and read three ten-second spans at the ten-second
    // level with Surge drawn.
    let scratch = Scratch::new("read-app-points-spans");
    let (path, first) = recording_of_a_surge(&scratch, 75..80);
    let drawn = [(KeyKind::Bundle, SURGE.as_bytes().to_vec())];

    let points = app_points(
        &mut Reader::new(),
        &path,
        first + 60..first + 90,
        Level::TenSeconds,
        (CPU, &drawn),
    );

    assert_eq!(
        drawn_and_other(&points),
        [
            (first + 60, Some(0.0), Some(3e8)),
            (first + 70, Some(5e8), Some(3e8)),
            (first + 80, Some(0.0), Some(3e8)),
        ]
    );
}

#[test]
fn a_read_at_ten_seconds_of_no_line_holds_each_span_of_the_apps_it_ranks() {
    // Goal: a read that ranks the Apps and asks no line, as the Apps page's does, holds each span
    // whose seconds hold the Apps' readings, from the minute files and the open file alike, as a
    // read at the second level holds each second, so the page finds the newest span.
    // Method: record two Apps for 130 seconds, seal the ended minutes, which leaves the last ten
    // seconds in the open file, and read the last seventy seconds at ten seconds by CPU time.
    let scratch = Scratch::new("read-app-spans-no-line");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |_| {
        [Ran::Using(300_000_000), Ran::Using(SECOND_NS)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut points = Points::with_apps(&[], &[CPU]);

    Reader::new()
        .read_at(
            &path,
            first + 60..first + 130,
            Level::TenSeconds,
            &mut points,
        )
        .unwrap();

    let spans: Vec<_> = (0..points.count())
        .map(|index| points.wall_second(index))
        .collect();
    let expected: Vec<_> = (60..130).step_by(10).map(|second| first + second).collect();
    assert_eq!(spans, expected);
}

#[test]
fn a_read_at_ten_seconds_holds_no_span_of_a_minute_file_that_holds_no_second_of_it() {
    // Goal: a read of the Apps at ten seconds holds only the spans whose seconds the files hold,
    // so where a run stopped early in a minute, the newest span holds its newest second rather
    // than the minute's end, which the minute file keeps no second of.
    // Method: record two Apps for 63 seconds, stop, start the next run a minute later, which
    // seals the stopped run's minutes, and read the second minute at ten seconds by CPU time.
    let scratch = Scratch::new("read-app-spans-stopped");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..63), |_| {
        [Ran::Using(300_000_000), Ran::Using(SECOND_NS)]
    });
    drop(process);
    mac.wait(60);
    Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    let mut points = Points::with_apps(&[], &[CPU]);

    Reader::new()
        .read_at(
            &path,
            first + 60..first + 120,
            Level::TenSeconds,
            &mut points,
        )
        .unwrap();

    let spans: Vec<_> = (0..points.count())
        .map(|index| points.wall_second(index))
        .collect();
    assert_eq!(spans, [first + 60]);
}

#[test]
fn an_hour_file_s_minutes_draw_as_the_spans_of_the_chart_s_level() {
    // Goal: a chart by App at ten minutes draws each ten-minute span of an ended hour as one
    // point, though the hour file keeps its Apps by the minute (docs/recording-format.md, Hour
    // and day files).
    // Method: record from 10:57 to past 11:00, Steady reading 300 kB from disk each second and
    // Surge 1 MB, seal, which builds hour 10's file, and read 10:50 to 11:00 at ten minutes with
    // Steady drawn.
    let scratch = Scratch::new("read-app-points-hour");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING + 56 * MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (DISK_READ_BYTES, 0..200), |_| {
        [Ran::Using(300_000), Ran::Using(1_000_000)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!(holds(&path, |name| matches!(name, FileName::Hour { .. })));
    let drawn = [(KeyKind::Bundle, STEADY.as_bytes().to_vec())];

    let points = app_points(
        &mut Reader::new(),
        &path,
        MORNING + 50 * MINUTE..MORNING + HOUR,
        Level::TenMinutes,
        (DISK_READ, &drawn),
    );

    assert_eq!(
        drawn_and_other(&points),
        [(MORNING + 50 * MINUTE, Some(300_000.0), Some(1_000_000.0))]
    );
}

#[test]
fn an_open_file_whose_wall_clock_went_back_draws_each_app_reading_at_its_own_second() {
    // Goal: the App readings of an open file whose seconds go back in wall time, which only a
    // hand or a fault writes since the collector opens a new part there, each draw at the second
    // their tick was taken in rather than in the order of the ticks.
    // Method: record a second to make the open file, write the file again with Steady at 100 MB
    // resident in its second second and then at 300 MB in its first, in that tick order, and
    // read the memory of its first second alone with Steady drawn.
    let scratch = Scratch::new("read-apps-wall-back");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (RESIDENT_BYTES, 0..1), |_| {
        [Ran::Using(1 << 20), Ran::Not]
    });
    let open = path.join("open");
    let (name, bytes) = open_file_of_minute(&open, first / MINUTE);
    let mut decoded = DecodedFile::new();
    OpenFileReader::new().read(bytes.as_slice(), &mut decoded);
    let mut writer = OpenFileWriter::new();
    let mut written = Vec::new();
    writer
        .begin(&open_header(&decoded.tables), &mut written)
        .unwrap();
    let mut second = Second::new();
    for (tick, wall_second, resident) in [(1, first + 1, 100 << 20), (2, first, 300 << 20)] {
        second_at(&mut second, &mac, tick, 0);
        second.tick.wall_ns = wall_second * SECOND_NS;
        let mut values = [0; PROCESS_READINGS];
        values[RESIDENT_BYTES] = resident;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: 100,
                unique_id: 100,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: 0,
            usage: Usage::read(values),
            attribution: Attribution::App,
        });
        let appended = writer.append(&second, two_apps, &mut written).unwrap();
        assert!(matches!(appended, Appended::Written));
    }
    std::fs::write(open.join(&name), written).unwrap();
    let drawn = [(KeyKind::Bundle, STEADY.as_bytes().to_vec())];

    let points = app_points(
        &mut Reader::new(),
        &path,
        first..first + 1,
        Level::Second,
        (MEMORY, &drawn),
    );

    assert_eq!(
        drawn_and_other(&points),
        vec![(first, Some(f64::from(300 << 20)), None)]
    );
}

#[test]
fn a_chart_by_app_draws_each_drawn_app_on_its_own_line() {
    // Goal: a chart by App draws each App it draws on the line the chart gives it, not only the
    // first, so the second line of a chart reads the second App's use.
    // Method: record Steady at 0.3 s of CPU each second and Surge at 0.1 s, seal the ended
    // minutes, and read ten seconds with Surge drawn first and Steady second, the reverse of
    // the order of their keys.
    let scratch = Scratch::new("read-app-points-lines");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |_| {
        [Ran::Using(300_000_000), Ran::Using(100_000_000)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let drawn = [
        (KeyKind::Bundle, SURGE.as_bytes().to_vec()),
        (KeyKind::Bundle, STEADY.as_bytes().to_vec()),
    ];

    let points = app_points(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::Second,
        (CPU, &drawn),
    );

    let line = |line: OwnerLine| -> Vec<Option<f64>> {
        (0..points.count())
            .map(|index| points.value(index, line))
            .collect()
    };
    assert_eq!(
        (line(OwnerLine::Drawn(0)), line(OwnerLine::Drawn(1))),
        (vec![Some(1e8); 10], vec![Some(3e8); 10])
    );
}

#[test]
fn a_drawn_app_without_a_process_in_a_second_reads_nothing_there() {
    // Goal: a chart by App breaks an App's line over the seconds it had no process, rather than
    // drawing it at zero, and draws no Other line where it draws every App.
    // Method: record Steady at 500 MB resident each second and Surge at 100 MB for five seconds
    // only, seal the ended minutes, and read the memory of ten seconds with both drawn.
    let scratch = Scratch::new("read-app-points-absent");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (RESIDENT_BYTES, 0..130), |tick| {
        let surge = if (75..80).contains(&tick) {
            Ran::Using(100 << 20)
        } else {
            Ran::Not
        };
        [Ran::Using(500 << 20), surge]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let drawn = [
        (KeyKind::Bundle, SURGE.as_bytes().to_vec()),
        (KeyKind::Bundle, STEADY.as_bytes().to_vec()),
    ];

    let points = app_points(
        &mut Reader::new(),
        &path,
        first + 70..first + 80,
        Level::Second,
        (MEMORY, &drawn),
    );

    let surge = |second: u64| (second >= 75).then_some(f64::from(100 << 20));
    let expected: Vec<_> = (70..80)
        .map(|second| (first + second, surge(second), None))
        .collect();
    assert_eq!(drawn_and_other(&points), expected);
}

#[test]
fn a_read_keeps_memory_in_proportion_to_its_apps_readings() {
    // Goal: flightdeck's memory is bounded by the span of readings it holds, so a read of many
    // Apps that each ran in few seconds keeps memory in proportion to the Apps and their
    // readings, not to the Apps times the seconds, which over an hour of a busy Mac passed the
    // user's budget of 1 GiB.
    // Method: record `MANY_APPS` programs for four minutes, each its own App and running in one
    // tick a minute, seal the ended minutes, read the Apps' CPU time of the first three on one
    // thread, since the allocator counts only the thread that counts, and count the bytes the
    // read keeps against the Apps of each minute and their readings.
    let scratch = Scratch::new("read-apps-kept");
    let path = recording_path(&scratch.0);
    let first = many_apps_recorded(&path);
    let mut points = Points::with_apps(&[], &[CPU]);
    let mut reader = Reader::on_one_thread();

    let kept = bytes_kept_by(|| {
        reader
            .read_at(&path, first..first + 3 * MINUTE, Level::Second, &mut points)
            .unwrap();
    });

    // Each App is one of each minute's Apps and has one reading in it.
    let held = i64::try_from(MANY_APPS * 3 * 2).unwrap();
    assert!(kept < held * BYTES_HELD_MAX, "{kept} bytes kept");
}

#[test]
fn points_that_let_their_owners_go_keep_their_seconds_and_none_of_the_rows() {
    // Goal: a page that moves to other charts frees the Apps' rows of those it shows before it
    // reads the next, and still knows which second each of its points stands for.
    // Method: read three minutes of many Apps, free the reader, let the owners go, and compare
    // the memory that gives back with what the read took.
    let scratch = Scratch::new("read-owners-let-go");
    let seconds_of = |points: &Points| -> Vec<u64> {
        (0..points.count())
            .map(|index| points.wall_second(index))
            .collect()
    };
    let path = recording_path(&scratch.0);
    let first = many_apps_recorded(&path);
    let mut points = Points::with_apps(&[], &[CPU]);
    let kept = bytes_kept_by(|| {
        Reader::on_one_thread()
            .read_at(&path, first..first + 3 * MINUTE, Level::Second, &mut points)
            .unwrap();
    });
    let seconds = seconds_of(&points);
    assert!(!seconds.is_empty());

    let freed = -bytes_kept_by(|| points.let_owners_go());

    assert!(freed * 10 > kept * 9, "{freed} of {kept} bytes");
    assert_eq!(seconds_of(&points), seconds);
    assert!(!points.holds_owners());
    Reader::on_one_thread()
        .read_at(&path, first..first + 3 * MINUTE, Level::Second, &mut points)
        .unwrap();
    assert!(points.holds_owners());
}

#[test]
#[should_panic(expected = "the points let their owners go")]
fn points_that_let_their_owners_go_refuse_to_rank_them() {
    // Goal: a page never lists no App for a second whose Apps it only let go.
    // Method: let the owners of empty points go and rank them.
    let mut points = Points::with_apps(&[], &[CPU]);
    points.let_owners_go();

    let _ranked = points.ranked_apps_in(CPU, 0..1);
}

/// Records four minutes of `MANY_APPS` programs, each its own App and running in one tick a minute,
/// and seals the ended minutes. The first second recorded.
fn many_apps_recorded(path: &Path) -> u64 {
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    record_programs(
        &mut process,
        &mut mac,
        (&[USER_NS, RESIDENT_BYTES], 0..4 * MINUTE, many_apps),
        |tick| {
            std::array::from_fn::<_, MANY_APPS, _>(|program| {
                if u64::try_from(program).unwrap() % MINUTE == tick % MINUTE {
                    Ran::Using(SECOND_NS)
                } else {
                    Ran::Not
                }
            })
        },
    );
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    first
}

#[test]
fn a_measure_more_of_the_same_apps_keeps_their_names_once() {
    // Goal: a board that ranks every App under five measures keeps each App's name once a minute,
    // since half an hour of a busy Mac held 160,000 names of a few hundred Apps. Method: read the
    // same three minutes of many Apps under one measure and under two, and hold what the second
    // adds to an App's readings alone.
    let scratch = Scratch::new("read-apps-names");
    let path = recording_path(&scratch.0);
    let first = many_apps_recorded(&path);
    let kept = |measures: &[usize]| {
        let mut points = Points::with_apps(&[], measures);
        let mut reader = Reader::on_one_thread();
        bytes_kept_by(|| {
            reader
                .read_at(&path, first..first + 3 * MINUTE, Level::Second, &mut points)
                .unwrap();
        })
    };

    let added = kept(&[CPU, MEMORY]) - kept(&[CPU]);

    let held = i64::try_from(MANY_APPS * 3).unwrap();
    assert!(
        added < held * NAMELESS_BYTES_MAX,
        "{} bytes an App",
        added / held
    );
}

#[test]
fn a_minute_of_four_hundred_apps_fits_its_share_of_the_hour() {
    // Goal: a chart of an hour stays within its memory budget however many Apps ran.
    // Method: seal a minute with 400 active owners on every tick. Limit the retained data to a
    // sixtieth of the query allowance.
    use super::{open_cache::POINT_BYTES_MAX, plan::Plan};
    use crate::directory::Directory;
    let scratch = Scratch::new("four-hundred-apps");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING - MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=MINUTE {
        second_at(&mut second, &mac, tick, 400);
        for (index, row) in second.processes.iter_mut().enumerate() {
            row.program = u32::try_from(index).unwrap();
        }
        assert_eq!(
            process.appender.append(&second, many_apps),
            Outcome::Written
        );
        mac.wait(1);
    }
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    let root = Directory::open(&path).unwrap();
    let range = MORNING..MORNING + HOUR;
    let plan = Plan::new(&range, Level::TenSeconds, 0);
    let mut points = Points::with_apps(&[], &[CPU]);
    points.clear(Level::TenSeconds, &range);
    let mut left = POINT_BYTES_MAX / 60;
    Reader::new()
        .read_summaries(&root, &plan, &mut points, &mut left)
        .unwrap();

    let ranked = points.ranked_apps(CPU).unwrap();
    assert_eq!(ranked.ranked().len(), 400);
    assert_eq!(ranked.evidence().measured, 24_000);
    assert_eq!(points.count(), 6);
    let other = points.app_points(CPU, &[]).unwrap();
    assert_eq!(other.evidence(0, OwnerLine::Other).measured, 4_000);
    eprintln!(
        "400 Apps charged {} bytes per minute",
        POINT_BYTES_MAX / 60 - left
    );
}

/// The programs of `many_apps`.
const MANY_APPS: usize = 600;
/// An App's summary and its one reading of a minute, without its name.
const NAMELESS_BYTES_MAX: i64 = 192;
/// The most bytes a read keeps for each App of a file and for each of its readings: its key, its
/// summary over the file, and the reading, each well under this.
const BYTES_HELD_MAX: i64 = 256;

/// Program `program` runs an executable of its own outside any bundle, so it is an App of its own.
fn many_apps(program: u32) -> Program<'static> {
    static NAMES: std::sync::LazyLock<Vec<Vec<u8>>> = std::sync::LazyLock::new(|| {
        (0..MANY_APPS)
            .map(|program| format!("many-{program}").into_bytes())
            .collect()
    });
    Program {
        executable_name: &NAMES[usize::try_from(program).unwrap()],
        app_path: None,
    }
}

/// The path of a recording in `scratch` of 130 seconds from `MORNING`, sealed but for its
/// open minute, and its first wall second. Steady used 0.3 s of CPU each second, and Surge a
/// second of CPU in the ticks of `surge` and none in the others.
fn recording_of_a_surge(scratch: &Scratch, surge: Range<u64>) -> (std::path::PathBuf, u64) {
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let first = mac.wall_ns / SECOND_NS;
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut process, &mut mac, (USER_NS, 0..130), |tick| {
        let surge_ns = if surge.contains(&tick) { SECOND_NS } else { 0 };
        [Ran::Using(300_000_000), Ran::Using(surge_ns)]
    });
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    (path, first)
}

/// What one of the Apps' processes did in a tick.
#[derive(Clone, Copy)]
pub(super) enum Ran {
    /// It ran, and the reading the recording takes of it read this.
    Using(u64),
    /// It ran and its App does not take its change, as across an exec, though its reading
    /// read a second.
    Withheld,
    /// It did not run.
    Not,
}

/// Records ticks `ticks`, each second of Steady's process and Surge's as `ran` gives them for
/// the tick, Steady's first, each reading only process reading `reading`.
pub(super) fn record_apps(
    process: &mut Process,
    mac: &mut Mac,
    (reading, ticks): (usize, Range<u64>),
    ran: impl Fn(u64) -> [Ran; 2],
) {
    record_programs(process, mac, (&[reading], ticks, two_apps), ran);
}

/// The program a recording's process runs, by its program number.
type ProgramOf = fn(u32) -> Program<'static>;

/// Records ticks `ticks`, each second of the process of each program `programs` runs as `ran`
/// gives them for the tick, program 0's first, each reading only process readings `readings`,
/// each the value `ran` gives.
pub(super) fn record_programs<const PROGRAMS: usize>(
    process: &mut Process,
    mac: &mut Mac,
    (readings, ticks, programs): (&[usize], Range<u64>, ProgramOf),
    ran: impl Fn(u64) -> [Ran; PROGRAMS],
) {
    let mut second = Second::new();
    for tick in ticks {
        second_at(&mut second, mac, tick, 0);
        programs_run(&mut second, readings, ran(tick));
        assert_eq!(process.appender.append(&second, programs), Outcome::Written);
        mac.wait(1);
    }
}

/// Adds to `second` the process of each program as `ran` gives them, program 0's first, each
/// reading only process readings `readings`, each the value `ran` gives.
pub(super) fn programs_run<const PROGRAMS: usize>(
    second: &mut Second,
    readings: &[usize],
    ran: [Ran; PROGRAMS],
) {
    for (program, ran) in (0_u32..).zip(ran) {
        let (value, attribution) = match ran {
            Ran::Using(value) => (value, Attribution::App),
            Ran::Withheld => (SECOND_NS, Attribution::WithheldAcrossExec),
            Ran::Not => continue,
        };
        let mut values = [0; PROCESS_READINGS];
        for &reading in readings {
            values[reading] = i64::try_from(value).unwrap();
        }
        program_ran(second, program, values, attribution);
    }
}

/// Adds to `second` the process of program `program`, which read `values`.
pub(super) fn program_ran(
    second: &mut Second,
    program: u32,
    values: [i64; PROCESS_READINGS],
    attribution: Attribution,
) {
    second.processes.push(SecondProcess {
        identity: ProcessIdentity {
            pid: 100 + i32::try_from(program).unwrap(),
            unique_id: 100 + u64::from(program),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage: Usage::read(values),
        attribution,
    });
}

/// Program 0 runs from Steady's bundle and program 1 from Surge's.
pub(super) fn two_apps(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"steady".as_slice(), STEADY.as_bytes()),
        _ => (b"surge".as_slice(), SURGE.as_bytes()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// The Apps of wall seconds `seconds` of the recording at `path`, ranked under measure `measure`,
/// from a read at `level` through `reader`.
fn ranked_apps(
    reader: &mut Reader,
    path: &Path,
    seconds: Range<u64>,
    level: Level,
    measure: usize,
) -> RankedOwners {
    let mut points = Points::with_apps(&[], &[measure]);
    reader.read_at(path, seconds, level, &mut points).unwrap();
    points.ranked_apps(measure).unwrap()
}

/// The points of the Apps `drawn`, Apps under measure `measure`, and of the others together, of
/// wall seconds `seconds` of the recording at `path`, from a read at `level` through `reader`.
fn app_points(
    reader: &mut Reader,
    path: &Path,
    seconds: Range<u64>,
    level: Level,
    (measure, drawn): (usize, &[(KeyKind, Vec<u8>)]),
) -> OwnerPoints {
    let mut points = Points::with_apps(&[], &[measure]);
    reader.read_at(path, seconds, level, &mut points).unwrap();
    points.app_points(measure, drawn).unwrap()
}

/// The name and bytes of the open file in `open` of wall minute `wall_minute`, the only one.
fn open_file_of_minute(open: &Path, wall_minute: u64) -> (String, Vec<u8>) {
    let mut named = names(open).into_iter().filter(|name| {
        matches!(
            name_parse("open", name),
            Ok(FileName::Open { minute_of_day, .. }) if minute_of_day == wall_minute % (24 * 60)
        )
    });
    let name = named.next().unwrap();
    assert_eq!(named.next(), None);
    let bytes = std::fs::read(open.join(&name)).unwrap();
    (name, bytes)
}

/// The key and reading of each ranked App, highest first.
pub(super) fn readings(apps: &RankedOwners) -> Vec<(&str, OwnerReading)> {
    keys(apps)
        .into_iter()
        .zip(apps.ranked().iter().map(|app| apps.reading(app)))
        .collect()
}

/// The keys of the ranked Apps, highest first.
pub(super) fn keys(apps: &RankedOwners) -> Vec<&str> {
    apps.ranked()
        .iter()
        .map(|app| std::str::from_utf8(&app.key).unwrap())
        .collect()
}

/// Each point's first wall second, the first drawn App's value and the Other line's.
pub(super) fn drawn_and_other(points: &OwnerPoints) -> Vec<(u64, Option<f64>, Option<f64>)> {
    (0..points.count())
        .map(|index| {
            (
                points.wall_second(index),
                points.value(index, OwnerLine::Drawn(0)),
                points.value(index, OwnerLine::Other),
            )
        })
        .collect()
}

/// Whether the recording at `path` holds a file whose name `kind` matches.
pub(super) fn holds(path: &Path, kind: impl Fn(&FileName) -> bool) -> bool {
    files(path)
        .iter()
        .filter_map(|(directory, name)| name_parse(directory, name).ok())
        .any(|name| kind(&name))
}
