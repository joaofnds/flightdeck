use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::tests::{FREQUENCIES, clocks_second_at, cpu_second_at, levels_facts};
use super::{Gap, High, ListingBounds, Points, ReadStep, Reader};
use crate::column::ColumnFile;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, files, names, recording_path};
use crate::lifecycle::{DAY_ENTRIES_MAX, OPEN_ENTRIES_MAX, Outcome, no_steps};
use crate::lines::Line;
use crate::machine::code;
use crate::minute::{MINUTE_MAGIC, SPANS, ids};
use crate::names::{FileName, name_parse};
use crate::second::{MachineValue, Second, Series};
use crate::summary::{LineForm, LineSummary, line_summary_encode};
use crate::test_files::{columns_of, columns_written};
use crate::varint::{Cursor, Writer};

const MINUTE: u64 = 60;
const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;
/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;
/// Three minutes from 10:00, the middle one the minute the tests damage.
pub(super) const RANGE: Range<u64> = MORNING..MORNING + 3 * MINUTE;
const DAMAGED: Range<u64> = MORNING + MINUTE..MORNING + 2 * MINUTE;

#[test]
fn widening_a_recent_view_rechecks_the_files_outside_the_shorter_range() {
    // Replace a hidden minute under the same name. The other hidden
    // minute must be reused, but the replacement must produce a gap.
    let scratch = Scratch::new("recent-replaced");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_recent(&path, RANGE, &mut points).unwrap();
    let short = DAMAGED.end..RANGE.end;
    reader
        .read_recent(&path, short.clone(), &mut points)
        .unwrap();
    let replacement = path.join("replacement");
    std::fs::write(&replacement, b"torn").unwrap();
    std::fs::rename(replacement, minute_file(&path)).unwrap();
    let before = reader.files_read();

    reader.read_recent(&path, short, &mut points).unwrap();
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [0, 0, 60]);
    assert!(!points.incomplete());
    reader.read_recent(&path, RANGE, &mut points).unwrap();

    assert_eq!(reader.files_read() - before, 1);
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 0, 60]);
    assert!(points.incomplete());
}

#[test]
fn zooming_around_a_held_second_keeps_both_sides_of_the_wider_view() {
    // Hold the middle minute. Neither neighbour should enter the result
    // or need a second decode when the chart returns to all three.
    let scratch = Scratch::new("recent-held");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_recent(&path, RANGE, &mut points).unwrap();
    let before = reader.files_read();

    reader.read_recent(&path, DAMAGED, &mut points).unwrap();
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [0, 60, 0]);
    reader.read_recent(&path, RANGE, &mut points).unwrap();

    assert_eq!(reader.files_read(), before);
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 60, 60]);
}

#[test]
fn an_over_budget_wider_view_leaves_only_the_short_views_allocation() {
    // Give the oldest minute enough unused capacity to exceed the budget
    // without touching those pages. Compare with reading the last minute alone.
    let scratch = Scratch::new("recent-budget");
    let path = recorded_from(&scratch.0, MORNING, 6 * MINUTE + 10);
    let end = MORNING + 6 * MINUTE;
    let short = end - MINUTE..end;
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    let mut fresh = Reader::new();
    fresh
        .read_recent(&path, short.clone(), &mut points)
        .unwrap();
    reader
        .read_recent(&path, MORNING..end, &mut points)
        .unwrap();
    let oldest = reader
        .sealed
        .iter_mut()
        .min_by_key(|file| file.minute)
        .unwrap();
    let count = super::SAVED_MINUTES_BYTES_MAX / size_of::<Option<f64>>();
    oldest.points.values.reserve_exact(count);

    reader.read_recent(&path, short, &mut points).unwrap();

    assert_eq!(reader.sealed.len(), 1);
    assert_eq!(reader.sealed.capacity(), fresh.sealed.capacity());
}

#[test]
fn checking_the_clock_keeps_the_minutes_of_the_view_ending_at_the_last_tick() {
    // Let the clock run a minute ahead of the recording. Only the overlapping
    // readings belong in the first result. Each read must check the last open part,
    // but neither should have to decode a sealed minute again.
    let scratch = Scratch::new("recent-clock");
    let path = recorded_from(&scratch.0, MORNING, 3 * MINUTE);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_recent(&path, RANGE, &mut points).unwrap();
    let before = reader.files_read();

    let clock = RANGE.start + MINUTE..RANGE.end + MINUTE;
    reader.read_recent(&path, clock, &mut points).unwrap();
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [0, 60, 60]);
    reader.read_recent(&path, RANGE, &mut points).unwrap();

    assert_eq!(reader.files_read() - before, 2);
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 60, 60]);
}

#[test]
fn shortening_a_view_while_the_clock_is_ahead_keeps_the_leading_minute() {
    // Narrow the view by half a minute while the clock is a minute and a half
    // ahead. Seal every minute so the last tick must come from a sealed file.
    let scratch = Scratch::new("recent-short-clock");
    let (path, mac, mut process) = appended_run(&scratch.0, MORNING, 3 * MINUTE);
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_recent(&path, RANGE, &mut points).unwrap();
    let before = reader.files_read();

    let clock = DAMAGED.end..RANGE.end + 90;
    reader.read_recent(&path, clock, &mut points).unwrap();
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [0, 0, 60]);
    reader
        .read_recent(&path, RANGE.start + 30..RANGE.end, &mut points)
        .unwrap();

    assert_eq!(reader.files_read(), before);
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [30, 60, 60]);
}

#[test]
fn a_hold_ending_in_a_gap_keeps_the_minute_after_it() {
    // The last tick of the hold precedes a damaged minute. Widening the
    // view must still find the intact minute on the far side in the cache.
    let scratch = Scratch::new("recent-held-gap");
    let path = recorded(&scratch.0);
    std::fs::write(minute_file(&path), b"torn").unwrap();
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_recent(&path, RANGE, &mut points).unwrap();
    let before = reader.files_read();

    reader
        .read_recent(&path, RANGE.start..DAMAGED.end, &mut points)
        .unwrap();
    assert!(points.incomplete());
    reader.read_recent(&path, RANGE, &mut points).unwrap();

    assert_eq!(reader.files_read(), before);
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 0, 60]);
}

#[test]
fn a_gap_at_the_clock_counts_towards_the_width_of_the_cache() {
    // Slide two minutes forward by one. The refused file occupies the
    // last minute even though its ticks cannot be read.
    let scratch = Scratch::new("recent-slide-gap");
    let path = recorded(&scratch.0);
    std::fs::write(minute_file_of(&path, DAMAGED.end / MINUTE), b"torn").unwrap();
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader
        .read_recent(&path, RANGE.start..DAMAGED.end, &mut points)
        .unwrap();

    reader
        .read_recent(&path, DAMAGED.start..RANGE.end, &mut points)
        .unwrap();

    assert!(points.incomplete());
    assert_eq!(reader.sealed.len(), 2);
}

