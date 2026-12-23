use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use model::programs::Program;
use recording_files::facts::facts_decode;
use recording_files::level::Level;
use recording_files::lines::{Line, SecondReadings, line_each};
use recording_files::minute::{MinuteEncoder, MinuteFile};
use recording_files::names::WALL_DAY_END;
use recording_files::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use recording_files::read::{Points, Reader};
use recording_files::retention::RetentionPeriod;
use recording_files::second::{
    COALITION_CPU_NS, COALITION_READINGS, Second, SecondCoalition, Usage,
};

use super::{
    AGO_DAYS, ColdCopy, Flags, NEWEST_HOUR, NOW_MINUTE, OVERVIEW_LINES, OVERVIEW_PIXELS, Run, date,
    facts_m5_pro, generate, lines_read, lines_recording_copied, lines_shares, minute_bytes,
    minute_parts_write, read, second_fill, window_files_read,
};

#[test]
fn a_minute_of_more_rows_than_a_file_holds_seals_as_parts_holding_its_60_seconds() {
    // Goal: past the 131,072 process rows an open file holds, the bench's minute is the parts the
    // recording process seals, so no figure is of the seconds the first part held alone. Method: a
    // minute of 2,500 processes, 150,000 rows, sealed and then decoded part by part.
    let names: Vec<String> = (0..2_500)
        .map(|program| format!("generated-tool-{program}"))
        .collect();

    let parts = minute_bytes(NEWEST_HOUR * 60, 2_500, 25, &names).unwrap();

    let seconds: Vec<usize> = parts
        .iter()
        .map(|part| {
            let mut minute = MinuteFile::read(part.as_slice()).unwrap();
            let mut decoded = DecodedFile::new();
            minute.decode_whole(part.as_slice(), &mut decoded).unwrap();
            decoded.seconds.len()
        })
        .collect();
    assert_eq!(seconds, vec![52, 8]);
}

#[test]
fn a_generated_minute_draws_each_line_every_second() {
    // Goal: the bench times the reads of what a real recording draws. A real minute gives each
    // line a value every second, the battery's too, since each tick holds the battery's reading
    // while it is fresh, so a line a generated minute draws less often would be timed reading
    // less than a real one.
    // Method: seal a generated minute into a recording, read it through the crate's reader at the
    // second level, and list each line a generated second draws with the count of the minute's
    // points it has a value at, where that is fewer than 60.
    let (recording, wall_minute) = generated_minute("recording_bench-generated-lines");
    let lines = generated_lines();
    let mut points = Points::new(&lines);

    Reader::new()
        .read(
            &recording,
            wall_minute * 60..(wall_minute + 1) * 60,
            OVERVIEW_PIXELS,
            &mut points,
        )
        .unwrap();

    let drawn_seconds = |line| {
        (0..points.count())
            .filter(|&index| points.value(index, line).is_some())
            .count()
    };
    let fewer: Vec<(Line, usize)> = lines
        .iter()
        .map(|&line| (line, drawn_seconds(line)))
        .filter(|&(_, seconds)| seconds < 60)
        .collect();
    assert_eq!(points.count(), 60);
    assert_eq!(fewer, []);
}

/// A recording of one generated minute of ten processes, under `name` in the test's scratch
/// directory, with its wall minute.
fn generated_minute(name: &str) -> (PathBuf, u64) {
    let recording = scratch::directory().join(name);
    fs::create_dir_all(recording.join("open")).unwrap();
    let names: Vec<String> = (0..10).map(|program| format!("tool-{program}")).collect();
    let wall_minute = NEWEST_HOUR * 60;
    minute_parts_write(
        &recording,
        wall_minute,
        &minute_bytes(wall_minute, 10, 25, &names).unwrap(),
    )
    .unwrap();
    (recording, wall_minute)
}

