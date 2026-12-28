//! The points of a chart by owner over seconds in which owners ran and none of them could be read,
//! as in the seconds an earlier Flightdeck recorded, under a reading it did not take.
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::apps_tests::{CPU, HOUR, MINUTE, MORNING, Ran, STEADY, holds, record_apps};
use super::{OwnerLine, Points, Reader};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, recording_path};
use crate::lifecycle::no_steps;
use crate::names::FileName;
use crate::second::USER_NS;

/// The first second of `recorded`, a minute after its Mac booted.
const FIRST: u64 = MORNING + MINUTE;
/// The seconds of the first run of `recorded`, which reads nobody.
const UNREAD_SECONDS: u64 = 35;

/// What a point gives: whether anybody could be read, and what Steady, the others and everyone did.
type Drawn = (bool, [Option<f64>; 3]);

const UNREAD: Drawn = (false, [None; 3]);
const READ: Drawn = (true, [Some(3e8), Some(1e8), Some(4e8)]);

/// A minute and a half in which Steady used 0.3 s of CPU each second and Surge 0.1 s. One run read
/// neither, and the next began right after it, as an updated Flightdeck does. The files are those
/// of `later` seconds after them.
fn recorded(scratch: &Scratch, later: u64) -> PathBuf {
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut before = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    record_apps(&mut before, &mut mac, (USER_NS, 0..UNREAD_SECONDS), |_| {
        [Ran::Withheld, Ran::Withheld]
    });
    before.appender.close();
    drop(before);
    let mut after = Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap();
    record_apps(&mut after, &mut mac, (USER_NS, 0..MINUTE), |_| {
        [Ran::Using(300_000_000), Ran::Using(100_000_000)]
    });
    after.appender.close();
    mac.wait(later);
    for _ in 0..3 {
        after.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    }
    path
}

/// The points of seconds `seconds` after `FIRST`, read at `level`, of a chart that draws Steady.
fn drawn(path: &Path, seconds: Range<u64>, level: Level) -> Vec<Drawn> {
    let mut points = Points::with_apps(&[], &[CPU]);
    let seconds = FIRST + seconds.start..FIRST + seconds.end;
    Reader::new()
        .read_at(path, seconds, level, &mut points)
        .unwrap();
    let steady = [(KeyKind::Bundle, STEADY.as_bytes().to_vec())];
    let points = points.app_points(CPU, &steady).unwrap();
    let lines = [OwnerLine::Drawn(0), OwnerLine::Other, OwnerLine::Everyone];
    (0..points.count())
        .map(|index| {
            (
                points.reads(index),
                lines.map(|line| points.value(index, line)),
            )
        })
        .collect()
}

#[test]
fn a_second_in_which_nobody_could_be_read_reads_nothing() {
    // Goal: a chart breaks over a second whose owners all withheld their reading, rather than say
    // that they did nothing. Method: read the last two seconds of the run that read nobody, and
    // the first three of the next, whose first tick has none before it to tell a change from.
    let scratch = Scratch::new("unread-second");
    let path = recorded(&scratch, 0);

    let seconds = drawn(&path, UNREAD_SECONDS - 2..UNREAD_SECONDS + 3, Level::Second);

    assert_eq!(seconds, [UNREAD, UNREAD, UNREAD, READ, READ]);
}

#[test]
fn a_span_reads_what_was_done_in_the_seconds_somebody_was_read() {
    // Goal: the seconds nobody was read in lower no mean, of everyone together as of one owner.
    // Method: read the spans around the start of the second run, which is the middle of one.
    let scratch = Scratch::new("unread-span");
    let path = recorded(&scratch, 0);

    let spans = drawn(&path, 20..50, Level::TenSeconds);

    assert_eq!(spans, [UNREAD, READ, READ]);
}

#[test]
fn an_hour_file_tells_a_span_nobody_was_read_in_from_one_of_no_work() {
    // Goal: a day after an update, the time before it still draws as a gap. Method: read the spans
    // of the first run, and one of the second, from the file of an ended hour.
    let scratch = Scratch::new("unread-hour");
    let path = recorded(&scratch, HOUR);
    assert!(holds(&path, |name| matches!(name, FileName::Hour { .. })));

    let before = drawn(&path, 0..30, Level::TenSeconds);
    let after = drawn(&path, 40..50, Level::TenSeconds);

    assert_eq!((before, after), (vec![UNREAD; 3], vec![READ]));
}