#[test]
fn a_moving_recent_view_keeps_no_more_than_the_widest_range_read() {
    // Slide two minutes forward by one, then go back. Without the width
    // bound the first minute would still be available without a read.
    let scratch = Scratch::new("recent-slide");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    let first = RANGE.start..DAMAGED.end;
    reader
        .read_recent(&path, first.clone(), &mut points)
        .unwrap();
    reader
        .read_recent(&path, DAMAGED.start..RANGE.end, &mut points)
        .unwrap();
    let before = reader.files_read();

    reader.read_recent(&path, first, &mut points).unwrap();

    assert_eq!(reader.files_read() - before, 1);
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 60, 0]);
}

#[test]
fn returning_to_saved_minutes_reads_a_replacement_and_keeps_its_neighbours() {
    // Replace the middle file with a damaged copy under the same name while
    // the reader serves a different line. Only that minute should become a gap.
    let scratch = Scratch::new("saved-replaced");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_seconds(&path, RANGE, &mut points).unwrap();
    reader.save_sealed_minutes();
    reader
        .read_seconds(&path, RANGE, &mut Points::new(&[Line::NetworkReceived]))
        .unwrap();
    let before = reader.files_read();
    let replacement = path.join("replacement");
    std::fs::write(&replacement, b"torn").unwrap();
    std::fs::rename(replacement, minute_file(&path)).unwrap();

    reader.restore_sealed_minutes();
    reader.read_seconds(&path, RANGE, &mut points).unwrap();

    assert_eq!(reader.files_read() - before, 1);
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 0, 60]);
    assert!(points.incomplete());
}

#[test]
fn reading_summaries_releases_both_sets_of_seconds() {
    // Load two selections, then widen to summaries. Neither set of seconds
    // should stay resident while the reader uses the summary cache.
    let scratch = Scratch::new("summary-after-seconds");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_seconds(&path, RANGE, &mut points).unwrap();
    reader.save_sealed_minutes();
    reader
        .read_seconds(&path, RANGE, &mut Points::new(&[Line::NetworkReceived]))
        .unwrap();

    reader
        .read_at(&path, RANGE, Level::TenSeconds, &mut points)
        .unwrap();

    assert!(reader.sealed.is_empty());
    assert!(reader.saved.is_empty());
}

#[test]
fn saved_minutes_over_budget_are_read_again_in_full() {
    // Allow room for the files themselves but not their readings.
    let scratch = Scratch::new("saved-over-budget");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_seconds(&path, RANGE, &mut points).unwrap();
    let before = reader.files_read();
    let limit = super::open_cache::allocated(&reader.sealed);

    reader.save_sealed_minutes_within(limit);
    reader.restore_sealed_minutes();
    reader.read_seconds(&path, RANGE, &mut points).unwrap();

    assert_eq!(reader.files_read() - before, 3);
    assert_eq!(values_per_minute(&points, Line::CpuBusy), [59, 60, 60]);
}

#[test]
fn saved_minutes_do_not_bypass_cancellation_or_a_change_of_lines() {
    // Cancel a warm read, then let a new owner request a different line.
    let scratch = Scratch::new("saved-cancel");
    let path = recorded(&scratch.0);
    let mut reader = Reader::new();
    let mut points = Points::new(&[Line::CpuBusy]);
    reader.read_seconds(&path, RANGE, &mut points).unwrap();
    reader.save_sealed_minutes();
    reader.restore_sealed_minutes();
    reader.cancel_with(std::sync::Weak::new());

    assert_eq!(
        reader.read_seconds(&path, RANGE, &mut points),
        Err(crate::ReadError::Unreadable(
            std::io::ErrorKind::Interrupted
        ))
    );
    let owner = Arc::new(());
    reader.cancel_with(Arc::downgrade(&owner));
    let mut other = Points::new(&[Line::NetworkReceived]);
    reader.read_seconds(&path, RANGE, &mut other).unwrap();

    assert_eq!(
        values_per_minute(&other, Line::NetworkReceived),
        [59, 60, 60]
    );
}

#[test]
fn a_damaged_column_draws_the_lines_that_read_it_as_a_gap_of_its_minute() {
    // Goal: a column whose bytes fail their checks costs only the lines that read it, for the
    // seconds of its file, and the read names the gap so a hold shows it (TASK-224 AC #9;
    // docs/recording-format.md, Every read checks its bytes and bounds). A line that adds up a
    // reading's series draws no value there, since the sum of the series left would be wrong.
    // Method: record three minutes of CPU ticks and two interfaces' received bytes, seal them,
    // flip a byte of the middle minute's column of the second interface, so its CRC fails, and
    // read the three minutes.
    let scratch = Scratch::new("read-damaged-column");
    let path = recorded(&scratch.0);
    minute_column_damaged(&path, ids::machine(received_bytes(1)));
    let lines = [Line::CpuBusy, Line::NetworkReceived];
    let mut points = Points::new(&lines);

    Reader::new()
        .read_at(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(
        points.gaps(),
        [Gap {
            line: Line::NetworkReceived,
            seconds: DAMAGED
        }]
    );
    assert_eq!(
        lines.map(|line| values_per_minute(&points, line)),
        [[59, 60, 60], [59, 0, 60]]
    );
}

#[test]
fn corrupt_loss_columns_leave_the_measured_values_and_refuse_the_counts() {
    // Goal: a damaged count cannot make a partial reading look complete.
    // Method: seal one idle interface and one dropped process row. Damage the two
    // status columns, then ask for both network and App readings at that tick.
    let scratch = Scratch::new("damaged-count");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    cpu_second_at(&mut second, &mac, 1);
    let series = [
        "interface_received_bytes",
        "interfaces_seen",
        "process_rows_left_out",
    ]
    .map(|name| Series {
        reading: code(name),
        instance: 0,
    });
    for (series, value) in series.into_iter().zip([0, 1, 1]) {
        second.machine.push(MachineValue { series, value });
    }
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(DAY);
    drop(process);
    let _next = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    for &column in &series[1..] {
        minute_column_damaged(&path, ids::machine(column));
    }
    let measure = super::apps_tests::CPU;
    let line = Line::NetworkReceived;
    let mut points = Points::with_apps(&[line], &[measure]);
    Reader::new()
        .read_at(&path, DAMAGED, Level::Second, &mut points)
        .unwrap();
    assert_eq!(points.value(0, line), Some(0.0));
    assert_eq!(points.evidence(0, line).refused, 1);
    assert_eq!(points.ranked_apps(measure).unwrap().evidence().refused, 1);
}

#[test]
fn a_damaged_labels_column_draws_the_lines_that_read_labels_as_a_gap_of_its_minute() {
    // Goal: the labels column, which gives each frequency state its clock, costs only the lines
    // that read labels where it fails its checks, for the seconds of its file, as any other
    // column does (TASK-224 AC #9).
    // Method: record 90 seconds of three cores' frequency states and wired memory from 10:01,
    // seal the first minute, flip a byte of its labels column, and read the minute.
    let scratch = Scratch::new("read-damaged-labels");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let facts = levels_facts(b"Super", b"Performance");
    let mut process =
        Process::start_with_facts(&path, &mac, [1; 16], &facts, &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..90 {
        clocks_second_at(&mut second, &mac, tick);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("memory_wired_bytes"),
                instance: 0,
            },
            value: 1_000_000_000,
        });
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    column_damaged(&minute_file(&path), MINUTE_MAGIC, ids::LABELS);
    let lines = [FREQUENCIES[0], FREQUENCIES[1], Line::MemoryWired];
    let mut points = Points::new(&lines);

    Reader::new()
        .read_at(&path, DAMAGED, Level::Second, &mut points)
        .unwrap();

    assert_eq!(points.gaps(), gaps_of(&FREQUENCIES, DAMAGED));
    assert_eq!(points.count(), 60);
    assert!((0..60).all(|index| points.value(index, Line::MemoryWired).is_some()));
}

