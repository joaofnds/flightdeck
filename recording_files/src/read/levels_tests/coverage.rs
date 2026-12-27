use std::ops::Range;
use std::path::PathBuf;

use super::{
    FileName, HOUR, Level, Line, MIDNIGHT, MORNING, Mac, Outcome, Path, Points, Process, Reader,
    ReadingName, SECOND_NS, Scratch, Second, files, mac_at, name_parse, no_steps, recording_path,
    spans_drawn, spans_of,
};
use crate::ReadError;
use crate::lifecycle::harness::second_at;
use crate::machine::code;
use crate::period::{LeftOut, Period, PeriodFile, ids};
use crate::read::apps_tests::CPU;
use crate::read::gaps_tests::{column_damaged, file_named};
use crate::second::USER_NS;

const LINE: Line = Line::MemoryWired;
const START: u64 = MORNING + 5;
const RANGE: Range<u64> = MORNING..MORNING + HOUR;
const THREE_HOURS: Range<u64> = MORNING..MORNING + 3 * HOUR;
/// How a read past its memory is refused.
const PAST_MEMORY: ReadError = ReadError::Unreadable(std::io::ErrorKind::OutOfMemory);
/// What a reader at rest may hold, most of it the buffers each second's read of the open file
/// goes through.
const KEPT_BYTES_MAX: i64 = 8 * 1_024 * 1_024;

