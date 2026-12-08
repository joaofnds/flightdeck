use std::ops::Range;

use super::Plan;
use crate::level::{Level, level_for};
use crate::names::FileName;

/// The Overview plot's width at the app's default window, in the device pixels of a Retina
/// display, and in its points.
const OVERVIEW_PIXELS: u32 = 568;
const OVERVIEW_POINTS: u32 = 284;
const MINUTE: u64 = 60;
const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;
/// The wall day the recording below reaches, 2026-12-01, and its newest second, 10:30:15.
const TODAY: u64 = 20_788;
const NOW: u64 = TODAY * DAY + 10 * HOUR + 30 * MINUTE + 15;
/// The days before today the recording keeps day files of.
const DAYS_KEPT: u64 = 40;
const RUN: [u8; 16] = [7; 16];
/// A day file's bits when its build read every hour of the day.
const EVERY_HOUR: u64 = (1 << 24) - 1;
/// The oldest stamp a plan keeps where the retention period keeps every file listed.
const EVERY_STAMP: u64 = 0;

/// A recording of a day file for each of the last 40 ended days, an hour file for each of their
/// hours and today's ended hours, a minute file for each minute of today, and the current
/// minute's open file: what the plan chooses from.
fn listed() -> Vec<FileName> {
    let mut listed: Vec<FileName> = (TODAY - DAYS_KEPT..TODAY).map(day_file).collect();
    listed.extend(((TODAY - DAYS_KEPT) * 24..NOW / HOUR).map(hour_file));
    listed.extend((TODAY * DAY / MINUTE..NOW / MINUTE).map(minute_file));
    listed
}

fn day_file(wall_day: u64) -> FileName {
    FileName::Day {
        wall_day,
        stamp: (wall_day + 1) * DAY,
    }
}

fn hour_file(wall_hour: u64) -> FileName {
    FileName::Hour {
        wall_hour,
        stamp: (wall_hour + 1) * HOUR,
    }
}

fn minute_file(wall_minute: u64) -> FileName {
    FileName::Minute {
        wall_minute,
        run: RUN,
        part: 0,
        stamp: (wall_minute + 1) * MINUTE,
    }
}

/// The files of the day directories a read of the newest `range_seconds` over `plot_pixels`
/// takes, each day file with every hour, and the level it reads.
fn planned(range_seconds: u64, plot_pixels: u32) -> (Level, Vec<FileName>) {
    let level = level_for(range_seconds, plot_pixels);
    let plan = Plan::new(&(NOW + 1 - range_seconds..NOW + 1), level, EVERY_STAMP);
    let listed = listed();
    let days: Vec<(FileName, u64)> = plan
        .day_files(&listed)
        .into_iter()
        .map(|day| (day, EVERY_HOUR))
        .collect();
    (level, plan.files(&listed, &days))
}

/// The files the plan's sources name, oldest first: the day files of `days`, then the hour
/// files of `hours`, then the minute files of `minutes`.
fn sources(days: Range<u64>, hours: Range<u64>, minutes: Range<u64>) -> Vec<FileName> {
    let mut files: Vec<FileName> = days.map(day_file).collect();
    files.extend(hours.map(hour_file));
    files.extend(minutes.map(minute_file));
    files
}

macro_rules! plan_cases {
    ($($name:ident: $range:expr, $pixels:expr => $level:expr, $files:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a chart reads its level's spans from the coarsest files that keep them,
                // an ended day from its day file, an ended hour from its hour file, and the
                // current hour from its minute files (TASK-224 AC #3). Method: plan the newest
                // range over a plot's width on a recording that keeps every kind of file.
                let (level, mut files) = planned($range, $pixels);

                files.sort_by_cached_key(|file| file.name().as_str().to_owned());

                let mut expected: Vec<FileName> = $files;
                expected.sort_by_cached_key(|file| file.name().as_str().to_owned());
                assert_eq!((level, files), ($level, expected));
            }
        )*
    };
}

const TODAY_HOUR: u64 = TODAY * 24;
const NOW_MINUTE: u64 = NOW / MINUTE;
const CURRENT_HOUR_MINUTE: u64 = NOW / HOUR * 60;