#[test]
fn a_truncated_minute_file_draws_every_line_as_a_gap_of_its_minute() {
    // Goal: a file whose header or columns lie past its end costs the seconds of that file and
    // no other, and never fails the read (TASK-224 AC #9). Method: record and seal three
    // minutes, cut the middle minute's file in half, and read the three minutes.
    let scratch = Scratch::new("read-truncated-minute");
    let path = recorded(&scratch.0);
    let file = minute_file(&path);
    let bytes = std::fs::read(&file).unwrap();
    std::fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
    let mut points = Points::new(&[Line::CpuBusy, Line::MemoryWired]);

    Reader::new()
        .read_at(&path, RANGE, Level::Second, &mut points)
        .unwrap();

    assert_eq!(
        points.gaps(),
        [Line::CpuBusy, Line::MemoryWired].map(|line| Gap {
            line,
            seconds: DAMAGED
        })
    );
    assert_eq!(
        [Line::CpuBusy, Line::MemoryWired].map(|line| values_per_minute(&points, line)),
        [[59, 0, 60], [60, 0, 60]]
    );
}

#[test]
fn a_replacement_between_listing_and_open_never_uses_the_old_cache_key() {
    // Goal: a reader never associates the replacement's bytes with the original inode.
    // Method: substitute a truncated file after listing, then restore the original.
    for level in [Level::Second, Level::TenSeconds] {
        let scratch = Scratch::new("rename-race");
        let path = recorded(&scratch.0);
        let minute = minute_file(&path);
        let saved = minute.with_extension("saved");
        let original = minute.clone();
        let other = saved.clone();
        let mut changed = false;
        let mut reader = Reader::watched(move |step| {
            if !changed && matches!(step, ReadStep::DayListed(_)) {
                std::fs::rename(&original, &other).unwrap();
                std::fs::write(&original, b"truncated").unwrap();
                changed = true;
            }
        });
        let mut points = Points::new(&[Line::MemoryWired]);
        reader.read_at(&path, RANGE, level, &mut points).unwrap();
        assert!(points.incomplete());
        std::fs::rename(saved, minute).unwrap();
        reader.read_at(&path, RANGE, level, &mut points).unwrap();
        assert!(!points.incomplete());
        assert_eq!(
            (0..points.count()).map(|i| points.ticks(i)).sum::<u64>(),
            180
        );
    }
}

#[test]
fn a_missing_source_of_a_complete_hour_marks_only_its_minute() {
    // Goal: intact siblings cannot conceal the loss of a known source.
    // Method: warm an hour, remove one minute and read the hour again with both readers.
    let scratch = Scratch::new("missing-source");
    let start = MORNING + 58 * MINUTE;
    let path = recorded_from(&scratch.0, start, 150);
    let mut warm = Reader::new();
    let mut points = Points::new(&[Line::MemoryWired]);
    let range = start..MORNING + HOUR;
    warm.read_at(&path, range.clone(), Level::Minute, &mut points)
        .unwrap();
    assert_eq!(points.count(), 2);
    std::fs::remove_file(minute_file_of(&path, start / MINUTE)).unwrap();
    for (mut reader, level) in [
        (warm, Level::Minute),
        (Reader::new(), Level::Minute),
        (Reader::new(), Level::Second),
    ] {
        reader
            .read_at(&path, range.clone(), level, &mut points)
            .unwrap();
        assert_eq!(
            (0..points.count()).map(|i| points.ticks(i)).sum::<u64>(),
            60
        );
        assert!(points.incomplete());
        assert_eq!(
            points.gaps(),
            gaps_of(&[Line::MemoryWired], start..start + MINUTE)
        );
    }
}

#[test]
fn an_open_prefix_stopped_by_a_corrupt_record_is_incomplete() {
    // Goal: a damaged open part cannot end in an apparently complete prefix.
    // Method: damage a record in the second half of a single part and read both levels.
    let scratch = Scratch::new("short-open");
    let path = appended(&scratch.0, MORNING, 50);
    let open = path.join("open");
    let file = open.join(&names(&open)[0]);
    let mut bytes = std::fs::read(&file).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    std::fs::write(&file, bytes).unwrap();
    for level in [Level::Second, Level::TenSeconds] {
        let points = read_whole(&path, level, RANGE, &[Line::MemoryWired]);
        assert!(points.count() > 0);
        assert!(points.incomplete());
    }
}

fn seal_retaining_opens(path: &Path, mac: &Mac, process: &mut Process) {
    let open = path.join("open");
    let originals: Vec<_> = names(&open)
        .into_iter()
        .map(|name| {
            let file = open.join(name);
            let bytes = std::fs::read(&file).unwrap();
            (file, bytes)
        })
        .collect();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    for (file, bytes) in originals {
        if !file.exists() {
            std::fs::write(file, bytes).unwrap();
        }
    }
}

#[test]
fn an_hour_with_every_source_still_open_has_no_gap() {
    // Goal: a stale hour cannot cause a gap when every source can be read.
    // Method: keep an hour, remove both sealed minutes and restore their original open parts.
    let scratch = Scratch::new("hour-still-open");
    let start = MORNING + 58 * MINUTE;
    let (path, mac, mut process) = appended_run(&scratch.0, start, 150);
    seal_retaining_opens(&path, &mac, &mut process);
    assert!(file_named(&path, |name| matches!(name, FileName::Hour { .. })).exists());
    for minute in [start / MINUTE, start / MINUTE + 1] {
        std::fs::remove_file(minute_file_of(&path, minute)).unwrap();
    }
    for level in [Level::Minute, Level::Second] {
        let points = read_whole(&path, level, start..MORNING + HOUR, &[Line::MemoryWired]);
        assert!(!points.incomplete());
        assert_eq!(
            (0..points.count()).map(|i| points.ticks(i)).sum::<u64>(),
            120
        );
    }
}

