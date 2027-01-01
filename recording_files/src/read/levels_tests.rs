use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use super::tests::{cpu_second_at, machine_sorted};
use super::{Points, Reader, ReadingName};
use crate::directory::tests::Scratch;
use crate::level::{Level, PLOT_PIXELS_MAX};
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, files, names, recording_path};
use crate::lifecycle::{Outcome, no_steps};
use crate::lines::{CpuLevel, Line, SecondReadings, line_value};
use crate::names::{FileName, date_name, minute_name, name_parse};
use crate::second::Second;
use crate::summary::measure_named;

mod coverage;

const MINUTE: u64 = 60;
const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;
/// 2026-12-01 at 10:00 UTC.
const MORNING: u64 = 1_796_119_200;
/// 2026-12-02 at 00:00 UTC.
const MIDNIGHT: u64 = (MORNING / DAY + 1) * DAY;

/// A span's first wall second, the mean of its readings and its highest reading with that
/// reading's name.
type Span = (u64, Option<f64>, Option<(f64, ReadingName)>);

#[test]
fn ten_second_spans_of_sealed_minutes_keep_their_mean_and_highest_reading() {
    // Goal: a chart at the ten-second level draws the mean of each span's readings and reaches
    // its highest, named by the second, run, part and tick that read it, so a hold reaches it
    // (TASK-224 AC #3; GLOSSARY.md Peak). Method: record two minutes and seal them, then read
    // the CPU busy share of those minutes at the ten-second level and compare it with the spans
    // of the seconds written.
    let scratch = Scratch::new("read-ten-seconds");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..130, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    parts_named(&path, &mut written);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(
            &path,
            MORNING..MORNING + 2 * MINUTE,
            Level::TenSeconds,
            &mut points,
        )
        .unwrap();

    assert_eq!(
        spans_drawn(&points, Line::CpuBusy),
        spans_of(&written, Level::TenSeconds, MORNING..MORNING + 2 * MINUTE)
    );
}

#[test]
fn a_point_of_the_second_level_names_its_own_reading_as_its_highest() {
    // Goal: a chart at the second level names, for each point, the reading that read its
    // highest, which is the point's own reading, by the second, run, part and tick that read it,
    // so a pick of a line's highest holds that reading even where another run read the same
    // second (GLOSSARY.md Peak). Method: record two minutes and seal them, then read the CPU busy
    // share of those minutes at the second level and compare it with the seconds written.
    let scratch = Scratch::new("read-seconds-named");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..130, &mut written);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    parts_named(&path, &mut written);
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(
            &path,
            MORNING..MORNING + 2 * MINUTE,
            Level::Second,
            &mut points,
        )
        .unwrap();

    // The first tick reads no busy share, which takes a tick before it, so it names no highest.
    let mut expected = vec![(MORNING, None, None)];
    expected.extend(spans_of(
        &written,
        Level::Second,
        MORNING..MORNING + 2 * MINUTE,
    ));
    assert_eq!(spans_drawn(&points, Line::CpuBusy), expected);
}

#[test]
fn minute_spans_of_an_ended_hour_come_from_its_hour_file_across_runs() {
    // Goal: a chart at the minute level reads an ended hour from its hour file alone, and a span
    // two runs share keeps the highest of both, named with the run that read it (docs/
    // recording-format.md, Which file a reader takes). Method: record from 10:57:30 to 10:59:01,
    // crash, and start a second run that records past 11:00 and reads 10:59's highest reading,
    // so the seal builds hour 10's file from both runs' minute files; read 10:58 to 11:00 at the
    // minute level and count the files opened.
    let scratch = Scratch::new("read-hour-file");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MORNING + 57 * MINUTE + 30);
    let mut written = Vec::new();
    let mut first = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut first, &mut mac, 0..92, &mut written);
    drop(first);
    mac.wait(5);
    let mut second = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    record(&mut second, &mut mac, 0..80, &mut written);
    second.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    parts_named(&path, &mut written);
    assert!(
        files(&path).iter().any(|(directory, name)| matches!(
            name_parse(directory, name),
            Ok(FileName::Hour { .. })
        ))
    );
    let range = MORNING + 58 * MINUTE..MORNING + HOUR;
    let expected = spans_of(&written, Level::Minute, range.clone());
    assert_eq!(highest_run(&expected[1]), [2; 16]);
    let mut points = Points::new(&[Line::CpuBusy]);
    let mut reader = Reader::new();

    reader
        .read_at(&path, range, Level::Minute, &mut points)
        .unwrap();

    assert_eq!(spans_drawn(&points, Line::CpuBusy), expected);
    assert_eq!(reader.files_read(), 1);
}

