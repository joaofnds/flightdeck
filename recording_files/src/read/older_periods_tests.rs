//! The hour and day files Flightdeck 0.8.33 and before built, which hold no line of what the
//! network moved both ways. `fixtures/period` holds one of each, built by 0.8.32 from the minute of
//! `fixtures/minute4`.
use std::fs::File;

use super::{Points, Reader};
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lines::Line;
use crate::minute::MinuteFile;
use crate::names::{FileName, date_name};
use crate::period::{DayBuilder, HourBuilder, PeriodName};
use crate::test_files::{EVERY_ITEM_DAY, EVERY_ITEM_HOUR, EVERY_ITEM_OLDER};

const LINES: [Line; 4] = [
    Line::CpuBusy,
    Line::NetworkReceived,
    Line::NetworkSent,
    Line::NetworkReceivedSent,
];

/// The wall minute of the older minute, and its stamp, which the hour and the day take.
fn minute_named() -> (u64, u64) {
    let minute = MinuteFile::read(EVERY_ITEM_OLDER).unwrap();
    (minute.header().wall_minute, minute.header().stamp)
}

/// The hour and the day file this version builds from the minute of the older ones, which has to be
/// a file, since an hour names the files it was made from.
fn built_now() -> [Vec<u8>; 2] {
    let scratch = Scratch::new("older-periods-built");
    let minute = scratch.0.join("minute");
    std::fs::write(&minute, EVERY_ITEM_OLDER).unwrap();
    let minute = File::open(&minute).unwrap();
    let (mut hour, mut day) = (Vec::new(), Vec::new());
    let (wall_minute, stamp) = minute_named();
    let start = wall_minute / 60;
    let name = PeriodName { start, stamp };
    HourBuilder::hour()
        .build(&[&minute], name, &mut hour)
        .unwrap();
    let name = PeriodName {
        start: start / 24,
        stamp,
    };
    DayBuilder::day()
        .build(&[hour.as_slice()], name, &mut day)
        .unwrap();
    [hour, day]
}

/// The mean of a line in a span, its highest reading and how many seconds read it.
type Spanned = (Option<f64>, Option<f64>, u64);

/// What each span of `level` says of each of `LINES`, over the minute the file holds, of a
/// recording that keeps `file` alone.
fn read(file: &[u8], name: &FileName, level: Level) -> Vec<[Spanned; 4]> {
    let scratch = Scratch::new("older-periods");
    let (wall_minute, _) = minute_named();
    let day = scratch.0.join(date_name(wall_minute / 60 / 24).as_str());
    std::fs::create_dir(&day).unwrap();
    std::fs::create_dir(scratch.0.join("open")).unwrap();
    std::fs::write(day.join(name.name().as_str()), file).unwrap();
    let start = wall_minute * 60 / level.span_seconds() * level.span_seconds(); // floors
    let seconds = start..start + level.span_seconds().max(60);
    let mut points = Points::new(&LINES);

    Reader::new()
        .read_at(&scratch.0, seconds, level, &mut points)
        .unwrap();

    (0..points.count())
        .map(|index| {
            LINES.map(|line| {
                let high = points.high(index, line).map(|high| high.value);
                (
                    points.value(index, line),
                    high,
                    points.seconds_read(index, line),
                )
            })
        })
        .collect()
}

#[test]
fn an_hour_and_a_day_of_an_older_version_tell_what_the_network_moved_both_ways() {
    // Goal: a graph over days goes on over the files an update finds, with every line they hold as
    // it was and the network both ways as the files built since tell it, but for its highest
    // second, which the older ones never say.
    // Method: read each level of an hour and a day 0.8.32 built beside the same built now.
    let (wall_minute, stamp) = minute_named();
    let wall_hour = wall_minute / 60;
    let wall_day = wall_hour / 24;
    let [hour, day] = built_now();
    let files = [
        (
            FileName::Hour { wall_hour, stamp },
            EVERY_ITEM_HOUR,
            hour,
            [Level::TenSeconds, Level::Minute],
        ),
        (
            FileName::Day { wall_day, stamp },
            EVERY_ITEM_DAY,
            day,
            [Level::TenMinutes, Level::Hour],
        ),
    ];
    for (name, older, now, levels) in files {
        for level in levels {
            let older = read(older, &name, level);
            let now = read(&now, &name, level);

            assert!(!now.is_empty());
            assert_eq!(older.len(), now.len());
            for (older, now) in older.iter().zip(&now) {
                assert_eq!(older[..3], now[..3]);
                let [(mean, high, seconds), (now_mean, now_high, now_seconds)] = [older[3], now[3]];
                assert_eq!((high, seconds), (None, now_seconds));
                assert!(now_high.is_some());
                let apart = mean.unwrap() - now_mean.unwrap();
                assert!(apart.abs() <= 1e-9 * now_mean.unwrap(), "{apart}");
            }
        }
    }
}