#[test]
fn a_refused_state_change_recovers_from_the_open_part() {
    // Goal: a damaged change marker cannot hide the intact open copy.
    // Method: seal a transition, corrupt only its marker, then read with and without the source.
    use crate::machine::detail::{THERMAL_STATE, THERMAL_STATE_CHANGED};
    let scratch = Scratch::new("change-with-open");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(DAMAGED.start - MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    let value = |reading, value| MachineValue {
        series: Series {
            reading,
            instance: 0,
        },
        value,
    };
    for tick in 0..=MINUTE {
        cpu_second_at(&mut second, &mac, tick);
        second
            .machine
            .push(value(THERMAL_STATE, i64::from(tick != 0)));
        if tick == 1 {
            second.machine.push(value(THERMAL_STATE_CHANGED, 1));
        }
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    seal_retaining_opens(&path, &mac, &mut process);
    minute_column_damaged(&path, ids::machine(value(THERMAL_STATE_CHANGED, 1).series));
    let mut points = Points::new(&[]).with_states();

    Reader::new()
        .read_at(&path, DAMAGED, Level::Second, &mut points)
        .unwrap();
    assert!(!points.incomplete());
    assert!(points.states(1).unwrap().thermal_state_changed);

    let open = path.join("open");
    let source = names(&open).into_iter().find(|name| matches!(
        name_parse("open", name),
        Ok(FileName::Open { minute_of_day, .. }) if minute_of_day == DAMAGED.start / MINUTE % 1440
    )).unwrap();
    std::fs::remove_file(open.join(source)).unwrap();
    Reader::new()
        .read_at(&path, DAMAGED, Level::Second, &mut points)
        .unwrap();
    assert!(points.incomplete());
    assert_eq!(points.states(1).unwrap().thermal_state, Some(1));
    assert!(!points.states(1).unwrap().thermal_state_changed);
}

#[test]
fn a_refused_minute_with_its_open_source_reads_each_tick_once() {
    // Goal: an unreadable sealed file cannot shadow its intact open part.
    // Method: restore every open file after sealing and truncate the middle minute.
    let scratch = Scratch::new("refused-with-open");
    let (path, mac, mut process) = appended_run(&scratch.0, MORNING, 190);
    seal_retaining_opens(&path, &mac, &mut process);
    minute_column_damaged(&path, ids::machine(received_bytes(1)));
    minute_column_damaged(
        &path,
        ids::line_summary(LineForm::Sum, Line::NetworkReceived.code()),
    );
    for level in [Level::Second, Level::TenSeconds] {
        let points = read_whole(&path, level, RANGE, &[Line::NetworkReceived]);
        assert!(!points.incomplete());
        assert!(points.gaps().is_empty());
    }
    truncated(&minute_file(&path));
    for level in [Level::Second, Level::TenSeconds] {
        let points = read_whole(&path, level, RANGE, &[Line::MemoryWired]);
        assert!(points.gaps().is_empty());
        assert_eq!(
            (0..points.count()).map(|i| points.ticks(i)).sum::<u64>(),
            180
        );
    }
}

#[test]
fn a_damaged_minute_summary_recovers_both_lines_from_seconds() {
    // Goal: recover all spans without counting the undamaged line twice.
    // Method: compare both lines before and after corrupting one summary column.
    let scratch = Scratch::new("read-damaged-summary");
    let path = recorded(&scratch.0);
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let expected = read_whole(&path, Level::TenSeconds, RANGE, &lines);
    minute_column_damaged(&path, cpu_busy_summaries());
    let mut points = Points::new(&lines);

    Reader::new()
        .read_at(&path, RANGE, Level::TenSeconds, &mut points)
        .unwrap();

    assert!(points.gaps().is_empty());
    assert_eq!(spans_drawn(&points, &lines), spans_drawn(&expected, &lines));
    assert_eq!(points.ticks(6), 10);
}

#[test]
fn a_summary_naming_another_run_recovers_the_original_peaks() {
    // Goal: refuse every span of a column with a foreign run.
    // Method: change the fourth span and check all peak names against the original.
    let scratch = Scratch::new("read-summary-run");
    let path = recorded(&scratch.0);
    let lines = [Line::CpuBusy];
    let expected = read_whole(&path, Level::TenSeconds, RANGE, &lines);
    minute_summary_changed(&path, |busy| busy.high.as_mut().unwrap().name.run = 1);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, RANGE, Level::TenSeconds, &mut points)
        .unwrap();

    assert!(points.gaps().is_empty());
    assert_eq!(spans_drawn(&points, &lines), spans_drawn(&expected, &lines));
}

#[test]
fn an_unknown_part_or_tick_cannot_win_a_peak() {
    // Goal: a summary can only name a peak present in the exact rows.
    // Method: change a part or tick while keeping the checksum and run valid.
    for part in [true, false] {
        let scratch = Scratch::new("unknown-peak");
        let path = recorded(&scratch.0);
        let lines = [Line::CpuBusy];
        let expected = read_whole(&path, Level::TenSeconds, RANGE, &lines);
        minute_summary_changed(&path, |busy| {
            let name = &mut busy.high.as_mut().unwrap().name;
            if part {
                name.part = u32::MAX;
            } else {
                name.tick = u64::MAX;
            }
        });
        let points = read_whole(&path, Level::TenSeconds, RANGE, &lines);
        assert_eq!(spans_drawn(&points, &lines), spans_drawn(&expected, &lines));
    }
}

#[test]
fn a_summary_without_the_readings_its_file_counted_is_read_from_its_seconds() {
    // Goal: a summary that lost a span's readings never draws them as missing.
    // Method: empty the fourth span of a line the file still counts as measured, and compare the
    // points with those of the whole summary.
    let scratch = Scratch::new("read-summary-emptied");
    let path = recorded(&scratch.0);
    let lines = [Line::CpuBusy];
    let expected = read_whole(&path, Level::TenSeconds, RANGE, &lines);
    minute_summary_changed(&path, |busy| *busy = LineSummary::default());

    let points = read_whole(&path, Level::TenSeconds, RANGE, &lines);

    assert!(points.gaps().is_empty());
    assert_eq!(spans_drawn(&points, &lines), spans_drawn(&expected, &lines));
}

#[test]
fn a_bucket_with_only_a_baseline_tick_still_has_one_member() {
    // Goal: a missing CPU delta is not a missing tick.
    // Method: read one tick with no prior sample before and after the minute is sealed.
    let scratch = Scratch::new("baseline-only");
    let (path, mut mac, mut process) = appended_run(&scratch.0, MORNING, 1);
    for sealed in [false, true] {
        if sealed {
            mac.wait(MINUTE);
            process.appender.close();
            process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        }
        let points = read_whole(&path, Level::TenSeconds, RANGE, &[Line::CpuBusy]);
        assert_eq!(points.count(), 1);
        assert_eq!(points.ticks(0), 1);
        assert_eq!(points.value(0, Line::CpuBusy), None);
    }
}

#[test]
fn a_truncated_hour_recovers_all_minutes() {
    // Goal: draw the intact children of an unreadable hour.
    // Method: compare two lines before and after truncating an hour across a boundary.
    let scratch = Scratch::new("read-truncated-hour");
    let start = MORNING + 58 * MINUTE;
    let path = recorded_from(&scratch.0, start, 150);
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let expected = read_whole(&path, Level::Minute, start..MORNING + HOUR, &lines);
    truncated(&file_named(&path, |name| {
        matches!(name, FileName::Hour { .. })
    }));
    let mut points = Points::new(&lines);

    Reader::new()
        .read_at(&path, start..MORNING + HOUR, Level::Minute, &mut points)
        .unwrap();

    assert!(points.gaps().is_empty());
    assert_eq!(spans_drawn(&points, &lines), spans_drawn(&expected, &lines));
}

#[test]
fn a_bad_suffix_of_an_hour_column_recovers_each_minute_once() {
    // Goal: a refused hour cannot double count an earlier, readable prefix.
    // Method: append a byte to one column, recompute its checksum and check both minutes.
    use crate::lines::LineCode;
    use crate::period::{Period, ids as period_ids};
    let scratch = Scratch::new("read-hour-column-past-values");
    let start = MORNING + 58 * MINUTE;
    let path = recorded_from(&scratch.0, start, 150);
    let file = file_named(&path, |name| matches!(name, FileName::Hour { .. }));
    let magic = Period::Hour.magic();
    let (mut columns, fields) = columns_of(&std::fs::read(&file).unwrap(), magic);
    let busy = LineCode::of(Line::CpuBusy.code()).unwrap();
    let id = period_ids::line(Level::Minute, (LineForm::Sum, busy), 0);
    columns
        .iter_mut()
        .find(|column| column.id == id)
        .unwrap()
        .bytes
        .push(0);
    std::fs::write(&file, columns_written(&(columns, fields), magic).unwrap()).unwrap();

    let points = read_whole(
        &path,
        Level::Minute,
        start..MORNING + HOUR,
        &[Line::CpuBusy],
    );

    let drawn = (0..points.count())
        .filter(|&index| points.value(index, Line::CpuBusy).is_some())
        .count();
    assert!(points.gaps().is_empty());
    assert_eq!((drawn, points.ticks(0), points.ticks(1)), (2, 60, 60));
}

macro_rules! day_file_damaged_cases {
    ($($name:ident: $damaged:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a damaged day falls back to its hours without losing readings.
                // Method: compare the damaged file with reading the hours alone.
                let scratch = Scratch::new("read-damaged-day");
                let midnight = (MORNING / DAY + 1) * DAY;
                let path = recorded_from(&scratch.0, midnight - 2 * MINUTE, 5 * MINUTE);
                let day = file_named(&path, |name| matches!(name, FileName::Day { .. }));
                $damaged(&day);
                let range = midnight - 2 * HOUR..midnight + HOUR;
                let lines = [Line::CpuBusy, Line::MemoryWired];
                let mut points = Points::new(&lines);

                Reader::new()
                    .read_at(&path, range.clone(), Level::Hour, &mut points)
                    .unwrap();

                std::fs::remove_file(&day).unwrap();
                let mut without_day = Points::new(&lines);
                Reader::new()
                    .read_at(&path, range, Level::Hour, &mut without_day)
                    .unwrap();
                assert_eq!(
                    (points.gaps(), spans_drawn(&points, &lines)),
                    (without_day.gaps(), spans_drawn(&without_day, &lines))
                );
                assert_ne!(spans_drawn(&points, &lines), Vec::new());
            }
        )*
    };
}