#[test]
fn ten_minute_and_hour_spans_of_an_ended_day_come_from_its_day_file() {
    // Goal: a chart at the ten-minute or hour level reads an ended day from its day file alone,
    // not from the hour files the day file replaces, and merges into each span the readings of
    // every file after midnight that holds one (docs/recording-format.md, Which file a reader
    // takes). Method: record from 22:58:30 to 23:00, crash, and record again from 23:58 to
    // 00:03, so the seal builds the files of hours 22 and 23 and the day's; then read across
    // midnight at each level and count the files opened: the day file, the two minute files
    // after midnight and the open file of the current minute.
    let scratch = Scratch::new("read-day-file");
    let path = recording_path(&scratch.0);
    let written = recorded_across_midnight(&path);
    let reads = [
        (
            Level::TenMinutes,
            MIDNIGHT - 70 * MINUTE..MIDNIGHT + 10 * MINUTE,
        ),
        (Level::Hour, MIDNIGHT - 2 * HOUR..MIDNIGHT + HOUR),
    ];

    let drawn = reads.clone().map(|(level, range)| {
        let mut points = Points::new(&[Line::CpuBusy]);
        let mut reader = Reader::new();
        reader.read_at(&path, range, level, &mut points).unwrap();
        (spans_drawn(&points, Line::CpuBusy), reader.files_read())
    });

    let expected = reads.map(|(level, range)| (spans_of(&written, level, range), 4));
    assert_eq!(drawn, expected);
}

#[test]
fn an_older_minute_draws_what_the_same_minute_sealed_now_does() {
    // Goal: an update keeps the charts of the days before it.
    // Method: keep a minute as Flightdeck 0.8.17 sealed it in one recording and its open file
    // sealed now in another, and compare the lines both draw at each level, and the Apps they name
    // and how many readings each measure had of them.
    use crate::minute::{MinuteEncoder, MinuteFile};
    use crate::open_file::{DecodedFile, OpenFileReader};
    use crate::test_files::{EVERY_ITEM_OLDER, EVERY_ITEM_OPEN};
    let header = MinuteFile::read(EVERY_ITEM_OLDER).unwrap().header().clone();
    let mut open = DecodedFile::new();
    OpenFileReader::new().read(EVERY_ITEM_OPEN, &mut open);
    let mut now = Vec::new();
    MinuteEncoder::new()
        .encode(&open, header.stamp, &mut now)
        .unwrap();
    let range = header.wall_minute * 60..(header.wall_minute + 1) * 60;
    let lines = [Line::CpuBusy, Line::LogicalCpuBusy(1), Line::FanSpeed(1)];
    // Neither holds the network, whose unread members the older one counts for no reason.
    let measures: Vec<usize> = (0..measure_named("network_bytes").unwrap()).collect();
    let drawn = |name: &str, minute: &[u8], level: Level| {
        let scratch = Scratch::new(name);
        let path = recording_path(&scratch.0);
        let day = path.join(date_name(header.wall_minute / 1_440).as_str());
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir(path.join("open")).unwrap();
        super::retention_tests::retention_saved(&path, b"86400", header.stamp + 1);
        let name = minute_name(header.wall_minute, header.run, header.part, header.stamp);
        std::fs::write(day.join(name.as_str()), minute).unwrap();
        let mut points = Points::with_apps(&lines, &measures);
        Reader::new()
            .read_at(&path, range.clone(), level, &mut points)
            .unwrap();
        assert!(!points.incomplete());
        let apps: Vec<_> = (measures.iter())
            .map(|&measure| {
                let ranked = points.ranked_apps(measure).unwrap();
                let mut keys: Vec<_> = ranked.ranked().iter().map(|app| &app.key).collect();
                keys.sort();
                format!("{keys:?} {:?}", ranked.evidence())
            })
            .collect();
        (lines.map(|line| spans_drawn(&points, line)), apps)
    };

    for level in [Level::Second, Level::TenSeconds, Level::Minute] {
        let older = drawn("older-minute", EVERY_ITEM_OLDER, level);

        assert!(older.0.iter().all(|spans| !spans.is_empty()));
        assert_eq!(older, drawn("older-minute-now", &now, level), "{level:?}");
    }
}

