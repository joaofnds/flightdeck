use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::pace::hand::Hand;
use super::{Pace, build_file};
use crate::period::{HourBuilder, Period, PeriodFile, PeriodName};
use crate::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, SecondProcess, USER_NS, Usage,
};
use crate::summary::MEASURES;
use crate::test_files::{MinuteSecond, minute_sealed};

/// Wall hour 483,000 and its stamp.
const HOUR: u64 = 483_000;
const STAMP: u64 = HOUR * 3_600;

/// A new directory of its own in the test process's directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = scratch::directory().join(format!(
            "recording-build-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

/// The minute file of minute `minute` of the hour, one process spending `cpu_ms` ms a second.
fn minute(minute: u64, cpu_ms: i64) -> Vec<u8> {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = cpu_ms * 1_000_000;
    let process = SecondProcess {
        identity: ProcessIdentity {
            pid: 10,
            unique_id: 1,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: 0,
        usage: Usage::read(values),
        attribution: Attribution::App,
    };
    let seconds: Vec<MinuteSecond> = (0..60)
        .map(|offset| MinuteSecond {
            offset,
            tick: offset,
            elapsed_ns: Some(1_000_000_000),
            processes: vec![process],
        })
        .collect();
    minute_sealed(([1; 16], 0, HOUR * 60 + minute), &seconds)
}

#[test]
fn builds_the_file_the_builder_builds_in_memory() {
    // Goal: the builder process writes, from its input files, the bytes the builder makes of
    // the same inputs, so moving a build out of the recording process changes no file.
    // Method: write two minute files, build the hour from their paths, and compare with a
    // build from the same open files, including their directory entry identities.
    let scratch = Scratch::new("same");
    let minutes = [minute(4, 3), minute(5, 7)];
    let inputs: Vec<PathBuf> = minutes
        .iter()
        .enumerate()
        .map(|(index, bytes)| {
            let path = scratch.0.join(format!("{index}.minute"));
            std::fs::write(&path, bytes).unwrap();
            path
        })
        .collect();
    let output = scratch.0.join("hour.tmp");
    let files: Vec<_> = inputs
        .iter()
        .map(|path| std::fs::File::open(path).unwrap())
        .collect();
    let sources: Vec<_> = files.iter().collect();
    let mut expected = Vec::new();
    HourBuilder::hour()
        .build(
            &sources,
            PeriodName {
                start: HOUR,
                stamp: STAMP,
            },
            &mut expected,
        )
        .unwrap();

    let left_out = build_file(
        Period::Hour,
        &inputs,
        PeriodName {
            start: HOUR,
            stamp: STAMP,
        },
        0,
        &output,
        None,
    )
    .unwrap();

    assert_eq!(left_out.inputs, 0);
    assert_eq!(std::fs::read(&output).unwrap(), expected);
}

#[test]
fn an_input_it_cannot_open_fails_the_build() {
    // Goal: an input the disk cannot give fails the build, which the seal tries again, rather
    // than leaving a minute out of the hour for good.
    // Method: build an hour from a path where no file is.
    let scratch = Scratch::new("missing");
    let output = scratch.0.join("hour.tmp");

    let built = build_file(
        Period::Hour,
        &[scratch.0.join("gone.minute")],
        PeriodName {
            start: HOUR,
            stamp: STAMP,
        },
        0,
        &output,
        None,
    );

    assert_eq!(built.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert!(!output.exists());
}

#[test]
fn never_writes_over_a_file_already_there() {
    // Goal: a build never truncates a file it did not make, such as another build's output.
    // Method: build an hour to a path that holds a file.
    let scratch = Scratch::new("exists");
    let input = scratch.0.join("0.minute");
    std::fs::write(&input, minute(4, 3)).unwrap();
    let output = scratch.0.join("hour.tmp");
    std::fs::write(&output, b"another build's").unwrap();

    let built = build_file(
        Period::Hour,
        &[input],
        PeriodName {
            start: HOUR,
            stamp: STAMP,
        },
        0,
        &output,
        None,
    );

    assert_eq!(built.unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&output).unwrap(), b"another build's");
}

/// The hour's file at `output`, built from minutes 4 and 5 in `directory` at `pace`.
fn hour_built(directory: &Path, output: &Path, pace: Option<&Rc<Pace>>) -> std::io::Result<()> {
    let inputs = [(4, 3), (5, 7)].map(|(at, cpu_ms)| {
        let path = directory.join(format!("{at}.minute"));
        std::fs::write(&path, minute(at, cpu_ms)).unwrap();
        path
    });
    let name = PeriodName {
        start: HOUR,
        stamp: STAMP,
    };
    build_file(Period::Hour, &inputs, name, 0, output, pace).map(|left_out| {
        assert_eq!(left_out.inputs, 0);
    })
}

/// A clock on which a build uses 2 ms of CPU, a step, between two looks.
fn hand_busy() -> Rc<Hand> {
    let hand = Hand::at(0, 0);
    hand.cpu_per_look_ns.set(2_000_000);
    hand
}

/// Reads the hour file at `output` back at the pace of `hand`.
fn read_back(output: &Path, hand: &Rc<Hand>) {
    let file = std::fs::File::open(output).unwrap();
    let mut hour = PeriodFile::read(&file, Period::Hour).unwrap();
    hour.read_back(&file, Some(&pace_of(hand))).unwrap();
}

fn pace_of(hand: &Rc<Hand>) -> Rc<Pace> {
    Rc::new(Pace::new(Box::new(Rc::clone(hand)), 2_000))
}

#[test]
fn a_build_that_rests_writes_the_bytes_of_one_that_does_not() {
    // Goal: the pace changes when a file is written and nothing of what it holds.
    // Method: build an hour with no pace and one at a pace that rests at each look, and compare.
    let scratch = Scratch::new("paced");
    let hand = hand_busy();
    let (at_once, paced) = (scratch.0.join("once.tmp"), scratch.0.join("paced.tmp"));

    hour_built(&scratch.0, &at_once, None).unwrap();
    hour_built(&scratch.0, &paced, Some(&pace_of(&hand))).unwrap();

    assert!(!hand.rests.borrow().is_empty());
    assert_eq!(
        std::fs::read(paced).unwrap(),
        std::fs::read(at_once).unwrap()
    );
}

#[test]
fn a_build_rests_as_it_reads_its_inputs() {
    // Goal: the work of a build grows with its inputs, so it rests between its reads of them and
    // not only as it reads its file back.
    // Method: build an hour at a pace that rests at each look, read its file back at one too, and
    // compare how often each rested. Each of its two inputs has a column for each measure.
    let scratch = Scratch::new("paced-inputs");
    let (whole, back) = (hand_busy(), hand_busy());
    let output = scratch.0.join("hour.tmp");

    hour_built(&scratch.0, &output, Some(&pace_of(&whole))).unwrap();
    read_back(&output, &back);

    let (whole, back) = (whole.rests.borrow().len(), back.rests.borrow().len());
    assert!(whole >= back + 2 * MEASURES.len(), "{whole} and {back}");
}

#[test]
fn a_build_whose_rest_fails_fails() {
    // Goal: a build with nobody left to build for ends where it is.
    // Method: build an hour with a clock whose first rest finds nobody waiting.
    let scratch = Scratch::new("alone");
    let hand = hand_busy();
    hand.alone.set(true);
    let output = scratch.0.join("hour.tmp");

    let built = hour_built(&scratch.0, &output, Some(&pace_of(&hand)));

    assert_eq!(built.unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
}