day_file_damaged_cases! {
    a_truncated_day_file_recovers_the_intact_hours:
        truncated;
    a_day_file_whose_runs_fail_recovers_the_intact_hours:
        day_runs_damaged;
}

#[test]
fn a_minute_file_gone_after_its_listing_is_read_from_the_next_listing() {
    // Goal: a file a seal or retention moves after the reader lists it is not damage, so the
    // reader lists its day again and reads what it finds, and draws no gap (TASK-224 AC #9;
    // docs/recording-format.md, Which file a reader takes). Method: record and seal three
    // minutes, and read them at the second level with the middle minute's file gone when the
    // reader opens it after its first listing of the day, and back by the second.
    let scratch = Scratch::new("read-gone-once");
    let path = recorded(&scratch.0);
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let file = minute_file(&path);

    let (points, steps) =
        read_with_file_gone(&path, &file, 1, Level::Second, RANGE, Points::new(&lines));

    let mut whole = Points::new(&lines);
    Reader::new()
        .read_at(&path, RANGE, Level::Second, &mut whole)
        .unwrap();
    let day = RANGE.start / DAY;
    assert_eq!(
        (points.gaps(), values_drawn(&points, &lines), steps),
        (
            [].as_slice(),
            values_drawn(&whole, &lines),
            vec![
                ReadStep::DayListed(day),
                ReadStep::Gone(name_of(&file)),
                ReadStep::DayListed(day)
            ]
        )
    );
}

#[test]
fn a_minute_file_gone_at_three_listings_is_a_gap_of_its_minute() {
    // Goal: the reader lists a day at most three times, so a file gone at each is drawn as a gap
    // of its seconds, the read ends, and the other files are drawn (TASK-224 AC #9). Method:
    // record and seal three minutes, and read them at the second level with the middle minute's
    // file gone when the reader opens it after each listing.
    let scratch = Scratch::new("read-gone-thrice");
    let path = recorded(&scratch.0);
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let file = minute_file(&path);

    let (points, steps) =
        read_with_file_gone(&path, &file, 3, Level::Second, RANGE, Points::new(&lines));

    let day = RANGE.start / DAY;
    let gone = [ReadStep::DayListed(day), ReadStep::Gone(name_of(&file))];
    assert_eq!(
        (
            points.gaps(),
            lines.map(|line| values_per_minute(&points, line)),
            steps
        ),
        (
            lines
                .map(|line| Gap {
                    line,
                    seconds: DAMAGED
                })
                .as_slice(),
            [[59, 0, 60], [60, 0, 60]],
            gone.repeat(3)
        )
    );
}

