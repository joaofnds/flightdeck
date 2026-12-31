//! Rests of a pass's seals (docs/recording-format.md, Which thread seals).
use std::cell::Cell;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::{
    MORNING, Mac, Process, files, no_steps, notices_of, open_part, recording_path, run, second_at,
};
use crate::build_process::Pace;
use crate::build_process::pace::hand::Hand;
use crate::column::WriteAt;
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::programs;
use crate::lifecycle::{Notice, Outcome, Step};
use crate::minute::MinuteEncoder;
use crate::open_file::{OpenFileReader, OpenTables};
use crate::read_at::ReadAt;
use crate::second::Second;

/// Half of one core, so that a read or write that used 2 ms owes a rest of 4 ms and a pass ends
/// long before its rests do.
const HALF_PPM: u32 = 500_000;
/// The recorder's share, at which 2 ms owe a rest of a second.
const RECORDER_PPM: u32 = 2_000;
const SECOND_NS: u64 = 1_000_000_000;

/// A recording process on `mac` with one closed part of three seconds, whose sealer rests by
/// `hand`.
fn resting(path: &Path, mac: &mut Mac, hand: &Arc<Hand>, cpu_ppm: u32) -> Process {
    let mut process = recorded(path, mac);
    let pace = Pace::new(Box::new(Arc::clone(hand)), cpu_ppm);
    process.sealer = process.sealer.paced(pace);
    process
}

fn recorded(path: &Path, mac: &mut Mac) -> Process {
    let mut process = Process::start(path, mac, run(1), &mut no_steps).unwrap();
    super::seconds(&mut process, mac, 0, 4, 20);
    process
}

/// The bytes of each file the recording at `path` keeps in a day's directory.
fn sealed(path: &Path) -> Vec<Vec<u8>> {
    files(path)
        .iter()
        .map(|(date, name)| std::fs::read(path.join(date).join(name)).unwrap())
        .collect()
}

#[test]
fn a_seal_that_rests_writes_the_bytes_of_one_that_does_not() {
    // Goal: the rests change when a minute is written and nothing of what it holds.
    // Method: seal the same minute in two recordings, one of them resting, and compare the files.
    let (at_once, rested) = (Scratch::new("at-once"), Scratch::new("rested"));
    let (path, path_rested) = (recording_path(&at_once.0), recording_path(&rested.0));
    let (mut mac, mut mac_rested) = (Mac::booted_at(MORNING), Mac::booted_at(MORNING));
    let hand = Hand::busy();
    let mut process = recorded(&path, &mut mac);
    let mut process_rested = resting(&path_rested, &mut mac_rested, &hand, HALF_PPM);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    process_rested
        .sealer
        .pass(&mac_rested.reading(), &mut no_steps)
        .unwrap();

    assert!(!hand.rests().is_empty());
    assert_eq!(sealed(&path).len(), 1);
    assert_eq!(sealed(&path_rested), sealed(&path));
}

/// Counts the reads and writes made of what it holds.
struct Counted<'calls, Inner>(Inner, &'calls Cell<usize>);

impl<Inner> Counted<'_, Inner> {
    fn count(&self) {
        self.1.set(self.1.get() + 1);
    }
}

impl ReadAt for Counted<'_, &File> {
    fn inode(&self) -> io::Result<Option<u64>> {
        self.0.inode()
    }

    fn length(&self) -> io::Result<u64> {
        self.0.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        self.count();
        self.0.read_at(buffer, offset)
    }
}

impl WriteAt for Counted<'_, Vec<u8>> {
    fn write_all_at(&mut self, bytes: &[u8], offset: u64) -> io::Result<()> {
        self.count();
        self.0.write_all_at(bytes, offset)
    }
}

/// The reads and writes it takes to write the minute of the open file at `path`.
fn reads_and_writes(path: &Path) -> usize {
    let file = File::open(path).unwrap();
    let calls = Cell::new(0);
    let mut reader = OpenFileReader::new();
    let mut tables = OpenTables::for_sealing().unwrap();

    reader.read_tables(&Counted(&file, &calls), &mut tables);
    MinuteEncoder::for_sealing()
        .unwrap()
        .encode_open(
            &tables,
            &mut reader,
            &Counted(&file, &calls),
            0,
            &mut Counted(Vec::new(), &calls),
        )
        .unwrap();

    calls.get()
}

#[test]
fn a_seal_rests_before_each_read_and_write_of_its_minute() {
    // Goal: no stretch of a seal that grows with its minute goes without a rest. Method: count the
    // rests at each step of a pass whose every read and write after the first owes one, and compare
    // those up to the written file with the reads and writes the same minute takes outside a pass.
    let scratch = Scratch::new("rests-steps");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let hand = Hand::busy();
    let mut process = resting(&path, &mut mac, &hand, HALF_PPM);
    let expected = reads_and_writes(&open_part(&path, 0)) - 1;
    let mut rests_at = Vec::new();

    process
        .sealer
        .pass(&mac.reading(), &mut |step| {
            rests_at.push((step, hand.rests().len()));
            Ok(())
        })
        .unwrap();

    let [written, renamed, synced, ..] = rests_at[..] else {
        panic!("a seal has more steps than {rests_at:?}");
    };
    assert_eq!(written, (Step::MinuteWritten, expected));
    assert_eq!(renamed, (Step::MinuteRenamed, expected));
    assert_eq!(synced.0, Step::MinuteDirectorySynced);
    assert!(synced.1 > expected);
}