#[test]
fn warmed_hour_and_day_files_cannot_keep_a_peak_after_its_tick_expires() {
    // Goal: a summary that straddles the cutoff must agree with the retained raw seconds.
    // Method: seal through midnight, warm both levels, then cut through the last sealed minute.
    let scratch = Scratch::new("expiry-span");
    let path = recording_path(&scratch.0);
    let mut written = recorded_across_midnight(&path);
    let range = MIDNIGHT - 2 * HOUR..MIDNIGHT;
    let first = MIDNIGHT - 23;
    written.retain(|(name, _)| name.wall_second >= first);
    for level in [Level::Minute, Level::TenMinutes, Level::Hour] {
        let mut reader = Reader::new();
        let mut points = Points::new(&[Line::CpuBusy]);
        super::retention_tests::retention_saved(&path, b"86400", first + MINUTE);
        reader
            .read_at(&path, range.clone(), level, &mut points)
            .unwrap();
        assert!(points.count() > 1);

        super::retention_tests::retention_saved(&path, b"60", first + MINUTE);
        reader
            .read_at(&path, range.clone(), level, &mut points)
            .unwrap();

        assert_eq!(
            spans_drawn(&points, Line::CpuBusy),
            spans_of(&written, level, range.clone())
        );
    }
}

#[test]
fn a_second_read_of_summaries_reads_only_the_open_files_again() {
    // Goal: a chart over a day that follows the newest second reads again only what can still
    // change, since a sealed file never does, so a read each second does not decode every
    // hour of the day again (TASK-224 AC #5; decision.md decision 6).
    // Method: record across midnight so that a day file, two minute files and an open file
    // hold the range, read it at the ten-minute level twice, and count the files the second
    // read opens.
    let scratch = Scratch::new("read-summaries-again");
    let path = recording_path(&scratch.0);
    let written = recorded_across_midnight(&path);
    let range = MIDNIGHT - 70 * MINUTE..MIDNIGHT + 10 * MINUTE;
    let mut points = Points::new(&[Line::CpuBusy]);
    let mut reader = Reader::new();
    reader
        .read_at(&path, range.clone(), Level::TenMinutes, &mut points)
        .unwrap();
    let before = reader.files_read();

    reader
        .read_at(&path, range.clone(), Level::TenMinutes, &mut points)
        .unwrap();

    assert_eq!(reader.files_read() - before, 1);
    assert_eq!(
        spans_drawn(&points, Line::CpuBusy),
        spans_of(&written, Level::TenMinutes, range)
    );
}

#[test]
fn a_read_of_summaries_keeps_only_the_files_it_read() {
    // Goal: the decoded summaries a reader keeps are bounded by what its last read took, so a
    // page that moves across a month keeps no more than one range's files (TASK-224 AC #5).
    // Method: record across midnight, read the day before midnight at the ten-minute level, read
    // the minutes after it, then read the day again, and count the files the last read opens.
    let scratch = Scratch::new("read-summaries-bound");
    let path = recording_path(&scratch.0);
    recorded_across_midnight(&path);
    let before_midnight = MIDNIGHT - 2 * HOUR..MIDNIGHT;
    let mut points = Points::new(&[Line::CpuBusy]);
    let mut reader = Reader::new();
    reader
        .read_at(
            &path,
            before_midnight.clone(),
            Level::TenMinutes,
            &mut points,
        )
        .unwrap();
    reader
        .read_at(
            &path,
            MIDNIGHT..MIDNIGHT + 2 * MINUTE,
            Level::TenSeconds,
            &mut points,
        )
        .unwrap();
    let before = reader.files_read();

    reader
        .read_at(&path, before_midnight, Level::TenMinutes, &mut points)
        .unwrap();

    assert_eq!(reader.files_read() - before, 1);
}