plan_cases! {
    sixteen_minutes_read_the_minute_files_of_their_minutes:
        16 * MINUTE, OVERVIEW_PIXELS => Level::Second,
        sources(0..0, 0..0, NOW_MINUTE - 16..NOW_MINUTE);
    an_hour_reads_the_minute_files_of_its_minutes_though_an_hour_file_keeps_its_first_hour:
        HOUR, OVERVIEW_PIXELS => Level::Second,
        sources(0..0, 0..0, NOW_MINUTE - 60..NOW_MINUTE);
    six_hours_read_the_ended_hours_from_their_hour_files:
        6 * HOUR, OVERVIEW_PIXELS => Level::TenSeconds,
        sources(0..0, TODAY_HOUR + 4..TODAY_HOUR + 10, CURRENT_HOUR_MINUTE..NOW_MINUTE);
    an_hour_on_a_plot_of_points_reads_its_ended_hour_from_its_hour_file:
        HOUR, OVERVIEW_POINTS => Level::TenSeconds,
        sources(0..0, TODAY_HOUR + 9..TODAY_HOUR + 10, CURRENT_HOUR_MINUTE..NOW_MINUTE);
    a_day_reads_hour_files_and_no_day_file_at_the_minute_level:
        DAY, OVERVIEW_PIXELS => Level::Minute,
        sources(0..0, TODAY_HOUR - 14..TODAY_HOUR + 10, CURRENT_HOUR_MINUTE..NOW_MINUTE);
    a_week_reads_its_ended_days_from_their_day_files:
        7 * DAY, OVERVIEW_PIXELS => Level::TenMinutes,
        sources(TODAY - 7..TODAY, TODAY_HOUR..TODAY_HOUR + 10, CURRENT_HOUR_MINUTE..NOW_MINUTE);
    thirty_days_read_their_ended_days_from_their_day_files:
        30 * DAY, OVERVIEW_PIXELS => Level::Hour,
        sources(TODAY - 30..TODAY, TODAY_HOUR..TODAY_HOUR + 10, CURRENT_HOUR_MINUTE..NOW_MINUTE);
}

macro_rules! columns_cases {
    ($($name:ident: $range:expr, $pixels:expr, $file:expr => $level:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a read at a level of summaries takes from each file the columns of the
                // coarsest spans the file keeps that are no coarser than the chart's level
                // (docs/recording-format.md, Which level a chart reads; doc-154 acceptance 3).
                // Method: plan the newest range over a plot's width, and ask for the level of a
                // file the plan takes.
                let file: FileName = $file;
                let level = level_for($range, $pixels);
                let plan = Plan::new(&(NOW + 1 - $range..NOW + 1), level, EVERY_STAMP);
                assert!(planned($range, $pixels).1.contains(&file));

                let spans_level = plan.spans_level(&file);

                assert_eq!(spans_level, $level);
            }
        )*
    };
}

columns_cases! {
    six_hours_read_ten_second_spans_of_an_hour_file:
        6 * HOUR, OVERVIEW_PIXELS, hour_file(TODAY_HOUR + 9) => Level::TenSeconds;
    six_hours_read_ten_second_spans_of_a_minute_file:
        6 * HOUR, OVERVIEW_PIXELS, minute_file(NOW_MINUTE - 1) => Level::TenSeconds;
    a_day_reads_minute_spans_of_an_hour_file:
        DAY, OVERVIEW_PIXELS, hour_file(TODAY_HOUR + 9) => Level::Minute;
    a_day_reads_ten_second_spans_of_a_minute_file:
        DAY, OVERVIEW_PIXELS, minute_file(NOW_MINUTE - 1) => Level::TenSeconds;
    a_week_reads_ten_minute_spans_of_a_day_file:
        7 * DAY, OVERVIEW_PIXELS, day_file(TODAY - 1) => Level::TenMinutes;
    a_week_reads_minute_spans_of_an_hour_file:
        7 * DAY, OVERVIEW_PIXELS, hour_file(TODAY_HOUR + 9) => Level::Minute;
    a_week_reads_ten_second_spans_of_a_minute_file:
        7 * DAY, OVERVIEW_PIXELS, minute_file(NOW_MINUTE - 1) => Level::TenSeconds;
    thirty_days_read_hour_spans_of_a_day_file:
        30 * DAY, OVERVIEW_PIXELS, day_file(TODAY - 1) => Level::Hour;
    thirty_days_read_minute_spans_of_an_hour_file:
        30 * DAY, OVERVIEW_PIXELS, hour_file(TODAY_HOUR + 9) => Level::Minute;
}

#[test]
fn a_minute_file_whose_stamp_the_retention_period_no_longer_keeps_is_not_read() {
    // Goal: a reader stops reading a file once the retention period no longer keeps its stamp,
    // though retention has not deleted it yet, so a shorter period shows at once (docs/
    // recording-format.md, Retention). Method: plan sixteen minutes at the second level
    // keeping the stamps from the end of the minute ten minutes before the newest.
    let plan = Plan::new(
        &(NOW + 1 - 16 * MINUTE..NOW + 1),
        Level::Second,
        (NOW_MINUTE - 9) * MINUTE,
    );

    let files = plan.files(&listed(), &[]);

    assert_eq!(files, sources(0..0, 0..0, NOW_MINUTE - 10..NOW_MINUTE));
}

#[test]
fn a_day_file_and_hour_files_whose_stamps_the_retention_period_no_longer_keeps_are_not_read() {
    // Goal: as for a minute file, a day or hour file whose stamp the period no longer keeps is
    // not read, and no file of its hours stands in for it. Method: plan thirty days at the hour
    // level keeping the stamps from the end of the day ten days before today.
    let plan = Plan::new(
        &(NOW + 1 - 30 * DAY..NOW + 1),
        Level::Hour,
        (TODAY - 9) * DAY,
    );
    let listed = listed();
    let days: Vec<(FileName, u64)> = plan
        .day_files(&listed)
        .into_iter()
        .map(|day| (day, EVERY_HOUR))
        .collect();

    let files = plan.files(&listed, &days);

    assert_eq!(
        files,
        sources(
            TODAY - 10..TODAY,
            TODAY_HOUR..TODAY_HOUR + 10,
            CURRENT_HOUR_MINUTE..NOW_MINUTE
        )
    );
}