/// Each line a generated second draws.
fn generated_lines() -> Vec<Line> {
    let mut second = Second::new();
    second_fill(&mut second, 1, 10, 25);
    second.machine.sort_by_key(|value| value.series);
    second.labels.sort_by_key(|label| label.series);
    let facts = facts_m5_pro().unwrap();
    let levels = facts_decode(&facts)
        .unwrap()
        .levels
        .map(|levels| levels.map(|level| level.logical_cpus));
    let readings = SecondReadings::new(&second.tick, &second.machine, levels, &second.labels);
    let mut lines = Vec::new();
    line_each(&readings, |line| lines.push(line));
    lines
}

#[test]
fn a_lines_read_of_a_generated_minute_draws_each_overview_line_every_second() {
    // Goal: the bench times the crate's reader drawing the Overview's lines, so each line it names
    // must be one a generated minute draws, or the timing leaves that line's work out. Method:
    // read the Overview's lines of one generated minute and count the values drawn.
    let (recording, wall_minute) = generated_minute("recording_bench-lines-read");

    let read = lines_read(
        &recording,
        wall_minute * 60..(wall_minute + 1) * 60,
        OVERVIEW_PIXELS,
    )
    .unwrap();

    assert_eq!(read.files, 1);
    assert_eq!(read.values, 60 * OVERVIEW_LINES.len());
}

#[test]
fn a_lines_read_that_draws_a_gap_fails_the_run() {
    // Goal: a file the reader refuses draws as a gap, which reads less, so a run that drew one
    // must fail rather than report a faster time. Method: cut a generated minute file to half
    // its length, so its checks refuse the whole file, and read its lines. A damaged byte would
    // not do, since the reader reads only the columns of the lines asked.
    let (recording, wall_minute) = generated_minute("recording_bench-lines-gap");
    let minute = minute_file_path(&recording);
    let bytes = fs::read(&minute).unwrap();
    fs::write(&minute, &bytes[..bytes.len() / 2]).unwrap();

    let read = lines_read(
        &recording,
        wall_minute * 60..(wall_minute + 1) * 60,
        OVERVIEW_PIXELS,
    );

    assert!(read.is_err());
}

/// The one minute file of a recording `generated_minute` wrote.
fn minute_file_path(recording: &Path) -> PathBuf {
    let mut found = Vec::new();
    for day in fs::read_dir(recording).unwrap() {
        let day = day.unwrap().path();
        if day.file_name().is_some_and(|name| name == "open") {
            continue;
        }
        for file in fs::read_dir(day).unwrap() {
            found.push(file.unwrap().path());
        }
    }
    assert_eq!(found.len(), 1);
    found.remove(0)
}

#[test]
fn an_hour_read_each_second_shares_its_minutes_among_threads() {
    // Goal: threads that each read a share of a range read each file once, so the shares of a
    // read at the second level meet at whole minutes, the minute files' bounds. Method: split an
    // hour starting on an hour among 8 threads.
    let hour = NEWEST_HOUR * 3_600;

    let shares = lines_shares(&(hour..hour + 3_600), Level::Second, 8);

    let bounds: Vec<u64> = shares.iter().map(|share| share.start - hour).collect();
    assert_eq!(bounds, [0, 420, 900, 1_320, 1_800, 2_220, 2_700, 3_120]);
    assert_eq!(shares.last().map(|share| share.end), Some(hour + 3_600));
}

#[test]
fn a_day_read_each_minute_shares_its_hours_among_threads() {
    // Goal: a read at the minute level takes hour files, so its shares meet at whole hours.
    // Method: split a day not starting on an hour among 8 threads.
    let from = NEWEST_HOUR * 3_600 - 86_400 + 1_800;

    let shares = lines_shares(&(from..from + 86_400), Level::Minute, 8);

    let starts: Vec<u64> = shares.iter().map(|share| share.start - from).collect();
    assert_eq!(
        starts,
        [0, 9_000, 19_800, 30_600, 41_400, 52_200, 63_000, 73_800]
    );
}