#[test]
fn an_hour_file_gone_after_its_listing_is_read_from_the_next_listing() {
    // Goal: at a level of summaries too, a file gone after the listing is read from the next
    // listing and drawn as if it had never gone (TASK-224 AC #9). Method: record 10:58 to
    // 11:00:30 and seal, so the seal builds hour 10's file, and read 10:58 to 11:00 at the minute
    // level with the hour file gone after the first listing and back by the second.
    let scratch = Scratch::new("read-gone-hour");
    let start = MORNING + 58 * MINUTE;
    let path = recorded_from(&scratch.0, start, 150);
    let file = file_named(&path, |name| matches!(name, FileName::Hour { .. }));
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let range = start..MORNING + HOUR;

    let (points, _) = read_with_file_gone(
        &path,
        &file,
        1,
        Level::Minute,
        range.clone(),
        Points::new(&lines),
    );

    let mut whole = Points::new(&lines);
    Reader::new()
        .read_at(&path, range, Level::Minute, &mut whole)
        .unwrap();
    assert_eq!(
        (points.gaps(), spans_drawn(&points, &lines)),
        ([].as_slice(), spans_drawn(&whole, &lines))
    );
    assert_ne!(spans_drawn(&whole, &lines), Vec::new());
}

#[test]
fn a_day_file_gone_after_its_listing_is_read_from_the_next_listing() {
    // Goal: a day file gone after the listing is read from the next listing and drawn as if it
    // had never gone, rather than drawn as a gap with its hours read from their hour files
    // (TASK-224 AC #9). Method: record 23:58 to 00:03 and seal, so the seal builds the day's
    // file, and read 22:00 to 01:00 at the hour level with the day file gone after the first
    // listing and back by the second.
    let scratch = Scratch::new("read-gone-day");
    let midnight = (MORNING / DAY + 1) * DAY;
    let path = recorded_from(&scratch.0, midnight - 2 * MINUTE, 5 * MINUTE);
    let file = file_named(&path, |name| matches!(name, FileName::Day { .. }));
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let range = midnight - 2 * HOUR..midnight + HOUR;

    let (points, _) = read_with_file_gone(
        &path,
        &file,
        1,
        Level::Hour,
        range.clone(),
        Points::new(&lines),
    );

    let whole = read_whole(&path, Level::Hour, range, &lines);
    assert_eq!(
        (points.gaps(), spans_drawn(&points, &lines)),
        ([].as_slice(), spans_drawn(&whole, &lines))
    );
    assert_ne!(spans_drawn(&whole, &lines), Vec::new());
}

#[test]
fn an_hour_gone_at_three_listings_falls_back_to_minutes() {
    // Goal: a repeated rename must not hide intact child minutes.
    // Method: hide the hour on every listing and compare with its original spans.
    let scratch = Scratch::new("read-gone-hour-thrice");
    let start = MORNING + 58 * MINUTE;
    let path = recorded_from(&scratch.0, start, 150);
    let file = file_named(&path, |name| matches!(name, FileName::Hour { .. }));
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let range = start..MORNING + HOUR;

    let expected = read_whole(&path, Level::Minute, range.clone(), &lines);
    let (points, _) =
        read_with_file_gone(&path, &file, 3, Level::Minute, range, Points::new(&lines));

    assert!(points.gaps().is_empty());
    assert_eq!(spans_drawn(&points, &lines), spans_drawn(&expected, &lines));
}

#[test]
fn a_day_directory_past_its_bound_draws_the_minutes_it_listed_and_a_gap_of_its_day() {
    // Goal: a listing that stops at its bound costs only what it may have left out, so the read
    // draws the files it listed and names the rest of their day a gap, since a listing's order
    // says nothing about which files it left out (TASK-224 AC #9; docs/recording-format.md,
    // Listing directories). Method: record and seal three minutes, and read them at the second
    // level through a reader whose listing of a day directory hands on two entries.
    let scratch = Scratch::new("read-day-past-bound");
    let path = recorded(&scratch.0);
    assert_eq!(files(&path).len(), 3);
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let mut points = Points::new(&lines);

    Reader::bounded(ListingBounds {
        open_entries: OPEN_ENTRIES_MAX,
        day_entries: 2,
    })
    .read_at(&path, RANGE, Level::Second, &mut points)
    .unwrap();

    let whole = read_whole(&path, Level::Second, RANGE, &lines);
    let drawn = values_drawn(&points, &lines);
    let minutes = minutes_of(&drawn);
    assert_eq!(
        (points.gaps(), minutes.len(), drawn),
        (
            gaps_of(&lines, RANGE).as_slice(),
            2,
            within(&values_drawn(&whole, &lines), &minutes)
        )
    );
}

#[test]
fn a_day_directory_past_its_bound_draws_the_spans_it_listed_and_a_gap_of_its_day() {
    // Goal: at a level of summaries, as at the second level, a listing that stops at its bound
    // draws the files it listed and names the rest of their day a gap (TASK-224 AC #9). Method:
    // record and seal three minutes, and read them at the minute level through a reader whose
    // listing of a day directory hands on two entries.
    let scratch = Scratch::new("read-day-past-bound-spans");
    let path = recorded(&scratch.0);
    assert_eq!(files(&path).len(), 3);
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let mut points = Points::new(&lines);

    Reader::bounded(ListingBounds {
        open_entries: OPEN_ENTRIES_MAX,
        day_entries: 2,
    })
    .read_at(&path, RANGE, Level::Minute, &mut points)
    .unwrap();

    let whole = read_whole(&path, Level::Minute, RANGE, &lines);
    let drawn = spans_drawn(&points, &lines);
    let minutes = minutes_of(&drawn);
    assert_eq!(
        (points.gaps(), minutes.len(), drawn),
        (
            gaps_of(&lines, RANGE).as_slice(),
            2,
            within(&spans_drawn(&whole, &lines), &minutes)
        )
    );
}

#[test]
fn an_open_directory_past_its_bound_draws_the_files_it_listed_and_a_gap_of_the_range() {
    // Goal: a listing of `open/` that stops at its bound draws the open files it listed and
    // names the seconds the rest may hold a gap (TASK-224 AC #9). Method: record 10:00 to
    // 10:01:15 with no minute sealed, so `open/` holds the open files of two minutes, and read
    // the two minutes at the second level through a reader whose listing of `open/` hands on
    // one entry.
    let scratch = Scratch::new("read-open-past-bound");
    let path = appended(&scratch.0, MORNING, 75);
    assert_eq!(names(&path.join("open")).len(), 2);
    let lines = [Line::CpuBusy, Line::MemoryWired];
    let range = MORNING..MORNING + 2 * MINUTE;
    let mut points = Points::new(&lines);

    Reader::bounded(ListingBounds {
        open_entries: 1,
        day_entries: DAY_ENTRIES_MAX,
    })
    .read_at(&path, range.clone(), Level::Second, &mut points)
    .unwrap();

    let whole = read_whole(&path, Level::Second, range.clone(), &lines);
    let drawn = values_drawn(&points, &lines);
    let minutes = minutes_of(&drawn);
    assert_eq!(
        (points.gaps(), minutes.len(), drawn),
        (
            gaps_of(&lines, range).as_slice(),
            1,
            within(&values_drawn(&whole, &lines), &minutes)
        )
    );
}

