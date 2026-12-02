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

/// A new directory of its own under the temporary directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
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
    // build of their bytes.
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
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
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

/// Run 3's part 0 of wall minute 29,000,000.
const OPEN_MINUTE: u64 = 29_000_000;
const OPEN_RUN: [u8; 16] = [3; 16];
/// The boot the open files are read in, and the retention offset of their run.
const OPEN_BOOT: u128 = 5;
const OPEN_OFFSET_NS: i64 = 1_700_000_000_000_000_000;

/// The bytes of an open file of `seconds` seconds, one process each, written as the appender
/// writes them in boot `OPEN_BOOT`.
fn open_file(seconds: u64) -> Vec<u8> {
    open_file_at(seconds, OPEN_OFFSET_NS)
}

/// The open file of `seconds` seconds of a run whose retention offset is `offset_ns`.
fn open_file_at(seconds: u64, offset_ns: i64) -> Vec<u8> {
    use model::programs::Program;

    use crate::open_file::{OpenFileWriter, OpenHeader};
    use crate::second::{MachineValue, Second, Series, Tick};

    let header = OpenHeader {
        run: OPEN_RUN,
        part: 0,
        wall_minute: OPEN_MINUTE,
        boot: OPEN_BOOT,
        retention_offset_ns: offset_ns,
        facts: b"Mac17,8",
    };
    let mut writer = OpenFileWriter::new();
    let mut open = Vec::new();
    writer.begin(&header, &mut open).unwrap();
    let mut second = Second::new();
    for offset in 0..seconds {
        second.clear();
        second.tick = Tick {
            tick: offset + 1,
            wall_ns: (OPEN_MINUTE * 60 + offset) * 1_000_000_000,
            continuous_ns: (40 + offset) * 1_000_000_000,
            awake_ns: (40 + offset) * 1_000_000_000,
            elapsed_ns: Some(1_000_000_000),
            sources: 0,
        };
        second.machine.push(MachineValue {
            series: Series {
                reading: 30,
                instance: 0,
            },
            value: 10,
        });
        let mut values = [0; PROCESS_READINGS];
        values[USER_NS] = 3_000_000;
        second.processes.push(SecondProcess {
            identity: ProcessIdentity {
                pid: 10,
                unique_id: 1,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program: 0,
            usage: Usage::read(values),
            attribution: Attribution::App,
        });
        let programs = |_| Program {
            executable_name: b"tool",
            app_path: None,
        };
        writer.append(&second, programs, &mut open).unwrap();
    }
    open
}

/// The place on the retention clock of the newest of `seconds` seconds of `open_file`.
fn newest_place(seconds: u64) -> u64 {
    crate::retention::stamp_of(OPEN_OFFSET_NS, (40 + seconds - 1) * 1_000_000_000)
}

/// The open file's directory in `scratch`, with the open file of `bytes` in it, and its name.
fn open_directory(
    scratch: &Scratch,
    bytes: &[u8],
) -> (crate::directory::Directory, crate::names::Name) {
    let name = crate::names::open_name(OPEN_MINUTE, OPEN_RUN, 0);
    std::fs::write(scratch.0.join(name.as_str()), bytes).unwrap();
    let directory = crate::directory::Directory::open(&scratch.0).unwrap();
    (directory, name)
}

/// The minute file the recording process sealed in its own process before the seal moved to the
/// builder: the open file read whole and encoded with `stamp`.
fn sealed_in_process(open: &[u8], stamp: u64) -> Vec<u8> {
    let mut file = crate::open_file::DecodedFile::new();
    crate::open_file::OpenFileReader::new().read(open, &mut file);
    let mut sealed = Vec::new();
    crate::minute::MinuteEncoder::new()
        .encode(&file, stamp, &mut sealed)
        .unwrap();
    sealed
}

#[test]
fn a_seal_writes_beside_the_open_file_the_minute_the_recording_process_wrote() {
    // Goal: moving the seal into the builder changes no byte of a minute file.
    // Method: seal an open file of 20 seconds in its own boot, and compare the temporary file
    // beside it with the open file read and encoded in this process.
    let scratch = Scratch::new("seal-same");
    let open = open_file(20);
    let (directory, name) = open_directory(&scratch, &open);
    let stamp = newest_place(20);

    let sealed = super::MinuteSeal::new()
        .seal(
            &directory,
            &name,
            super::Stamping {
                boot: OPEN_BOOT,
                clock_stamp: stamp + 500,
            },
        )
        .unwrap();

    assert_eq!(
        sealed,
        super::Sealed::Written {
            stamp,
            place: stamp,
            synced: crate::directory::Synced::Full,
        }
    );
    let temporary = crate::names::minute_temp_name(OPEN_MINUTE, OPEN_RUN, 0, stamp);
    let written = std::fs::read(scratch.0.join(temporary.as_str())).unwrap();
    assert_eq!(written, sealed_in_process(&open, stamp));
}

#[test]
fn a_seal_of_another_boot_stamps_the_later_of_the_clock_and_its_place() {
    // Goal: a recovery in another boot can only count the newest second as taken now, so its
    // stamp is the clock's where the clock is past the second's place (docs/recording-format.md,
    // Retention).
    // Method: seal an open file of boot 5 for a recording process of boot 6, once with the clock
    // past the newest second's place and once behind it.
    let scratch = Scratch::new("seal-boot");
    let open = open_file(3);
    let (directory, name) = open_directory(&scratch, &open);
    let place = newest_place(3);
    let mut seal = super::MinuteSeal::new();
    let stamping = |clock_stamp| super::Stamping {
        boot: OPEN_BOOT + 1,
        clock_stamp,
    };

    let ahead = seal.seal(&directory, &name, stamping(place + 900)).unwrap();
    let behind = seal.seal(&directory, &name, stamping(place - 900)).unwrap();

    let stamp_and_place = |sealed| match sealed {
        super::Sealed::Written { stamp, place, .. } => Some((stamp, place)),
        super::Sealed::Empty | super::Sealed::PastRange => None,
    };
    assert_eq!(stamp_and_place(ahead), Some((place + 900, place)));
    assert_eq!(stamp_and_place(behind), Some((place, place)));
}

#[test]
fn a_seal_of_an_open_file_with_no_whole_second_writes_nothing() {
    // Goal: an empty minute is not saved, so a file holding only its header seals to nothing.
    // Method: seal an open file of a header alone, and list the directory.
    let scratch = Scratch::new("seal-empty");
    let (directory, name) = open_directory(&scratch, &open_file(0));

    let sealed = super::MinuteSeal::new()
        .seal(
            &directory,
            &name,
            super::Stamping {
                boot: OPEN_BOOT,
                clock_stamp: 0,
            },
        )
        .unwrap();

    assert!(matches!(sealed, super::Sealed::Empty));
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 1);
}