#[test]
fn a_pass_stops_resting_before_the_next_is_due() {
    // Goal: a pass whose minutes hold much still ends before the next one is due.
    // Method: rest a second at each read and write of a pass that has more than 45.
    let scratch = Scratch::new("rests-end");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let hand = Hand::busy();
    let mut process = resting(&path, &mut mac, &hand, RECORDER_PPM);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(hand.rests(), [SECOND_NS; 45]);
    assert_eq!(sealed(&path).len(), 1);
}

#[test]
fn the_next_pass_rests_again() {
    // Goal: each minute's seal is spread, not only the first of a run.
    // Method: spend the rests of one pass, record another minute and pass again.
    let scratch = Scratch::new("rests-again");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let hand = Hand::busy();
    let mut process = resting(&path, &mut mac, &hand, RECORDER_PPM);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    super::seconds(&mut process, &mut mac, 4, 3, 20);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(hand.rests().len(), 90);
    assert_eq!(sealed(&path).len(), 2);
}

#[test]
fn a_large_minute_rests_no_longer_than_a_small_one() {
    // Goal: a pass whose reads each use much CPU ends before the next one is due too.
    // Method: use 100 ms at each read and write, each of which owes 50 s.
    let scratch = Scratch::new("rests-large");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let hand = Hand::busy();
    let mut process = resting(&path, &mut mac, &hand, RECORDER_PPM);
    hand.use_per_look(SECOND_NS / 10);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(hand.rests(), [45 * SECOND_NS]);
    assert_eq!(sealed(&path).len(), 1);
}

#[test]
fn a_pass_owes_no_rest_for_what_came_before_it() {
    // Goal: the CPU a large minute used past its rests holds up no later pass.
    // Method: use a second of CPU between two passes, each of whose reads and writes uses a step.
    let scratch = Scratch::new("rests-before");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let hand = Hand::busy();
    let mut process = resting(&path, &mut mac, &hand, RECORDER_PPM);
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    super::seconds(&mut process, &mut mac, 4, 3, 20);
    let rested = hand.rests().len();
    hand.use_more(SECOND_NS);

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert_eq!(hand.rests()[rested..], [SECOND_NS; 45]);
}

#[test]
fn a_part_closed_while_a_pass_rests_is_no_backlog() {
    // Goal: a backlog names the parts a pass left behind, and not the minute that ended meanwhile.
    // Method: end a minute at the first step of a pass that seals the one before.
    let scratch = Scratch::new("rests-backlog");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = recorded(&path, &mut mac);
    let Process {
        appender, sealer, ..
    } = &mut process;
    let mut second = Second::new();
    let now = mac.reading();

    sealer
        .pass(&now, &mut |step| {
            if step == Step::MinuteWritten {
                mac.wait(60);
                second_at(&mut second, &mac, 4, 3);
                assert_eq!(appender.append(&second, programs), Outcome::Written);
            }
            Ok(())
        })
        .unwrap();

    assert_eq!(sealer.backlog_age_seconds(), None);
    assert!(open_part(&path, 1).exists());
}

#[test]
fn a_minute_that_ends_in_every_pass_holds_back_no_day_file() {
    // Goal: a day gets its file also where each pass still seals as the wall minute ends, which
    // passes of one phase do for hours (docs/recording-format.md, Which days get a file).
    // Method: record a minute of one day, go on in another hour of the next, and end a minute in
    // each pass.
    let scratch = Scratch::new("rests-day");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let mut process = recorded(&path, &mut mac);
    super::period_set(&path, 7 * 86_400);
    mac.wait(25 * 3_600);
    super::seconds(&mut process, &mut mac, 4, 1, 60);
    let Process {
        appender, sealer, ..
    } = &mut process;
    let mut second = Second::new();
    let mut ticks = 5..;

    for _pass in 0..4 {
        let now = mac.reading();
        sealer
            .pass(&now, &mut |step| {
                if step == Step::MinuteWritten {
                    mac.wait(60);
                    second_at(&mut second, &mac, ticks.next().unwrap(), 3);
                    assert_eq!(appender.append(&second, programs), Outcome::Written);
                }
                Ok(())
            })
            .unwrap();
    }

    assert_eq!(super::day_places(&path), Some(1 << 10));
}

#[test]
fn a_rest_that_fails_leaves_the_minute_for_a_later_pass() {
    // Goal: a clock that does not read costs the seal and never the readings.
    // Method: fail the first rest of a pass, and look for its notice and its open file.
    let scratch = Scratch::new("rests-fail");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let hand = Hand::busy();
    let mut process = resting(&path, &mut mac, &hand, HALF_PPM);
    hand.leave_alone();

    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();

    assert!(notices_of(&mut process).contains(&Notice::SealFailed {
        part: 0,
        error: io::ErrorKind::BrokenPipe,
    }));
    assert!(open_part(&path, 0).exists());
    assert!(sealed(&path).is_empty());
}