#[test]
fn a_read_at_a_finer_level_takes_none_of_the_spans_kept_of_a_coarser_one() {
    // Goal: the spans a reader keeps of a file serve only a read at their own level, since an
    // hour's span cannot stand for its ten-minute spans.
    // Method: record across midnight, read the day before midnight at the hour level and then at
    // the ten-minute level, and compare the second read with the spans of the seconds written.
    let scratch = Scratch::new("read-summaries-level");
    let path = recording_path(&scratch.0);
    let written = recorded_across_midnight(&path);
    let before_midnight = MIDNIGHT - 2 * HOUR..MIDNIGHT;
    let mut points = Points::new(&[Line::CpuBusy]);
    let mut reader = Reader::new();
    reader
        .read_at(&path, before_midnight.clone(), Level::Hour, &mut points)
        .unwrap();

    reader
        .read_at(
            &path,
            before_midnight.clone(),
            Level::TenMinutes,
            &mut points,
        )
        .unwrap();

    assert_eq!(
        spans_drawn(&points, Line::CpuBusy),
        spans_of(&written, Level::TenMinutes, before_midnight)
    );
}

#[test]
fn a_read_of_other_lines_takes_none_of_the_spans_kept_of_the_lines_before() {
    // Goal: a chart that scrolls into view reads the lines of every chart in view on the reader
    // that read the others, and the spans a reader keeps of a file serve only a read of the
    // lines they hold, since they hold no span of another line.
    // Method: record across midnight, read the day before midnight at the ten-minute level for
    // the CPU busy line, then for that line and the fastest level's on the same reader, and
    // compare the busy line with the spans of the seconds written.
    let scratch = Scratch::new("read-summaries-lines");
    let path = recording_path(&scratch.0);
    let written = recorded_across_midnight(&path);
    let before_midnight = MIDNIGHT - 2 * HOUR..MIDNIGHT;
    let mut reader = Reader::new();
    reader
        .read_at(
            &path,
            before_midnight.clone(),
            Level::TenMinutes,
            &mut Points::new(&[Line::CpuBusy]),
        )
        .unwrap();
    let mut points = Points::new(&[Line::CpuBusy, Line::CpuLevelBusy(CpuLevel::Fastest)]);

    reader
        .read_at(
            &path,
            before_midnight.clone(),
            Level::TenMinutes,
            &mut points,
        )
        .unwrap();

    assert_eq!(
        spans_drawn(&points, Line::CpuBusy),
        spans_of(&written, Level::TenMinutes, before_midnight)
    );
}

#[test]
fn the_newest_span_grows_with_the_seconds_of_the_open_file() {
    // Goal: a chart that follows the newest second draws the newest span from the seconds no
    // minute file holds yet, and redraws it as they arrive (TASK-224 AC #3; GLOSSARY.md Point).
    // Method: record 10:00 to 10:01:15 and seal 10:00, read 10:00 to 10:02 at the minute level,
    // record 25 seconds more and read again.
    let scratch = Scratch::new("read-open-span");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let range = MORNING..MORNING + 2 * MINUTE;
    let mut points = Points::new(&[Line::CpuBusy]);
    let mut reader = Reader::new();
    let mut drawn = Vec::new();
    let mut expected = Vec::new();

    for ticks in [0..75, 75..100] {
        record(&mut process, &mut mac, ticks, &mut written);
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        parts_named(&path, &mut written);
        reader
            .read_at(&path, range.clone(), Level::Minute, &mut points)
            .unwrap();
        drawn.push(spans_drawn(&points, Line::CpuBusy));
        expected.push(spans_of(&written, Level::Minute, range.clone()));
    }

    assert_eq!(drawn, expected);
    assert_ne!(expected[0][1], expected[1][1]);
}