#[test]
fn six_hours_read_each_ten_seconds_share_their_hours_among_threads() {
    // Goal: a read at the ten-second level takes its ended hours from hour files, so its shares
    // meet at whole hours and no two threads read one hour file. Method: split six hours not
    // starting on an hour among 8 threads.
    let from = NEWEST_HOUR * 3_600 - 6 * 3_600 + 1_800;

    let shares = lines_shares(&(from..from + 6 * 3_600), Level::TenSeconds, 8);

    let starts: Vec<u64> = shares.iter().map(|share| share.start - from).collect();
    assert_eq!(starts, [0, 1_800, 5_400, 9_000, 12_600, 16_200]);
}

macro_rules! short_share_cases {
    ($($name:ident: $seconds:expr, $level:expr => $shares:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a thread reads its share at the level of the whole range, which a share
                // shorter than one of that level's spans cannot be read at, so no cut leaves one.
                // Method: split a range among more threads than its files, with a bound of its
                // files less than a span from one of its ends.
                let shares = lines_shares(&$seconds, $level, 64);

                assert_eq!(
                    shares.iter().map(|share| (share.start, share.end)).collect::<Vec<_>>(),
                    $shares
                );
            }
        )*
    };
}

const HOUR_START: u64 = NEWEST_HOUR * 3_600;
const MIDNIGHT: u64 = NEWEST_HOUR / 24 * 86_400;

short_share_cases! {
    ten_minutes_five_seconds_before_an_hour_read_each_ten_seconds_take_one_share:
        HOUR_START - 5..HOUR_START + 595, Level::TenSeconds
            => [(HOUR_START - 5, HOUR_START + 595)];
    a_day_to_half_an_hour_past_midnight_read_each_hour_takes_one_share:
        MIDNIGHT - 86_400..MIDNIGHT + 1_800, Level::Hour => [(MIDNIGHT - 86_400, MIDNIGHT + 1_800)];
}

#[test]
fn a_range_shorter_than_its_threads_files_takes_one_share_a_file() {
    // Goal: no thread is handed an empty share. Method: split three minutes among 8 threads.
    let minute = NEWEST_HOUR * 3_600;

    let shares = lines_shares(&(minute..minute + 180), Level::Second, 8);

    assert_eq!(
        shares,
        [
            minute..minute + 60,
            minute + 60..minute + 120,
            minute + 120..minute + 180
        ]
    );
}

#[test]
fn a_read_of_a_window_days_back_draws_its_lines_without_a_gap() {
    // Goal: `read --ago-days` times the lines of an older day's window, as a chart of it draws
    // them, so they read from the files a real recording holds there and draw no gap, which
    // would fail the run. Method: generate a recording of `AGO_DAYS` ended days of ten
    // processes, and read the quarter hour ending `AGO_DAYS` days back at the second level and
    // the hour ending then at the ten-second level, which takes the hours' hour files.
    let directory = scratch::directory().join("recording_bench-ago");
    generate(&directory, 10, 25, AGO_DAYS).unwrap();
    let run = Run {
        runs: 1,
        cold: false,
        threads: 1,
        app_seconds: false,
    };

    let reads = [(900, OVERVIEW_PIXELS), (3_600, OVERVIEW_PIXELS / 2)].map(|(range, pixels)| {
        read(&directory, (range, AGO_DAYS, pixels), run).map_err(|error| error.to_string())
    });

    assert_eq!(reads, [Ok(()), Ok(())]);
}