#[test]
fn a_seal_replaces_a_temporary_an_earlier_try_left() {
    // Goal: a try killed after it made its temporary file leaves no seal failing for good, since
    // the next try of the same minute and stamp makes the same name.
    // Method: put a file under the temporary name, then seal.
    let scratch = Scratch::new("seal-retry");
    let open = open_file(4);
    let (directory, name) = open_directory(&scratch, &open);
    let stamp = newest_place(4);
    let temporary = crate::names::minute_temp_name(OPEN_MINUTE, OPEN_RUN, 0, stamp);
    std::fs::write(scratch.0.join(temporary.as_str()), b"a killed try's").unwrap();

    super::MinuteSeal::new()
        .seal(
            &directory,
            &name,
            super::Stamping {
                boot: OPEN_BOOT,
                clock_stamp: 0,
            },
        )
        .unwrap();

    let written = std::fs::read(scratch.0.join(temporary.as_str())).unwrap();
    assert_eq!(written, sealed_in_process(&open, stamp));
}

#[test]
fn a_seal_whose_newest_second_passes_the_clock_s_range_writes_nothing() {
    // Goal: no run of the retention clock places a second past its range, so such a header is
    // not one the process wrote, and a stamp from it would name no file of the recording.
    // Method: seal an open file whose run's offset puts its seconds past the clock's range.
    let scratch = Scratch::new("seal-range");
    let (directory, name) = open_directory(&scratch, &open_file_at(2, i64::MAX));

    let sealed = super::MinuteSeal::new()
        .seal(
            &directory,
            &name,
            super::Stamping {
                boot: OPEN_BOOT,
                clock_stamp: 0,
            },
        )
        .unwrap();

    assert!(matches!(sealed, super::Sealed::PastRange));
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 1);
}

#[test]
fn a_seal_of_a_header_the_builder_refuses_fails_and_keeps_the_open_file() {
    // Goal: a builder of another build, which cannot read the header the recording process
    // wrote, fails the seal rather than call the minute empty, so the sealer keeps every second.
    // Method: seal an open file of 3 seconds whose header's magic is not the builder's.
    let scratch = Scratch::new("seal-refused");
    let mut open = open_file(3);
    open[7] ^= 0xff;
    let (directory, name) = open_directory(&scratch, &open);

    let sealed = super::MinuteSeal::new().seal(
        &directory,
        &name,
        super::Stamping {
            boot: OPEN_BOOT,
            clock_stamp: 0,
        },
    );

    assert_eq!(sealed.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(std::fs::read(scratch.0.join(name.as_str())).unwrap(), open);
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 1);
}

#[test]
fn a_seal_of_a_header_naming_another_file_fails() {
    // Goal: the builder seals only the open file the sealer checked, so a header that names
    // another minute, run or part than the file's name fails the seal and writes nothing.
    // Method: put an open file of 3 seconds under the name of the next minute, and seal it.
    let scratch = Scratch::new("seal-misnamed");
    let open = open_file(3);
    let name = crate::names::open_name(OPEN_MINUTE + 1, OPEN_RUN, 0);
    std::fs::write(scratch.0.join(name.as_str()), &open).unwrap();
    let directory = crate::directory::Directory::open(&scratch.0).unwrap();

    let sealed = super::MinuteSeal::new().seal(
        &directory,
        &name,
        super::Stamping {
            boot: OPEN_BOOT,
            clock_stamp: 0,
        },
    );

    assert_eq!(sealed.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 1);
}