#[test]
fn spans_of_minutes_no_seal_has_passed_come_from_every_open_file_of_their_run() {
    // Goal: a chart that reads spans draws every second the open files hold, so the minutes a
    // run recorded since its last seal pass, before the one it appends to, are no gap until a
    // seal renames them (GLOSSARY.md Point). Method: record 10:00 to 10:02:10 with no seal pass,
    // which leaves the run three open files, and read 10:00 to 10:02 at the ten-second level.
    let scratch = Scratch::new("read-open-parts");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MORNING);
    let mut written = Vec::new();
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..130, &mut written);
    parts_named(&path, &mut written);
    assert_eq!(names(&path.join("open")).len(), 3);
    let range = MORNING..MORNING + 2 * MINUTE;
    let mut points = Points::new(&[Line::CpuBusy]);

    Reader::new()
        .read_at(&path, range.clone(), Level::TenSeconds, &mut points)
        .unwrap();

    assert_eq!(
        spans_drawn(&points, Line::CpuBusy),
        spans_of(&written, Level::TenSeconds, range)
    );
}

#[test]
fn a_read_takes_the_level_its_range_and_plot_width_give() {
    // Goal: a chart names its plot's width rather than a level, so no read at the second level
    // covers ten times its plot's pixels or more, which bounds the minute files a read decodes
    // (TASK-224.1 review, security.md finding 5; docs/recording-format.md, Which level a chart
    // reads). Method: record two minutes and seal them, then read them over a plot of 12 pixels,
    // one of which covers ten seconds, and of 13, and read the widest range a second-level read
    // of the widest plot would cover over a plot wider than that.
    let scratch = Scratch::new("read-plot-width");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MORNING);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut process, &mut mac, 0..130, &mut Vec::new());
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let range = MORNING..MORNING + 2 * MINUTE;
    let widest = MORNING..MORNING + 10 * u64::from(PLOT_PIXELS_MAX);
    let mut reader = Reader::new();

    let read = [(range.clone(), 12), (range.clone(), 13), (widest, u32::MAX)].map(
        |(range, plot_pixels)| {
            let mut points = Points::new(&[Line::CpuBusy]);
            reader.read(&path, range, plot_pixels, &mut points).unwrap();
            (points.level(), spans_drawn(&points, Line::CpuBusy))
        },
    );

    let mut at = |level| {
        let mut points = Points::new(&[Line::CpuBusy]);
        reader
            .read_at(&path, range.clone(), level, &mut points)
            .unwrap();
        (level, spans_drawn(&points, Line::CpuBusy))
    };
    let expected = [at(Level::TenSeconds), at(Level::Second)];
    assert_eq!(read[..2], expected);
    assert_eq!(read[2].0, Level::TenSeconds);
}

