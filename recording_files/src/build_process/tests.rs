use std::path::PathBuf;

use super::build_file;
use crate::period::{HourBuilder, Period, PeriodName};
use crate::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, SecondProcess, USER_NS, Usage,
};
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
    );

    assert_eq!(built.unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&output).unwrap(), b"another build's");
}