#[test]
fn a_read_of_ended_hours_and_days_takes_their_hour_and_day_files() {
    // Goal: `read --range day` and `week` time the files a chart of a real recording reads, and a
    // reader takes an hour or day file only where it names the minute files beside it, so a
    // generated one that does not would be timed drawing gaps or reading every minute. Method:
    // generate eight ended days of ten processes and count the files the lines of a day and of a
    // week read. Both end now, so they read the current hour's 59 minute files and its open file.
    // The day takes the hour files of the 23 hours before that, and the week, which starts within
    // a day, the day files of six whole days and the one it cuts, and today's 13 hour files.
    let directory = scratch::directory().join("recording_bench-periods");
    generate(&directory, 10, 25, 8).unwrap();
    let to = (NOW_MINUTE + 1) * 60;

    let files = [86_400, 7 * 86_400].map(|seconds| {
        lines_read(
            &directory.join("recording"),
            to - seconds..to,
            OVERVIEW_PIXELS,
        )
        .map(|read| read.files)
        .map_err(|error| error.to_string())
    });

    assert_eq!(files, [Ok(60 + 23), Ok(60 + 7 + 13)]);
}

#[test]
fn both_reads_of_a_minute_s_seconds_count_a_coalition_named_for_an_app() {
    // Goal: a run of `--app-seconds yes` and one of `no` are compared by the App totals each
    // prints, so both must count a coalition whose totals count for an App. Method: seal a minute
    // of three processes and one coalition of a program no process runs, and sum the Apps of its
    // file both ways.
    let recording = scratch::directory().join("recording_bench-coalition");
    fs::create_dir_all(recording.join("open")).unwrap();
    let wall_minute = NEWEST_HOUR * 60;
    minute_parts_write(&recording, wall_minute, &[coalition_minute(wall_minute)]).unwrap();

    let [rows, group_seconds] = [false, true].map(|app_seconds| {
        let run = Run {
            runs: 1,
            cold: false,
            threads: 1,
            app_seconds,
        };
        let mut paths = [(minute_file_path(&recording), false)];
        window_files_read(&mut paths, Level::Second, run)
            .unwrap()
            .sums
    });

    let coalition_cpu_ns: Vec<i64> = rows
        .iter()
        .filter(|((_, key), _)| key == b"WindowServer")
        .map(|(_, sums)| sums[0])
        .collect();
    assert_eq!(coalition_cpu_ns, [7_000_000]);
    assert_eq!(group_seconds, rows);
}

/// A sealed minute of one second, of three processes and a coalition named for `WindowServer`,
/// which used 7 ms of CPU.
fn coalition_minute(wall_minute: u64) -> Vec<u8> {
    const COALITION_PROGRAM: u32 = 9;
    let mut second = Second::new();
    second_fill(&mut second, wall_minute * 60, 3, 100);
    let mut readings = [0; COALITION_READINGS];
    readings[COALITION_CPU_NS] = 7_000_000;
    second.coalitions.push(SecondCoalition {
        coalition: 1,
        program: COALITION_PROGRAM,
        usage: Usage::read(readings),
    });
    let programs = |entry: u32| Program {
        executable_name: match entry {
            COALITION_PROGRAM => b"WindowServer".as_slice(),
            _ => b"tool".as_slice(),
        },
        app_path: None,
    };
    let header = OpenHeader {
        run: [0xAB; 16],
        part: 0,
        wall_minute,
        boot: 1,
        retention_offset_ns: 0,
        facts: &facts_m5_pro().unwrap(),
    };
    let mut open = Vec::new();
    let mut writer = OpenFileWriter::new();
    writer.begin(&header, &mut open).unwrap();
    writer.append(&second, programs, &mut open).unwrap();
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open.as_slice(), &mut file);
    let mut sealed = Vec::new();
    MinuteEncoder::new()
        .encode(&file, wall_minute * 60, &mut sealed)
        .unwrap();
    sealed
}