/// Records from 22:58:30 to 23:00 on run 1, and from 23:58 to 00:03 on run 2 after a crash, and
/// seals, so the files of hours 22 and 23 and the day's are built, and two minute files and an
/// open file follow midnight. The readings written, each named by its file's part.
fn recorded_across_midnight(path: &Path) -> Vec<(ReadingName, f64)> {
    let mut mac = mac_at(MIDNIGHT - HOUR - MINUTE - 30);
    let mut written = Vec::new();
    let mut first = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    record(&mut first, &mut mac, 0..90, &mut written);
    drop(first);
    mac.wait(58 * MINUTE);
    let mut second = Process::start(path, &mac, [2; 16], &mut no_steps).unwrap();
    record(&mut second, &mut mac, 0..5 * MINUTE, &mut written);
    let periods = |path: &Path| {
        files(path)
            .iter()
            .filter_map(|(directory, name)| match name_parse(directory, name) {
                Ok(FileName::Hour { wall_hour, .. }) => Some(wall_hour * HOUR),
                Ok(FileName::Day { wall_day, .. }) => Some(wall_day * DAY),
                _ => None,
            })
            .collect::<BTreeSet<u64>>()
    };
    for _ in 0..3 {
        second.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    parts_named(path, &mut written);
    assert_eq!(
        periods(path),
        BTreeSet::from([MIDNIGHT - DAY, MIDNIGHT - 2 * HOUR, MIDNIGHT - HOUR])
    );
    written
}

/// A Mac whose wall clock reads `wall_second`, booted a minute before.
fn mac_at(wall_second: u64) -> Mac {
    Mac::booted_at(wall_second - MINUTE)
}

/// The run that read the highest reading of `span`.
fn highest_run(span: &Span) -> [u8; 16] {
    span.2.expect("the span has a reading").1.run
}

/// Appends a second of each tick of `ticks` to `process`, a second apart, and adds each one's
/// name and CPU busy share to `written`, where it has one: a run's first tick has no elapsed
/// time.
fn record(
    process: &mut Process,
    mac: &mut Mac,
    ticks: Range<u64>,
    written: &mut Vec<(ReadingName, f64)>,
) {
    let mut second = Second::new();
    for tick in ticks {
        cpu_second_at(&mut second, mac, tick);
        assert_eq!(process.append(&second), Outcome::Written);
        let machine = machine_sorted(&second);
        let readings = SecondReadings::new(&second.tick, &machine, None, &[]);
        let name = ReadingName {
            wall_second: second.tick.wall_ns / SECOND_NS,
            run: process.run,
            part: 0,
            tick,
        };
        if let Some(value) = line_value(Line::CpuBusy, &readings) {
            written.push((name, value));
        }
        mac.wait(1);
    }
}

/// Names each reading of `written` with the part of the minute file or the open file of its
/// minute and run in the recording at `path`, since a run numbers its files' parts in turn.
fn parts_named(path: &Path, written: &mut [(ReadingName, f64)]) {
    let mut parts = BTreeMap::new();
    let mut open_parts = BTreeMap::new();
    for (directory, name) in files(path) {
        if let Ok(FileName::Minute {
            wall_minute,
            run,
            part,
            ..
        }) = name_parse(&directory, &name)
        {
            assert_eq!(parts.insert((run, wall_minute), part), None);
        }
    }
    for name in names(&path.join("open")) {
        if let Ok(FileName::Open {
            minute_of_day,
            run,
            part,
        }) = name_parse("open", &name)
        {
            assert_eq!(open_parts.insert((run, minute_of_day), part), None);
        }
    }
    for (name, _) in written {
        let wall_minute = name.wall_second / MINUTE;
        let part = parts
            .get(&(name.run, wall_minute))
            .or_else(|| open_parts.get(&(name.run, wall_minute % (DAY / MINUTE))));
        name.part = *part.expect("a file holds each reading written");
    }
}

/// The spans of `level` that start within `range`, each with the mean and the highest of the
/// readings `written` within it, the highest the earliest named of equal readings.
fn spans_of(written: &[(ReadingName, f64)], level: Level, range: Range<u64>) -> Vec<Span> {
    let span = level.span_seconds();
    let mut readings: BTreeMap<u64, Vec<(ReadingName, f64)>> = BTreeMap::new();
    for &(name, value) in written {
        let start = name.wall_second / span * span; // floors to its span's start
        if range.contains(&start) {
            readings.entry(start).or_default().push((name, value));
        }
    }
    let span_of = |(start, readings): (u64, Vec<(ReadingName, f64)>)| {
        let sum: f64 = readings.iter().map(|(_, value)| value).sum();
        let count = u32::try_from(readings.len()).unwrap();
        let (name, high) = (readings.into_iter())
            .max_by(|left, right| left.1.total_cmp(&right.1).then(right.0.cmp(&left.0)))
            .unwrap();
        (
            start,
            Some(mean_rounded(sum / f64::from(count))),
            Some((high, name)),
        )
    };
    readings.into_iter().map(span_of).collect()
}

/// `mean` to a thousandth, since an hour or day file keeps a mean to a part in two million, and a
/// mean of floats rounds by the order they were added in.
fn mean_rounded(mean: f64) -> f64 {
    (mean * 1e3).round() / 1e3
}

/// Each point's first wall second, what `line` reads there and the highest it reached.
fn spans_drawn(points: &Points, line: Line) -> Vec<Span> {
    (0..points.count())
        .map(|index| {
            (
                points.wall_second(index),
                points.value(index, line).map(mean_rounded),
                points.high(index, line).map(|high| (high.value, high.name)),
            )
        })
        .collect()
}

#[test]
#[should_panic(expected = "a read of seconds covers at most what any chart's widest plot reads")]
fn a_read_of_seconds_wider_than_any_chart_reads_panics() {
    // Goal: a read at the second level stays within the seconds the widest plot reads there, so
    // a caller that names the level cannot read a month of seconds into memory.
    // Method: read a second more than ten times the widest plot's pixels at the second level.
    let scratch = Scratch::new("read-seconds-too-wide");
    let path = recording_path(&scratch.0);
    let seconds = u64::from(PLOT_PIXELS_MAX) * 10 + 1;

    Reader::new()
        .read_at(
            &path,
            MORNING..MORNING + seconds,
            Level::Second,
            &mut Points::new(&[Line::CpuBusy]),
        )
        .unwrap();
}

#[test]
fn a_missing_renderer_keeps_the_ticks_loss_count_through_each_build() {
    // Omit the renderer while the machine reports a dropped value. Exact and
    // reduced reads must both explain that loss before and after the seal.
    let scratch = Scratch::new("gpu-evidence");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MIDNIGHT - 1);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    cpu_second_at(&mut second, &mac, 1);
    second.machine.push(crate::second::MachineValue {
        series: crate::second::Series {
            reading: crate::machine::code("machine_values_left_out"),
            instance: 0,
        },
        value: 1,
    });
    assert_eq!(process.append(&second), Outcome::Written);
    let check = || {
        let line = Line::GpuDriver(crate::lines::GpuStatistic::RendererPercent);
        let mut points = Points::new(&[line]);
        let mut reader = Reader::new();
        for level in Level::ALL {
            reader
                .read_at(&path, MIDNIGHT - HOUR..MIDNIGHT, level, &mut points)
                .unwrap();
            let counts = points.evidence(0, line);
            assert_eq!(points.value(0, line), None);
            assert_eq!((counts.missing, counts.dropped), (1, 1), "{level:?}");
        }
    };
    check();
    mac.wait(1);
    drop(process);
    let _next = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    check();
}