#[test]
fn an_open_directory_past_its_bound_is_a_gap_of_every_day_a_longer_range_reads() {
    // Goal: an open file's name gives only its minute of the day, and a dead run's leftover may be
    // of any day, so a listing of `open/` that stops at its bound may leave out a file of any day
    // a range of a day or more reads, and the gap covers the whole range (TASK-224 AC #9; docs/
    // recording-format.md, Listing directories). Method: record 10:00 to 10:01:15 with no minute
    // sealed, and read the week to 10:10 at the ten-minute level through a reader whose listing
    // of `open/` hands on one entry.
    let scratch = Scratch::new("read-open-past-bound-week");
    let path = appended(&scratch.0, MORNING, 75);
    let lines = [Line::CpuBusy];
    let end = MORNING + 10 * MINUTE;
    let mut points = Points::new(&lines);

    Reader::bounded(ListingBounds {
        open_entries: 1,
        day_entries: DAY_ENTRIES_MAX,
    })
    .read_at(&path, end - 7 * DAY..end, Level::TenMinutes, &mut points)
    .unwrap();

    assert_eq!(points.gaps(), gaps_of(&lines, end - 7 * DAY..end));
}

/// Reads `range` of the recording at `path` at `level` into `points`, with `file` gone
/// when the reader opens it after each of the reader's first `listings` listings of its day, as
/// a seal or retention can move a file after a listing, and back before the next listing; and
/// the steps of the read.
pub(super) fn read_with_file_gone(
    path: &Path,
    file: &Path,
    listings: usize,
    level: Level,
    range: Range<u64>,
    mut points: Points,
) -> (Points, Vec<ReadStep>) {
    let steps = Arc::new(Mutex::new(Vec::new()));
    let hidden = path.with_extension("hidden");
    let (seen, file) = (Arc::clone(&steps), file.to_path_buf());
    let mut listed = 0;
    let mut reader = Reader::watched(move |step| {
        seen.lock().unwrap().push(step);
        match step {
            ReadStep::DayListed(_) if listed < listings => {
                listed += 1;
                std::fs::rename(&file, &hidden).unwrap();
            }
            ReadStep::Gone(_) => std::fs::rename(&hidden, &file).unwrap(),
            ReadStep::DayListed(_) | ReadStep::LeadingListed => {}
        }
    });
    reader.read_at(path, range, level, &mut points).unwrap();

    let steps = steps.lock().unwrap().clone();
    (points, steps)
}

/// The name of the file at `path` in a recording.
fn name_of(path: &Path) -> FileName {
    let directory = path
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    name_parse(directory, path.file_name().unwrap().to_str().unwrap()).unwrap()
}

/// A recording in `directory` of a run that read CPU ticks, wired memory and two interfaces'
/// received bytes each second from 10:00 to 10:03:10, its first three minutes sealed.
pub(super) fn recorded(directory: &Path) -> PathBuf {
    recorded_from(directory, MORNING, 190)
}

/// A recording in `directory` of a run that read as `recorded` does for `ticks` seconds from
/// wall second `start`, sealed as far as one pass of the seal reaches.
fn recorded_from(directory: &Path, start: u64, ticks: u64) -> PathBuf {
    let (path, mac, mut process) = appended_run(directory, start, ticks);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    path
}

/// A recording in `directory` of a run that read as `recorded` does for `ticks` seconds from
/// wall second `start`, and ended there with no minute sealed.
fn appended(directory: &Path, start: u64, ticks: u64) -> PathBuf {
    appended_run(directory, start, ticks).0
}

/// A recording in `directory` of a run that read as `recorded` does for `ticks` seconds from
/// wall second `start`, with no minute sealed yet, and the Mac and the run.
fn appended_run(directory: &Path, start: u64, ticks: u64) -> (PathBuf, Mac, Process) {
    let path = recording_path(directory);
    // A booted Mac's wall clock reads a minute past the second it is given.
    let mut mac = Mac::booted_at(start - MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..ticks {
        cpu_second_at(&mut second, &mac, tick);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("memory_wired_bytes"),
                instance: 0,
            },
            value: 1_000_000_000 + i64::try_from(tick).unwrap(),
        });
        for interface in 0..2 {
            second.machine.push(MachineValue {
                series: received_bytes(interface),
                value: 1_000,
            });
        }
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    (path, mac, process)
}

/// The series of the bytes interface `instance` received.
fn received_bytes(instance: u32) -> Series {
    Series {
        reading: code("interface_received_bytes"),
        instance,
    }
}

/// The path of the minute file of 10:01 in the recording at `path`.
fn minute_file(path: &Path) -> PathBuf {
    minute_file_of(path, DAMAGED.start / MINUTE)
}

/// The path of the minute file of `wall_minute` in the recording at `path`.
pub(super) fn minute_file_of(path: &Path, wall_minute: u64) -> PathBuf {
    file_named(path, |name| {
        let FileName::Minute {
            wall_minute: minute,
            ..
        } = name
        else {
            return false;
        };
        *minute == wall_minute
    })
}

/// The path of the one file of the recording at `path` whose name `wanted` takes.
pub(super) fn file_named(path: &Path, wanted: impl Fn(&FileName) -> bool) -> PathBuf {
    let found: Vec<PathBuf> = files(path)
        .into_iter()
        .filter(|(directory, name)| name_parse(directory, name).is_ok_and(|name| wanted(&name)))
        .map(|(directory, name)| path.join(directory).join(name))
        .collect();
    assert_eq!(found.len(), 1);
    found[0].clone()
}

/// Cuts the file at `path` in half.
pub(super) fn truncated(path: &Path) {
    let bytes = std::fs::read(path).unwrap();
    std::fs::write(path, &bytes[..bytes.len() / 2]).unwrap();
}

/// The id of a minute file's column of the ten-second summaries of the CPU busy share.
fn cpu_busy_summaries() -> u64 {
    ids::line_summary(LineForm::Sum, Line::CpuBusy.code())
}