#[test]
fn a_cold_copy_beside_the_recording_holds_its_files_of_the_range_s_days_private_to_the_user() {
    // Goal: each cold run writes its copy again, so it copies the files its read may take and no
    // more, beside the recording however its path is written, and keeps them private to the user
    // as the recording does (docs/recording-format.md, Layout). Method: a recording of three
    // days' minute files, each day with a stray file, with its open, clock, period and lock
    // files, copied through a path ending in a slash for a minute of the middle day.
    let parent = scratch::directory().join("recording_bench-cold");
    let recording = cold_recording(&parent);
    let middle = NEWEST_HOUR / 24 - 1;
    let minute = middle * 86_400 + 36_000;
    let written = format!("{}/", recording.display());

    let copy = lines_recording_copied(Path::new(&written), &(minute..minute + 60)).unwrap();

    let copied = tree(copy.path());
    let path = copy.path().to_path_buf();
    copy.removed().unwrap();
    let day = date(middle);
    let entries = [
        (day.clone(), 0o700, Vec::new()),
        (format!("{day}/{MINUTE_NAME}"), 0o600, b"minute".to_vec()),
        ("clock".to_owned(), 0o600, b"clock".to_vec()),
        ("open".to_owned(), 0o700, Vec::new()),
        (format!("open/{OPEN_NAME}"), 0o600, b"open".to_vec()),
        ("period".to_owned(), 0o600, b"period".to_vec()),
    ];
    assert_eq!(
        (path, copied),
        (parent.join("recording.cold"), entries.to_vec())
    );
}

#[test]
fn a_cold_copy_reads_the_hour_and_day_files_its_recording_does() {
    // Goal: a cold run times the files a chart reads. A copied minute file has an inode of its
    // own, and a reader takes an hour or day file only where it names the inodes beside it, so a
    // copy that kept the old ones would be timed reading every minute. Method: copy the last two
    // days of a generated recording, and compare the files a day at the minute level and two days
    // at the ten-minute level read of the recording with those they read of its copy.
    let recording = scratch::directory()
        .join("recording_bench-cold-periods")
        .join("recording");
    generate(recording.parent().unwrap(), 10, 25, 3).unwrap();
    let to = (NOW_MINUTE + 1) * 60;
    let files = |root: &Path| {
        [(86_400, OVERVIEW_PIXELS), (2 * 86_400, OVERVIEW_PIXELS / 2)].map(|(seconds, pixels)| {
            lines_read(root, to - seconds..to, pixels)
                .map(|read| read.files)
                .map_err(|error| error.to_string())
        })
    };

    let copy = lines_recording_copied(&recording, &(to - 2 * 86_400..to)).unwrap();

    assert_eq!(files(copy.path()), files(&recording));
    copy.removed().unwrap();
}

#[test]
fn a_cold_copy_that_fails_leaves_nothing_beside_the_recording() {
    // Goal: a copy that fails part way is removed, so it neither stays beside the user's
    // recording nor fails every later cold run. Method: a recording of three days whose middle
    // day's minute file its owner cannot read, copied for a minute of that day.
    let parent = scratch::directory().join("recording_bench-cold-failed");
    let recording = cold_recording(&parent);
    let middle = NEWEST_HOUR / 24 - 1;
    let file = recording.join(date(middle)).join(MINUTE_NAME);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    let minute = middle * 86_400 + 36_000;

    let copied =
        lines_recording_copied(&recording, &(minute..minute + 60)).and_then(ColdCopy::removed);

    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let left: Vec<_> = fs::read_dir(&parent)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(
        (copied.map_err(|error| error.kind()), left),
        (
            Err(std::io::ErrorKind::PermissionDenied),
            vec!["recording".into()]
        )
    );
}

/// The name of each day's minute file in a recording `cold_recording` writes, at 10:00.
const MINUTE_NAME: &str = "10-00Z-abababababababababababababababab-0-60.minute";
/// The name of the open file in a recording `cold_recording` writes.
const OPEN_NAME: &str = "10-00Z-abababababababababababababababab-0.open";

/// A recording in `parent` of the two days before the newest hour's and its day, each holding a
/// minute file and a stray file, with an open file, a clock, a period and a lock file.
fn cold_recording(parent: &Path) -> PathBuf {
    let recording = parent.join("recording");
    fs::create_dir_all(recording.join("open")).unwrap();
    for day in NEWEST_HOUR / 24 - 2..=NEWEST_HOUR / 24 {
        let directory = recording.join(date(day));
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join(MINUTE_NAME), b"minute").unwrap();
        fs::write(directory.join("notes.txt"), b"notes").unwrap();
    }
    fs::write(recording.join("open").join(OPEN_NAME), b"open").unwrap();
    for name in ["clock", "period"] {
        fs::write(recording.join(name), name).unwrap();
    }
    fs::write(recording.join("recording.lock"), b"").unwrap();
    recording
}