#[test]
fn an_idle_interface_and_a_reset_keep_their_counts_through_each_build() {
    // Goal: a chart can explain a partial zero after the seal, hour and day builds.
    // Method: record one idle interface then a tick lacking its delta. Check exact
    // and reduced reads before closing the part and after building the ended day.
    let scratch = Scratch::new("network-evidence");
    let path = recording_path(&scratch.0);
    let mut mac = mac_at(MIDNIGHT - 10);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=2 {
        cpu_second_at(&mut second, &mac, tick);
        if tick == 1 {
            second.machine.push(crate::second::MachineValue {
                series: crate::second::Series {
                    reading: crate::machine::code("interface_received_bytes"),
                    instance: 0,
                },
                value: 0,
            });
        }
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    let check = || {
        let line = Line::NetworkReceived;
        let mut points = Points::new(&[line]);
        let mut reader = Reader::new();
        for level in Level::ALL {
            reader
                .read_at(&path, MIDNIGHT - HOUR..MIDNIGHT, level, &mut points)
                .unwrap();
            assert_eq!(points.value(0, line), Some(0.0));
            let counts = points.evidence(0, line);
            assert_eq!(counts.measured, 1, "{level:?}");
            if level == Level::Second {
                assert_eq!(counts.missing, 0);
                assert_eq!(points.value(1, line), None);
                assert_eq!(points.evidence(1, line).missing, 1);
            } else {
                assert_eq!(counts.missing, 1, "{level:?}");
            }
        }
    };
    check();
    mac.wait(8);
    drop(process);
    let _next = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    assert!(files(&path).iter().any(|(directory, name)| {
        matches!(name_parse(directory, name), Ok(FileName::Day { .. }))
    }));
    check();
}