macro_rules! rebuilt_hour_cases {
    ($($name:ident: $rebuilt_first:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a rebuilt hour file replaces the one it was rebuilt from, in whichever
                // order a directory lists them (docs/recording-format.md, Which file a reader
                // takes). Method: list an older and a newer build of one hour in the order given.
                let wall_hour = NOW / HOUR - 1;
                let rebuilt = FileName::Hour {
                    wall_hour,
                    stamp: NOW,
                };
                let listed = listed_in_order(rebuilt, hour_file(wall_hour), $rebuilt_first);
                let plan = Plan::new(
                    &(NOW + 1 - 6 * HOUR..NOW + 1),
                    Level::TenSeconds,
                    EVERY_STAMP,
                );

                let files = plan.files(&listed, &[]);

                assert_eq!(files, vec![rebuilt]);
            }
        )*
    };
}

rebuilt_hour_cases! {
    of_two_hour_files_listed_newer_first_the_newer_is_read: true;
    of_two_hour_files_listed_newer_last_the_newer_is_read: false;
}

macro_rules! rebuilt_day_cases {
    ($($name:ident: $rebuilt_first:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a rebuilt day file replaces the one it was rebuilt from, in whichever
                // order a directory lists them. Method: list an older and a newer build of one day
                // in the order given.
                let wall_day = TODAY - 1;
                let rebuilt = FileName::Day {
                    wall_day,
                    stamp: NOW,
                };
                let listed = listed_in_order(rebuilt, day_file(wall_day), $rebuilt_first);
                let plan = Plan::new(
                    &(NOW + 1 - 7 * DAY..NOW + 1),
                    Level::TenMinutes,
                    EVERY_STAMP,
                );

                let days = plan.day_files(&listed);

                assert_eq!(days, vec![rebuilt]);
            }
        )*
    };
}

rebuilt_day_cases! {
    of_two_day_files_listed_newer_first_the_newer_is_read: true;
    of_two_day_files_listed_newer_last_the_newer_is_read: false;
}

/// `rebuilt` and `older`, `rebuilt` first where `rebuilt_first`.
fn listed_in_order(rebuilt: FileName, older: FileName, rebuilt_first: bool) -> [FileName; 2] {
    if rebuilt_first {
        [rebuilt, older]
    } else {
        [older, rebuilt]
    }
}

#[test]
fn an_hour_a_day_file_did_not_read_is_read_from_its_hour_file_or_its_minute_files() {
    // Goal: a day file replaces only the hours its build read, so an hour whose files came
    // after the build is still drawn. Method: a day file whose bits leave out hour 3, which has
    // an hour file, and hour 4, which has only minute files.
    let wall_day = TODAY - 1;
    let day = day_file(wall_day);
    let bits = EVERY_HOUR & !(1 << 3) & !(1 << 4);
    let first_hour = wall_day * 24;
    let mut listed = vec![day, hour_file(first_hour + 2), hour_file(first_hour + 3)];
    listed.extend(((first_hour + 4) * 60..(first_hour + 5) * 60).map(minute_file));
    let plan = Plan::new(
        &(NOW + 1 - 7 * DAY..NOW + 1),
        Level::TenMinutes,
        EVERY_STAMP,
    );

    let files = plan.files(&listed, &[(day, bits)]);

    let mut expected = vec![day, hour_file(first_hour + 3)];
    expected.extend(((first_hour + 4) * 60..(first_hour + 5) * 60).map(minute_file));
    assert_eq!(files, expected);
}

#[test]
fn a_day_file_none_of_whose_hours_the_range_reaches_is_not_read() {
    // Goal: a day file whose build read only hours before the range costs no read. Method: a
    // range of the day's last ten hours over a day file that read only its first hour.
    let wall_day = TODAY - 1;
    let day = day_file(wall_day);
    let range = (TODAY * DAY - 10 * HOUR)..TODAY * DAY;
    let plan = Plan::new(&range, Level::TenMinutes, EVERY_STAMP);

    let files = plan.files(&[day], &[(day, 1)]);

    assert_eq!(files, Vec::new());
}

#[test]
fn a_range_reads_the_spans_that_start_within_it_the_newest_whole() {
    // Goal: a chart's newest span is read though it has not ended, and a span the range's start
    // cuts is not read (TASK-224 AC #3). Method: plan ten-second spans of a range whose ends
    // fall inside spans, on minute files of each minute the spans could reach.
    let range = NOW - 2 * MINUTE + 3..NOW + 1;
    let listed: Vec<FileName> = (NOW_MINUTE - 3..=NOW_MINUTE).map(minute_file).collect();
    let plan = Plan::new(&range, Level::TenSeconds, EVERY_STAMP);

    let files = plan.files(&listed, &[]);

    assert_eq!(plan.seconds, NOW - 2 * MINUTE + 5..NOW + 5);
    assert_eq!(files, listed[1..].to_vec());
}