/// Writes the minute file of 10:01 in the recording at `path` again with the CPU busy summary of
/// its fourth ten-second span changed by `change`, every CRC made to match.
fn minute_summary_changed(path: &Path, change: impl FnOnce(&mut LineSummary)) {
    let file = minute_file(path);
    let (mut columns, fields) = columns_of(&std::fs::read(&file).unwrap(), MINUTE_MAGIC);
    let column = columns
        .iter_mut()
        .find(|column| column.id == cpu_busy_summaries())
        .unwrap();
    let mut cursor = Cursor::new(&column.bytes);
    let instance = cursor.unsigned().unwrap();
    let mut spans: Vec<_> = (0..SPANS)
        .map(|_| LineForm::Sum.decode(&mut cursor, 10).unwrap().0)
        .collect();
    assert!(cursor.is_empty());
    change(&mut spans[3]);
    let mut raw = vec![0; 4_096];
    let mut writer = Writer::new(&mut raw);
    writer.unsigned(instance).unwrap();
    let mut count = 1;
    for span in &spans {
        count += line_summary_encode(span, &mut writer).unwrap();
    }
    column.count = u32::try_from(count).unwrap();
    let length = writer.length();
    raw.truncate(length);
    column.bytes = raw;
    std::fs::write(
        &file,
        columns_written(&(columns, fields), MINUTE_MAGIC).unwrap(),
    )
    .unwrap();
}

/// Flips a byte of column `id` of the minute file of 10:01 in the recording at `path`, so the
/// column's CRC no longer matches its bytes and the file's header still does.
fn minute_column_damaged(path: &Path, id: u64) {
    column_damaged(&minute_file(path), MINUTE_MAGIC, id);
}

/// Flips a byte of the runs column of the day file `day`, so the column's CRC no longer matches
/// its bytes and the file's header still does.
fn day_runs_damaged(day: &Path) {
    use crate::period::{Period, ids as period_ids};
    column_damaged(day, Period::Day.magic(), period_ids::RUNS);
}

/// Flips a byte of column `id` of the file `file`, whose magic is `magic`, so the column's CRC no
/// longer matches its bytes and the file's header still does.
pub(super) fn column_damaged(file: &Path, magic: [u8; 8], id: u64) {
    let mut bytes = std::fs::read(file).unwrap();
    let mut columns = ColumnFile::new();
    columns.read(bytes.as_slice(), magic).unwrap();
    let entry = columns
        .entries()
        .iter()
        .find(|entry| entry.id == id)
        .copied()
        .unwrap();
    let damaged = usize::try_from(entry.offset + entry.stored_bytes / 2).unwrap();
    bytes[damaged] ^= 1;
    std::fs::write(file, bytes).unwrap();
}

/// Each point's first wall second and what each line of `lines` reads there.
fn values_drawn(points: &Points, lines: &[Line]) -> Vec<(u64, Vec<Option<f64>>)> {
    (0..points.count())
        .map(|index| {
            let values = lines
                .iter()
                .map(|&line| points.value(index, line))
                .collect();
            (points.wall_second(index), values)
        })
        .collect()
}

/// What a line reads at a point and the highest it reached there.
type Drawn = (Option<f64>, Option<High>);

/// Each point's first wall second, and what each line of `lines` reads there and the highest it
/// reached, with that reading's name.
fn spans_drawn(points: &Points, lines: &[Line]) -> Vec<(u64, Vec<Drawn>)> {
    (0..points.count())
        .map(|index| {
            let drawn = lines
                .iter()
                .map(|&line| (points.value(index, line), points.high(index, line)))
                .collect();
            (points.wall_second(index), drawn)
        })
        .collect()
}

/// How many points of each of the three minutes of `RANGE` give `line` a value.
pub(super) fn values_per_minute(points: &Points, line: Line) -> [usize; 3] {
    let mut counts = [0; 3];
    for index in 0..points.count() {
        if points.value(index, line).is_some() {
            let minute = (points.wall_second(index) - RANGE.start) / MINUTE;
            counts[usize::try_from(minute).unwrap()] += 1;
        }
    }
    counts
}

/// Reads `range` of the recording at `path` at `level` into points of `lines`, through a reader
/// whose listings hand on every entry.
fn read_whole(path: &Path, level: Level, range: Range<u64>, lines: &[Line]) -> Points {
    let mut points = Points::new(lines);
    Reader::new()
        .read_at(path, range, level, &mut points)
        .unwrap();
    points
}

/// A gap of each line of `lines` over wall seconds `seconds`.
fn gaps_of(lines: &[Line], seconds: Range<u64>) -> Vec<Gap> {
    lines
        .iter()
        .map(|&line| Gap {
            line,
            seconds: seconds.clone(),
        })
        .collect()
}

/// The wall minutes of the points of `drawn`, each once.
fn minutes_of<T>(drawn: &[(u64, T)]) -> BTreeSet<u64> {
    drawn.iter().map(|(second, _)| second / MINUTE).collect()
}

/// The points of `drawn` within the wall minutes `minutes`.
fn within<T: Clone>(drawn: &[(u64, T)], minutes: &BTreeSet<u64>) -> Vec<(u64, T)> {
    drawn
        .iter()
        .filter(|(second, _)| minutes.contains(&(second / MINUTE)))
        .cloned()
        .collect()
}

#[test]
fn a_dropped_process_row_reaches_the_held_and_reduced_app_totals_once() {
    // Goal: each lost process leaves evidence even if it has no surviving owner.
    // Method: write only the counts of omitted rows, refused PIDs and vanished PIDs.
    // Check the exact hold and Other, then repeat at every level after the day build.
    let scratch = Scratch::new("dropped-process");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING - MINUTE);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    cpu_second_at(&mut second, &mac, 1);
    for (name, value) in [
        ("process_rows_left_out", 2),
        ("processes_refused", 3),
        ("processes_gone", 4),
    ] {
        second.machine.push(MachineValue {
            series: Series {
                reading: code(name),
                instance: 0,
            },
            value,
        });
    }
    assert_eq!(process.append(&second), Outcome::Written);
    let check = || {
        let measure = super::apps_tests::CPU;
        let mut points = Points::with_apps(&[], &[measure]);
        for level in Level::ALL {
            Reader::new()
                .read_at(&path, MORNING..MORNING + HOUR, level, &mut points)
                .unwrap();
            let ranked = points.ranked_apps(measure).unwrap();
            let expected = super::Evidence {
                measured: 0,
                missing: 4,
                refused: 3,
                dropped: 2,
            };
            assert_eq!(ranked.evidence(), expected, "{level:?}");
            let other = points.app_points(measure, &[]).unwrap();
            assert_eq!(
                other.evidence(0, super::OwnerLine::Other),
                ranked.evidence()
            );
            assert_eq!(other.value(0, super::OwnerLine::Other), None);
            if level == Level::Second {
                let held = points
                    .ranked_apps_of(measure, points.place(0).name())
                    .unwrap();
                assert_eq!(held.evidence(), ranked.evidence());
            }
        }
    };
    check();
    mac.wait(DAY);
    drop(process);
    let _next = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    check();
}