/// Each entry under `root`, by its path from `root`, with its permission bits and, for a file,
/// its bytes, sorted by path.
fn tree(root: &Path) -> Vec<(String, u32, Vec<u8>)> {
    let mut entries = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            let mode = metadata.permissions().mode() & 0o777;
            if metadata.is_dir() {
                pending.push(path);
                entries.push((relative, mode, Vec::new()));
            } else {
                entries.push((relative, mode, fs::read(&path).unwrap()));
            }
        }
    }
    entries.sort();
    entries
}

/// The end of the last wall second a day directory can be named for.
const NAMED_END: u64 = WALL_DAY_END * 86_400;

macro_rules! lines_seconds_cases {
    ($($name:ident: $flags:expr => $parsed:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: `lines` parses its range against what the crate's reader takes, so a range
                // it would refuse is a usage error rather than a panic. Method: the range of
                // `lines` flags.
                let flags = Flags(
                    $flags
                        .iter()
                        .map(|&(flag, value): &(&str, u64)| (flag.to_owned(), value.to_string()))
                        .collect(),
                );

                let parsed = flags.lines_seconds().map_err(|error| error.kind());

                assert_eq!(parsed, $parsed);
            }
        )*
    };
}

lines_seconds_cases! {
    a_lines_range_without_its_first_second_is_refused:
        [("--to", NAMED_END)] => Err(std::io::ErrorKind::Other);
    a_lines_range_that_ends_where_it_starts_is_refused:
        [("--from", NAMED_END), ("--to", NAMED_END)] => Err(std::io::ErrorKind::Other);
    a_lines_range_longer_than_the_longest_retention_period_is_refused:
        [("--from", NAMED_END - RetentionPeriod::SECONDS_MAX - 1), ("--to", NAMED_END)]
            => Err(std::io::ErrorKind::Other);
    a_lines_range_past_the_last_day_the_format_names_is_refused:
        [("--from", NAMED_END - 60), ("--to", NAMED_END + 1)] => Err(std::io::ErrorKind::Other);
    a_lines_range_of_the_longest_retention_period_to_the_last_named_day_is_read:
        [("--from", NAMED_END - RetentionPeriod::SECONDS_MAX), ("--to", NAMED_END)]
            => Ok(NAMED_END - RetentionPeriod::SECONDS_MAX..NAMED_END);
}

#[test]
fn a_plot_of_no_pixels_is_refused() {
    // Goal: the reader draws on a plot of at least one pixel, so the bench refuses a width of
    // none as a usage error rather than a panic. Method: the pixels of `--pixels 0`.
    let flags = Flags(vec![("--pixels".to_owned(), "0".to_owned())]);

    assert_eq!(
        flags.pixels().map_err(|error| error.kind()),
        Err(std::io::ErrorKind::Other)
    );
}

#[test]
fn a_read_days_back_before_the_first_wall_day_is_refused() {
    // Goal: `read --ago-days` takes a window the generated recording's clock can reach, so a
    // count of days back past the first wall day is a usage error rather than an overflow.
    // Method: read a quarter hour from more days back than the newest hour lies from the epoch,
    // of a recording that does not exist, which the read never reaches.
    let run = Run {
        runs: 1,
        cold: false,
        threads: 1,
        app_seconds: false,
    };

    let read = read(
        Path::new("/nonexistent"),
        (900, NEWEST_HOUR / 24 + 1, OVERVIEW_PIXELS),
        run,
    );

    assert_eq!(
        read.map_err(|error| error.to_string()),
        Err(super::usage().to_string())
    );
}