#[test]
fn a_sealed_minute_with_thirty_lines_and_app_rankings_fits_its_share_of_a_day() {
    // Goal: a day of sealed minutes fits the query allowance before any hours are built.
    // Method: charge one full minute with the Overview's line count and four App measures.
    use crate::directory::Directory;
    use crate::read::{open_cache::POINT_BYTES_MAX, plan::Plan};
    let scratch = Scratch::new("minute-share");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=60 {
        second_at(&mut second, &mac, tick, 1);
        second.machine[0].series.reading = code("memory_wired_bytes");
        second.machine[0].value = i64::try_from(tick).unwrap();
        second.processes[0].usage.values[USER_NS] = 1_000_000;
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let root = Directory::open(&path).unwrap();
    let range = MORNING..MORNING + super::DAY;
    let plan = Plan::new(&range, Level::Minute, 0);
    let mut lines = vec![LINE];
    lines.extend((0..29).map(Line::LogicalCpuBusy));
    let mut points = Points::with_apps(&lines, &[CPU, 1, 2, 3]);
    points.clear(Level::Minute, &range);
    let mut left = POINT_BYTES_MAX;

    Reader::new()
        .read_summaries(&root, &plan, &mut points, &mut left)
        .unwrap();

    let charged = POINT_BYTES_MAX - left;
    eprintln!("One minute charged {charged} bytes.");
    assert!(charged <= POINT_BYTES_MAX / 1_440);
    assert_eq!((points.count(), points.ticks(0)), (1, 60));
    assert_eq!(points.value(0, LINE), Some(30.5));
    assert_eq!(points.high(0, LINE).unwrap().name.tick, 60);
    assert_eq!(points.evidence(0, LINE).measured, 60);
    assert_eq!(points.evidence(0, Line::LogicalCpuBusy(28)).missing, 60);
    assert_eq!(app_totals(&points, range), (60_000_000, 60 * SECOND_NS));
}

#[test]
fn memory_and_overview_fit_a_day_of_apps_before_the_hour_files_are_built() {
    // One App exits and one starts, shifting every remaining key. A process
    // is refused on every sweep, and every App loses one energy reading.
    use crate::directory::Directory;
    use crate::read::{open_cache::POINT_BYTES_MAX, plan::Plan};

    let scratch = Scratch::new("app-share");
    let path = recording_path(&scratch.0);
    two_minutes_of_apps(&path);
    let root = Directory::open(&path).unwrap();
    for (level, mut points, span) in [
        (Level::Minute, Points::with_apps(&[LINE; 13], &[1]), 1_440),
        (
            Level::Minute,
            Points::with_apps(&[LINE; 30], &[CPU, 1, 2, 3]),
            1_440,
        ),
        (
            Level::TenSeconds,
            Points::with_apps(&[LINE; 30], &[CPU, 1, 2, 3]),
            360,
        ),
    ] {
        let mut cost = |reader: &mut Reader, from, minutes: u64| {
            let range = from..from + minutes * 60;
            let plan = Plan::new(&range, level, 0);
            // The desktop can still display the old results during the read.
            let visible = points.owners.clone();
            points.clear(level, &range);
            let mut left = POINT_BYTES_MAX;
            reader
                .read_summaries(&root, &plan, &mut points, &mut left)
                .unwrap();
            drop(visible);
            let apps = points.ranked_apps(1).unwrap();
            assert_eq!(apps.ranked().len(), if minutes == 1 { 80 } else { 81 });
            assert_eq!(apps.evidence().refused, minutes * 60);
            for app in apps.ranked() {
                let once = app.key.ends_with(b"/App00.app") || app.key.ends_with(b"/App80.app");
                let ticks = if once { 60 } else { minutes * 60 };
                assert_eq!(
                    apps.reading(app).sum,
                    i64::try_from(ticks).unwrap() * (160 << 20)
                );
            }
            if points.app_measures().contains(&3) {
                let energy = points.ranked_apps(3).unwrap();
                assert_eq!(energy.evidence().refused, minutes * (80 + 60));
            }
            POINT_BYTES_MAX - left
        };
        // Measure the extra minute on a cold read in either listing order.
        // On a repeat the cache must charge the same bytes. Each day directory
        // can start a fresh set of keys.
        let first = cost(&mut Reader::new(), MORNING, 1);
        let mut reader = Reader::new();
        let both = cost(&mut reader, MORNING, 2);
        let next = both - first;
        assert_eq!(cost(&mut reader, MORNING, 2), both);
        assert!(
            2 * first + (span - 2) * next <= POINT_BYTES_MAX,
            "{span} minutes at {level:?}: first used {first} bytes, next used {next}"
        );
        for from in [MORNING, MORNING + 60] {
            let mut reader = Reader::new();
            cost(&mut reader, from, 1);
            assert_eq!(cost(&mut reader, MORNING, 2), both);
        }
    }
}

#[test]
fn an_hour_of_apps_keeps_only_the_spans_a_wide_range_draws() {
    // Goal: a week of Apps fits a read, since each hour keeps a row for each span drawn and not
    // for each of its minutes. Method: build the hour file of two minutes, read it by ten
    // minutes, and compare the Apps with those of its minutes and the points kept with one.
    let scratch = Scratch::new("hour-of-apps");
    let path = recording_path(&scratch.0);
    two_minutes_of_apps(&path);
    let mac = mac_at(MORNING + 2 * HOUR);
    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let range = MORNING..MORNING + HOUR;
    let read = |reader: &mut Reader, level| {
        let mut points = Points::with_apps(&[LINE], &[CPU, 1, 2, 3]);
        reader
            .read_at(&path, range.clone(), level, &mut points)
            .unwrap();
        points
    };
    let minutes = read(&mut Reader::new(), Level::Minute);
    let mut reader = Reader::new();

    // A second read takes the spans the first one kept.
    for _ in 0..2 {
        let spans = read(&mut reader, Level::TenMinutes);

        assert_eq!((minutes.count(), spans.count()), (2, 1));
        for measure in [CPU, 1, 2, 3] {
            let expected = minutes.ranked_apps(measure).unwrap();
            let apps = spans.ranked_apps(measure).unwrap();
            assert_eq!(apps.ranked(), expected.ranked());
            assert_eq!(apps.evidence(), expected.evidence());
        }
        assert_eq!(reader.summarized.len(), 1);
        assert_eq!(reader.summarized[0].owner_points_max(), Some(1));
    }
    assert_eq!(reader.files_read(), 1);
}

#[test]
fn a_reader_gives_back_the_rooms_it_decoded_files_in() {
    // Goal: a window that once drew a long range does not hold the room of an hour file and a
    // minute file in each of its readers until it closes. Method: count what a reader keeps after
    // it read an hour from its hour file, and after it read the same minutes by the second.
    let scratch = Scratch::new("reader-rooms");
    let path = recording_path(&scratch.0);
    two_minutes_of_apps(&path);
    let read = |level, seconds: Range<u64>| {
        crate::allocator_count::bytes_kept_by(|| {
            let mut points = Points::with_apps(&[LINE], &[CPU]);
            let mut reader = Reader::on_one_thread();
            reader.read_at(&path, seconds, level, &mut points).unwrap();
            assert!(points.count() > 0);
            // Counted as kept, since the count ends before the allocator takes them back.
            std::mem::forget((points, reader));
        })
    };

    let minute = read(Level::Second, MORNING..MORNING + 60);
    let mac = mac_at(MORNING + 2 * HOUR);
    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let hour = read(Level::Minute, RANGE);

    assert!(minute < KEPT_BYTES_MAX, "{minute} bytes kept");
    assert!(hour < KEPT_BYTES_MAX, "{hour} bytes kept");
}

#[test]
fn a_reader_lets_go_of_a_long_range_once_it_reads_a_short_one() {
    // Goal: a window that once drew a day does not hold every minute of that day while it draws
    // the last minutes. Method: count what a reader keeps after it read an hour by the minute and
    // then a minute by the second, against a reader that read the minute alone.
    let scratch = Scratch::new("reader-lets-go");
    let path = recording_path(&scratch.0);
    two_minutes_of_apps(&path);
    let read = |levels: &[(Level, Range<u64>)]| {
        crate::allocator_count::bytes_kept_by(|| {
            let mut points = Points::with_apps(&[LINE], &[CPU]);
            let mut reader = Reader::on_one_thread();
            for (level, seconds) in levels {
                reader
                    .read_at(&path, seconds.clone(), *level, &mut points)
                    .unwrap();
                assert!(points.count() > 0);
            }
            // Counted as kept, since the count ends before the allocator takes them back.
            std::mem::forget(reader);
        })
    };

    let short = (Level::Second, MORNING..MORNING + 60);
    let alone = read(std::slice::from_ref(&short));
    let after_long = read(&[(Level::Minute, RANGE), short]);

    assert_eq!(after_long, alone);
}

#[test]
fn a_span_draws_the_mean_of_every_reading_it_holds() {
    // Goal: a span of the whole Mac draws at the level it held, so a spike in a second that begins
    // it does not stand for all of it, and a minute with fewer readings counts for less. Method:
    // record four minutes of a reading and a spike and one of a reading alone, and read them at
    // every level of spans while the newest is open, once sealed and from their hour file.
    let scratch = Scratch::new("span-means");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(START);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    let mut tick = 0;
    for minute in [
        &[1_000, 90][..],
        &[1_000, 10],
        &[1_000, 20],
        &[1_000, 30],
        &[35],
    ] {
        for &value in minute {
            second_at(&mut second, &mac, tick, 1);
            second.machine[0].series.reading = code("memory_wired_bytes");
            second.machine[0].value = value;
            assert_eq!(process.append(&second), Outcome::Written);
            mac.wait(1);
            tick += 1;
        }
        mac.wait(60 - u64::try_from(minute.len()).unwrap());
    }
    let check = |what: &str| {
        for level in [
            Level::TenSeconds,
            Level::Minute,
            Level::TenMinutes,
            Level::Hour,
        ] {
            let mut points = Points::new(&[LINE]);
            let mut reader = Reader::new();
            reader
                .read_at(&path, MORNING..MORNING + HOUR, level, &mut points)
                .unwrap();
            let means: Vec<_> = (0..points.count())
                .filter_map(|index| points.value(index, LINE))
                .collect();
            let expected: &[f64] = if level <= Level::Minute {
                &[545.0, 505.0, 510.0, 515.0, 35.0]
            } else {
                &[465.0]
            };
            assert_eq!(means, expected, "{what} by {level:?}");
        }
    };

    check("the newest minute open");
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    check("every minute sealed");
    mac.wait(HOUR);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    check("an hour file");
}

#[test]
fn an_hour_of_apps_counts_toward_one_read_at_every_level() {
    // Goal: an hour file of Apps fills the memory one read may hold as minute files do, since a
    // day of its minutes once took five times that. Method: read an hour with room for exactly
    // what it charges, more for each list of owners, and then with a byte less.
    use crate::directory::Directory;
    use crate::read::{open_cache::POINT_BYTES_MAX, plan::Plan};
    let scratch = Scratch::new("hour-charged");
    let path = recording_path(&scratch.0);
    two_minutes_of_apps(&path);
    let mac = mac_at(MORNING + 2 * HOUR);
    let mut process = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let range = MORNING..MORNING + HOUR;
    let root = Directory::open(&path).unwrap();

    for level in [Level::TenSeconds, Level::Minute, Level::TenMinutes] {
        let plan = Plan::new(&range, level, 0);
        let charged = |measures: &[usize]| {
            let mut reader = Reader::new();
            let mut points = Points::with_apps(&[LINE], measures);
            points.clear(level, &range);
            let mut left = POINT_BYTES_MAX;
            reader
                .read_summaries(&root, &plan, &mut points, &mut left)
                .unwrap();
            assert_eq!(reader.files_read(), 1);
            assert!(reader.summarized[0].owners_packed());

            let mut points = Points::with_apps(&[LINE], measures);
            points.clear(level, &range);
            let mut short = POINT_BYTES_MAX - left - 1;
            let refused = Reader::new().read_summaries(&root, &plan, &mut points, &mut short);
            assert_eq!(
                refused,
                Err(ReadError::Unreadable(std::io::ErrorKind::OutOfMemory))
            );
            POINT_BYTES_MAX - left
        };

        assert!(charged(&[CPU, 1, 2, 3]) > charged(&[CPU]));
    }
}

#[test]
fn a_read_past_its_memory_opens_no_minute_file_after_the_one_that_passed_it() {
    // Goal: a range too long for the memory of one read is refused soon, since the app then reads
    // it again over wider spans while its user waits. Method: read two minute files with room for
    // all their rows, and then for a byte.
    let scratch = Scratch::new("minutes-refused-soon");
    let path = recording_path(&scratch.0);
    two_minutes_of_apps(&path);
    let range = MORNING..MORNING + 120;

    assert_eq!(read_within(&path, &range, usize::MAX), (Ok(()), 2));
    assert_eq!(read_within(&path, &range, 1), (Err(PAST_MEMORY), 1));
}

#[test]
fn a_read_past_its_memory_opens_no_hour_file_after_the_one_that_passed_it() {
    // Goal: the same of hour files, which hold most of a range past an hour. Method: read three
    // with room for all their rows, and then for a byte.
    let scratch = Scratch::new("hours-refused-soon");
    let path = recording_path(&scratch.0);
    three_hour_files(&path);

    assert_eq!(read_within(&path, &THREE_HOURS, usize::MAX), (Ok(()), 3));
    assert_eq!(read_within(&path, &THREE_HOURS, 1), (Err(PAST_MEMORY), 1));
}

/// What a read by the minute of `range` with room for `left` bytes gives on one thread, and how
/// many files it opened.
fn read_within(path: &Path, range: &Range<u64>, mut left: usize) -> (Result<(), ReadError>, u64) {
    use crate::directory::Directory;
    use crate::read::plan::Plan;
    let mut reader = Reader::on_one_thread();
    let mut points = Points::with_apps(&[LINE], &[CPU]);
    points.clear(Level::Minute, range);
    let plan = Plan::new(range, Level::Minute, 0);
    let root = Directory::open(path).unwrap();

    let read = reader.read_summaries(&root, &plan, &mut points, &mut left);

    (read, reader.files_read())
}

/// Records five minute files in each hour of `THREE_HOURS` and builds each hour's file, which it
/// names, oldest first.
fn three_hour_files(path: &Path) -> Vec<PathBuf> {
    let mut mac = mac_at(START);
    for run in 1..=3 {
        let mut process = Process::start(path, &mac, [run; 16], &mut no_steps).unwrap();
        let values = (1..=5).map(|part| part * i64::from(run));
        record_parts(&mut process, &mut mac, values);
        mac.wait(HOUR - 5);
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    let hours: Vec<_> = (files(path).into_iter())
        .filter(|(date, name)| matches!(name_parse(date, name), Ok(FileName::Hour { .. })))
        .map(|(date, name)| path.join(date).join(name))
        .collect();
    assert_eq!(hours.len(), 3);
    hours
}

fn two_minutes_of_apps(path: &Path) {
    use crate::second::{
        Absence, DISK_READ_BYTES, ENERGY_NJ, MachineValue, RESIDENT_BYTES, Series,
    };
    use model::programs::Program;

    let mut mac = mac_at(MORNING);
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    let names = (0..81)
        .map(|id| format!("/Applications/{id:076}/App{id:02}.app"))
        .collect::<Vec<_>>();
    for tick in 1..=120 {
        // Use the tick width and nonzero counters of a recording already a day old.
        second_at(&mut second, &mac, 86_400 + tick, 80);
        second.machine[0].series.reading = code("memory_wired_bytes");
        second.machine.push(MachineValue {
            series: Series {
                reading: code("processes_refused"),
                instance: 0,
            },
            value: 1,
        });
        for (index, row) in second.processes.iter_mut().enumerate() {
            row.usage.values[RESIDENT_BYTES] = 160 << 20;
            row.usage.values[DISK_READ_BYTES] = 4_096;
            row.usage.values[ENERGY_NJ] = 1_000;
            row.program = if index == 0 && tick > 60 {
                80
            } else {
                u32::try_from(index).unwrap()
            };
            if tick % 60 == 25 {
                row.usage.withhold(ENERGY_NJ, Absence::Refused);
            }
        }
        let written = process.appender.append(&second, |id| Program {
            executable_name: b"App",
            app_path: Some(names[usize::try_from(id).unwrap()].as_bytes()),
        });
        assert_eq!(written, Outcome::Written);
        mac.wait(1);
    }
    process.appender.close();
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
}

#[test]
fn zooming_into_a_sealed_minute_restores_each_ten_second_peak() {
    // Read the same files at ten seconds, a minute and ten seconds again.
    // The finer read must still find all six points of each sealed minute.
    let scratch = Scratch::new("minute-zoom");
    let path = crate::read::gaps_tests::recorded(&scratch.0);
    let mut reader = Reader::new();
    let cold = scan(&mut reader, &path, Level::TenSeconds);
    let minutes = scan(&mut reader, &path, Level::Minute);
    assert_eq!(minutes.ticks(0), 60);

    let zoomed = scan(&mut reader, &path, Level::TenSeconds);

    assert_eq!(zoomed.ticks(0), 10);
    assert_eq!(spans_drawn(&zoomed, LINE), spans_drawn(&cold, LINE));
}

#[test]
fn a_lost_part_marks_the_surviving_zero_in_its_span() {
    // Goal: a zero from an intact part is a subtotal when its sibling was lost.
    // Method: seal three parts, lose the middle one and the counts of the hour that still held
    // it, and compare the affected span of machine and App values with the same span before.
    let scratch = Scratch::new("partial-span");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(START);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_parts(&mut process, &mut mac, [0, 100, 0].into_iter());
    mac.wait(HOUR);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut reader = Reader::new();
    let mut points = scan(&mut reader, &path, Level::TenSeconds);
    assert_eq!(points.evidence(0, LINE).refused, 0);
    let (date, minute) = files(&path)
        .into_iter()
        .find(|(date, file)| matches!(name_parse(date, file), Ok(FileName::Minute { part: 1, .. })))
        .unwrap();
    std::fs::remove_file(path.join(date).join(minute)).unwrap();
    let hour = file_named(&path, |name| matches!(name, FileName::Hour { .. }));
    column_damaged(&hour, Period::Hour.magic(), ids::LINE_COUNTS);
    // A file changed in place keeps its inode, by which a reader knows what it read before.
    std::fs::copy(&hour, scratch.0.join("damaged")).unwrap();
    std::fs::rename(scratch.0.join("damaged"), &hour).unwrap();
    for mut reader in [reader, Reader::new()] {
        reader
            .read_at(&path, RANGE, Level::TenSeconds, &mut points)
            .unwrap();
        assert!(points.incomplete());
        assert_eq!(points.value(0, LINE), Some(0.0));
        assert_eq!(points.evidence(0, LINE).refused, 1);
        assert_eq!(points.ranked_apps(CPU).unwrap().evidence().refused, 1);
        let other = points.app_points(CPU, &[]).unwrap();
        assert_eq!(other.evidence(0, crate::read::OwnerLine::Other).refused, 1);
    }
}

#[test]
fn the_peak_in_part_121_survives_partial_hour_and_day_builds() {
    // Goal: a build that leaves out five parts cannot lose their spike or change App totals.
    // Method: close every tick, put the only spike in part 121 and group an exact scan
    // independently. Compare warm and fresh reads through sealing, building and recovery.
    let scratch = Scratch::new("coverage");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(START);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let values = (1..=125).map(|value| if value == 122 { 999 } else { value });
    record_parts(&mut process, &mut mac, values);
    let mut reader = Reader::new();
    let exact = scan(&mut reader, &path, Level::Second);
    assert_eq!(exact.count(), 125);
    assert_eq!(exact.value(121, LINE), Some(999.0));
    // Tick zero has no prior reading from which to take a CPU change.
    let cpu_ms = (2..=125).sum::<i64>() - 122 + 999;
    assert_eq!(
        app_totals(&exact, RANGE),
        (cpu_ms * 1_000_000, 124 * SECOND_NS)
    );
    let check = |reader: &mut Reader| compare_readers(reader, &path, &exact);
    check(&mut reader);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    assert!((1..125).contains(&files(&path).len()));
    check(&mut reader);
    for _ in 0..2 {
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    assert_eq!(files(&path).len(), 125);
    check(&mut reader);

    mac.wait(HOUR);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let hour = period_file(&path, Period::Hour, 120, 5);
    check(&mut reader);
    mac.wait(MIDNIGHT - mac.wall_ns / SECOND_NS);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    // The day took its only hour, so its own input count cannot reveal the missing parts.
    let day = period_file(&path, Period::Day, 120, 0);
    check(&mut reader);
    check_fallback_bound(&path);

    drop(process);
    std::fs::remove_file(day).unwrap();
    std::fs::remove_file(hour).unwrap();
    check(&mut reader);
    let _restarted = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    period_file(&path, Period::Hour, 120, 5);
    period_file(&path, Period::Day, 120, 0);
    check(&mut reader);

    let (date, minute) = files(&path)
        .into_iter()
        .find(|(date, file)| matches!(name_parse(date, file), Ok(FileName::Minute { part: 5, .. })))
        .unwrap();
    std::fs::remove_file(path.join(date).join(minute)).unwrap();
    for level in [Level::Hour, Level::Second] {
        let mut points = Points::new(&[LINE]);
        reader.read_at(&path, RANGE, level, &mut points).unwrap();
        assert!(points.incomplete());
        assert_eq!(
            (0..points.count()).map(|i| points.ticks(i)).sum::<u64>(),
            124
        );
    }
}

#[test]
fn several_threads_read_a_range_as_one_does_where_an_hour_file_is_damaged() {
    // Goal: which thread decodes a file first never changes a chart. Method: cut the first of
    // three hours' files in half, and read them on one thread and on six.
    let scratch = Scratch::new("threads-agree");
    let path = recording_path(&scratch.0);
    let hours = three_hour_files(&path);
    let bytes = std::fs::read(&hours[0]).unwrap();
    std::fs::write(&hours[0], &bytes[..bytes.len() / 2]).unwrap();
    let read = |decode_threads: usize| {
        let mut reader = Reader {
            decode_threads,
            ..Reader::new()
        };
        let mut points = Points::with_apps(&[LINE], &[CPU]);
        (reader.read_at(&path, THREE_HOURS, Level::Hour, &mut points)).unwrap();
        let hours = [0, 1, 2].map(|hour| {
            let start = MORNING + hour * HOUR;
            let index = usize::try_from(hour).unwrap();
            let apps = app_totals(&points, start..start + HOUR);
            (points.value(index, LINE), apps)
        });
        (hours, reader.files_read())
    };

    let one = read(1);

    // Three hour files, and the five minute files of the hour whose file is damaged.
    assert_eq!(one.1, 8);
    assert_eq!(read(6), one);
}

// Check the actual retained payload boundary, without allocating a large recording.
fn check_fallback_bound(path: &Path) {
    use crate::directory::Directory;
    use crate::read::{open_cache::POINT_BYTES_MAX, plan::Plan};
    let root = Directory::open(path).unwrap();
    let plan = Plan::new(&RANGE, Level::Hour, 0);
    let mut reader = Reader::new();
    let mut points = Points::with_apps(&[LINE], &[CPU]);
    points.clear(Level::Hour, &RANGE);
    let mut left = POINT_BYTES_MAX;
    reader
        .read_summaries(&root, &plan, &mut points, &mut left)
        .unwrap();
    assert_eq!(points.ticks(0), 125);
    let charged = POINT_BYTES_MAX - left;
    let cold = reader.files_read();
    points.clear(Level::Hour, &RANGE);
    let mut exact = charged;
    reader
        .read_summaries(&root, &plan, &mut points, &mut exact)
        .unwrap();
    let warm = reader.files_read() - cold;
    assert_eq!((points.ticks(0), exact), (125, 0));
    points.clear(Level::Hour, &RANGE);
    let mut short = charged - 1;
    let result = reader.read_summaries(&root, &plan, &mut points, &mut short);
    assert_eq!(
        result,
        Err(ReadError::Unreadable(std::io::ErrorKind::OutOfMemory))
    );
    assert_eq!(points.count(), 0);
    eprintln!("125 parts charged {charged} bytes, cold {cold} files, warm {warm}");
    assert_eq!((cold, warm), (127, 2));
}

#[test]
fn app_totals_follow_the_same_whole_buckets_as_the_chart() {
    // Goal: a range cutting both edge spans must rank the same ticks before and after sealing.
    // Method: request seconds 5 through 14 and compare against an exact scan of 10 through 19.
    let scratch = Scratch::new("bucket-edges");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(START);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_parts(&mut process, &mut mac, 1..=20);
    let mut reader = Reader::new();
    let exact = scan(&mut reader, &path, Level::Second);
    let expected = app_totals(&exact, MORNING + 10..MORNING + 20);
    for sealed in [false, true] {
        if sealed {
            process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        }
        let mut points = Points::with_apps(&[LINE], &[CPU]);
        reader
            .read_at(&path, START..START + 10, Level::TenSeconds, &mut points)
            .unwrap();
        assert_eq!((points.count(), points.ticks(0)), (1, 10));
        assert_eq!(app_totals(&points, RANGE), expected);
        assert_eq!(app_totals(&points, START..START + 10), expected);
    }
}

#[test]
fn replacing_a_minute_under_its_name_invalidates_both_builds() {
    // Goal: neither a cached result nor an older complete hour or day can hide a new minute.
    // Method: seal two recordings that differ only at the first tick of the second bucket.
    // Warm every level, then rename that minute over its twin and compare with the new scan.
    let old = Scratch::new("old-minute");
    let new = Scratch::new("new-minute");
    let path = recording_path(&old.0);
    let twin = recording_path(&new.0);
    for (root, sixth) in [(&path, 6), (&twin, 999)] {
        let mut mac = mac_at(START);
        let mut process = Process::start(root, &mac, [1; 16], &mut no_steps).unwrap();
        let values = (1..=15).map(|value| if value == 6 { sixth } else { value });
        record_parts(&mut process, &mut mac, values);
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        mac.wait(MIDNIGHT - mac.wall_ns / SECOND_NS);
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    let hour = period_file(&path, Period::Hour, 15, 0);
    let day = period_file(&path, Period::Day, 15, 0);
    let mut warm = Reader::new();
    let before = scan(&mut warm, &path, Level::Second);
    let after = scan(&mut Reader::new(), &twin, Level::Second);
    assert_eq!(before.count(), 15);
    assert_eq!(after.count(), 15);
    assert_eq!(before.value(5, LINE), Some(6.0));
    assert_eq!(after.value(5, LINE), Some(999.0));
    let cpu_ms = (2..=15).sum::<i64>() - 6 + 999;
    assert_eq!(
        app_totals(&after, RANGE),
        (cpu_ms * 1_000_000, 14 * SECOND_NS)
    );
    compare_readers(&mut warm, &path, &before);
    let (date, name) = files(&path)
        .into_iter()
        .find(|(date, name)| matches!(name_parse(date, name), Ok(FileName::Minute { part: 5, .. })))
        .unwrap();

    std::fs::rename(twin.join(&date).join(&name), path.join(date).join(name)).unwrap();

    assert!(hour.is_file());
    assert!(day.is_file());
    compare_readers(&mut warm, &path, &after);
}

fn period_file(path: &Path, period: Period, ticks: u64, omitted_inputs: u64) -> PathBuf {
    let (date, name) = files(path)
        .into_iter()
        .find(|(date, name)| {
            matches!(
                (period, name_parse(date, name)),
                (Period::Hour, Ok(FileName::Hour { .. })) | (Period::Day, Ok(FileName::Day { .. }))
            )
        })
        .unwrap();
    let path = path.join(date).join(name);
    let file = std::fs::File::open(&path).unwrap();
    let built = PeriodFile::read(&file, period).unwrap();
    let omitted = LeftOut {
        inputs: omitted_inputs,
        ..LeftOut::default()
    };
    assert_eq!(built.header().left_out, omitted);
    let totals = built.header().totals(period, period.levels()[0]);
    assert_eq!(totals.iter().map(|span| span.seconds).sum::<u64>(), ticks);
    path
}

fn record_parts(process: &mut Process, mac: &mut Mac, values: impl Iterator<Item = i64>) {
    let mut second = Second::new();
    for (tick, value) in values.enumerate() {
        second_at(&mut second, mac, u64::try_from(tick).unwrap(), 1);
        second.machine[0].series.reading = code("memory_wired_bytes");
        second.machine[0].value = value;
        second.processes[0].usage.values[USER_NS] = value * 1_000_000;
        assert_eq!(process.append(&second), Outcome::Written);
        process.appender.close();
        mac.wait(1);
    }
}

fn scan(reader: &mut Reader, path: &Path, level: Level) -> Points {
    let mut points = Points::with_apps(&[LINE], &[CPU]);
    reader.read_at(path, RANGE, level, &mut points).unwrap();
    assert!(points.gaps().is_empty());
    points
}

fn exact_readings(points: &Points) -> Vec<(ReadingName, f64)> {
    (0..points.count())
        .map(|index| {
            let name = points.place(index).name();
            let part = u32::try_from(index).unwrap();
            assert_eq!(
                name,
                ReadingName {
                    wall_second: START + u64::from(part),
                    run: [1; 16],
                    part,
                    tick: u64::from(part)
                }
            );
            assert_eq!(points.ticks(index), 1);
            (name, points.value(index, LINE).unwrap())
        })
        .collect()
}

fn compare_readers(reader: &mut Reader, path: &Path, exact: &Points) {
    let readings = exact_readings(exact);
    compare(|level| scan(reader, path, level), exact, &readings);
    compare(
        |level| scan(&mut Reader::new(), path, level),
        exact,
        &readings,
    );
}

fn compare(mut read: impl FnMut(Level) -> Points, exact: &Points, readings: &[(ReadingName, f64)]) {
    for level in [
        Level::TenSeconds,
        Level::Minute,
        Level::TenMinutes,
        Level::Hour,
    ] {
        let expected = spans_of(readings, level, RANGE);
        let points = read(level);
        let drawn = spans_drawn(&points, LINE);
        assert_eq!(drawn.len(), expected.len());
        for (index, bucket) in expected.into_iter().enumerate() {
            assert_eq!(drawn[index], bucket, "{level:?} at {}", bucket.0);
            let span = bucket.0..bucket.0 + level.span_seconds();
            let count = readings
                .iter()
                .filter(|(name, _)| span.contains(&name.wall_second))
                .count();
            assert_eq!(points.ticks(index), u64::try_from(count).unwrap());
            assert_eq!(app_totals(&points, span.clone()), app_totals(exact, span));
        }
    }
    let seconds = read(Level::Second);
    assert_eq!(exact_readings(&seconds), readings);
    assert_eq!(app_totals(&seconds, RANGE), app_totals(exact, RANGE));
}

fn app_totals(points: &Points, span: Range<u64>) -> (i64, u64) {
    let apps = points.ranked_apps_in(CPU, span).unwrap();
    let [tool] = apps.ranked() else {
        panic!("one App recorded")
    };
    assert_eq!(tool.key, b"/Applications/Tool.app");
    (apps.reading(tool).sum, apps.elapsed_ns())
}
