//! Generates a recording of the new format and times the reads an Overview needs from it, cold
//! and warm (docs/recording-research.md, The recording's files measured). A generated recording
//! holds one hour of distinct minute files, the hour file built from them, written under each
//! hour's own name, and the day file built from 24 of those, written under each day's own name,
//! so its sizes and read times are those of real files while its readings repeat. Each older day
//! directory also holds an empty file under each name a day of minute files takes, so listing it
//! costs what listing a real day does.
//!
//! `recording_bench generate --directory PATH [--processes N] [--changing PERCENT] [--days N]`
//! `recording_bench read --directory PATH --range quarter-hour|hour|day|week|month|year
//!     [--ago-days N] [--runs N] [--cold yes|no] [--pixels N] [--threads N] [--digest yes|no]`
//! `recording_bench digest --directory PATH`
//! `recording_bench seal --directory PATH [--processes N] [--changing PERCENT] [--minutes N]`
//!
//! `digest` writes beside each minute file a prototype of a per-second App summary, which a read
//! at the second level takes with `--digest yes` in place of decoding every process row.
//!
//! `seal` writes and seals minutes as the recording process does, through one writer, reader
//! and encoder made at its start, to files in `PATH` it removes after, so its peak footprint is
//! the recording process's share of the format without acquisition.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::ops::Range;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use model::programs::Program;
use recording_files::ReadAt;
use recording_files::apps::{AppGrouping, KeyKind, slice as apps_slice};
use recording_files::column::{ColumnFile, open_checked};
use recording_files::compression::{Compressor, Decompressor};
use recording_files::level::{Level, level_for};
use recording_files::minute::{MinuteEncoder, MinuteFile, ids as minute_ids, member_add};
use recording_files::names::{FileName, name_parse};
use recording_files::open_file::{
    DecodedFile, DecodedProcess, OpenFileReader, OpenFileWriter, OpenHeader, OpenTables, Recovered,
};
use recording_files::period::{
    DayBuilder, HourBuilder, Part, Period, PeriodFile, PeriodName, Rank, ids,
};
use recording_files::second::{
    Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, MachineValue, PROCESS_READINGS,
    ProcessIdentity, RESIDENT_BYTES, SYSTEM_NS, Second, SecondProcess, Series, THREADS, Tick,
    USER_NS, Usage,
};
use recording_files::summary::{AppSecond, MEASURES};
use recording_files::varint::{Cursor, Writer};

/// `F_NOCACHE` of macOS's `sys/fcntl.h`: the descriptor's reads and writes bypass the unified
/// buffer cache, so a read of a file written this way comes from the disk.
const F_NOCACHE: i32 = 48;

unsafe extern "C" {
    fn fcntl(descriptor: i32, command: i32, ...) -> i32;
}

/// The most threads a read takes its files with.
const THREADS_MAX: usize = 64;

/// The reads the bench's files took, and their bytes, since it started.
static READS: AtomicU64 = AtomicU64::new(0);
static READ_BYTES: AtomicU64 = AtomicU64::new(0);

/// A file a read run takes, which counts its reads and their bytes in `READS` and `READ_BYTES`,
/// so a run's report says what each phase read.
struct Counted(File);

impl ReadAt for Counted {
    fn length(&self) -> io::Result<u64> {
        self.0.length()
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
        let count = ReadAt::read_at(&self.0, buffer, offset)?;
        READS.fetch_add(1, Ordering::Relaxed);
        READ_BYTES.fetch_add(u64::try_from(count).unwrap_or(u64::MAX), Ordering::Relaxed);
        Ok(count)
    }
}

/// The reads and bytes counted so far.
fn reads_counted() -> [u64; 2] {
    [
        READS.load(Ordering::Relaxed),
        READ_BYTES.load(Ordering::Relaxed),
    ]
}

/// The whole-Mac readings the Overview draws: each CPU's ticks, power, GPU energy, memory in
/// use, each interface's bytes, each disk's bytes.
const OVERVIEW_READINGS: [u16; 14] = [30, 31, 32, 33, 2, 1, 12, 15, 16, 21, 40, 41, 80, 81];
/// The App measures the Overview draws: CPU, memory, disk and power.
const OVERVIEW_MEASURES: [usize; 4] = [0, 1, 2, 3];
/// The Apps each of the Overview's rankings draws (`RANKS_MAX` in the viewer).
const RANKS_DRAWN: usize = 10;
/// The Overview plot's width at the app's default window of 1320 by 900 points, 284 points, in
/// the device pixels of a Retina display.
const OVERVIEW_PIXELS: u32 = 568;
/// The wall hour the generated recording's newest hour is, 2026-12-01 13Z, which has 59 minute
/// files so far.
const NEWEST_HOUR: u64 = 498_925;
const NEWEST_MINUTES: u64 = 59;
/// The wall minute of the open file, which a window ending now reaches.
const NOW_MINUTE: u64 = NEWEST_HOUR * 60 + NEWEST_MINUTES;
/// How far back the older windows a generated recording can read end: the owner's "two weeks
/// ago", which a recording keeps at a retention period of 14 days or more.
const AGO_DAYS: u64 = 14;
/// The minute files a generated recording holds before each window's end, so an hour's window
/// reads every minute it covers.
const WINDOW_MINUTES: u64 = 120;

fn main() -> io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, flags)) = arguments.split_first() else {
        return Err(usage());
    };
    let flags = flags_parsed(flags, FLAGS)?;
    let flag = |name: &str| {
        flags
            .iter()
            .find(|(flag, _)| flag == name)
            .map(|(_, value)| value.clone())
    };
    let number = |name: &str, default: u64| -> io::Result<u64> {
        flag(name).map_or(Ok(default), |value| value.parse().map_err(io::Error::other))
    };
    let directory = PathBuf::from(flag("--directory").ok_or_else(usage)?);
    match command.as_str() {
        "generate" => generate(
            &directory,
            number("--processes", 1_000)?,
            number("--changing", 25)?,
            number("--days", 31)?,
        ),
        "read" => {
            let range_seconds = match flag("--range").as_deref() {
                Some("quarter-hour") => 900,
                Some("hour") => 3_600,
                Some("day") => 86_400,
                Some("week") => 7 * 86_400,
                Some("month") => 30 * 86_400,
                Some("year") => 365 * 86_400,
                _ => return Err(usage()),
            };
            let cold = match flag("--cold").as_deref() {
                None | Some("yes") => true,
                Some("no") => false,
                Some(_) => return Err(usage()),
            };
            let pixels = u32::try_from(number("--pixels", u64::from(OVERVIEW_PIXELS))?)
                .map_err(io::Error::other)?;
            let threads = usize::try_from(number("--threads", 1)?)
                .ok()
                .filter(|&threads| (1..=THREADS_MAX).contains(&threads))
                .ok_or_else(usage)?;
            let digest = match flag("--digest").as_deref() {
                None | Some("no") => false,
                Some("yes") => true,
                Some(_) => return Err(usage()),
            };
            read(
                &directory,
                (range_seconds, number("--ago-days", 0)?, pixels),
                Run {
                    runs: number("--runs", 20)?,
                    cold,
                    threads,
                    digest,
                },
            )
        }
        "digest" => digest(&directory),
        "seal" => seal(
            &directory,
            number("--processes", 1_000)?,
            number("--changing", 25)?,
            number("--minutes", 3)?,
        ),
        _ => Err(usage()),
    }
}

/// The flags the bench takes, each with a value.
const FLAGS: [&str; 12] = [
    "--minutes",
    "--directory",
    "--processes",
    "--changing",
    "--days",
    "--range",
    "--ago-days",
    "--runs",
    "--cold",
    "--pixels",
    "--threads",
    "--digest",
];

/// `flags` as pairs of a known flag and its value, refusing an unknown flag, a flag without its
/// value and a flag given twice.
fn flags_parsed(flags: &[String], known: [&str; 12]) -> io::Result<Vec<(String, String)>> {
    let (pairs, rest) = flags.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(usage());
    }
    let mut parsed: Vec<(String, String)> = Vec::new();
    for [flag, value] in pairs {
        let repeated = parsed.iter().any(|(seen, _)| seen == flag);
        if !known.contains(&flag.as_str()) || repeated {
            return Err(usage());
        }
        parsed.push((flag.clone(), value.clone()));
    }
    Ok(parsed)
}

fn usage() -> io::Error {
    io::Error::other(
        "usage: recording_bench generate --directory PATH [--processes N] [--changing PERCENT] \
         [--days N] | read --directory PATH --range quarter-hour|hour|day|week|month|year \
         [--ago-days N] [--runs N] [--cold yes|no] [--pixels N] [--threads N] [--digest yes|no] \
         | digest --directory PATH | seal --directory PATH [--processes N] \
         [--changing PERCENT] [--minutes N]",
    )
}

/// splitmix64, so a generated recording follows from its sizes alone.
fn mixed(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn signed(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn generate(directory: &Path, processes: u64, changing: u64, days: u64) -> io::Result<()> {
    let recording = directory.join("recording");
    fs::create_dir_all(&recording)?;
    let names: Vec<String> = (0..processes)
        .map(|program| format!("generated-tool-{program}"))
        .collect();
    let started = Instant::now();
    let minutes: Vec<Vec<u8>> = (0..60)
        .map(|minute| minute_bytes(NEWEST_HOUR * 60 + minute, processes, changing, &names))
        .collect::<io::Result<_>>()?;
    let stamp = NEWEST_HOUR * 3_600;
    minutes_write(&recording, &minutes)?;
    open_write(&recording, processes, changing, &names)?;
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut hour_template = Vec::new();
    let mut hour_builder = HourBuilder::hour();
    let hour_started = Instant::now();
    hour_builder.build(
        &sources,
        PeriodName {
            start: NEWEST_HOUR,
            stamp,
        },
        &mut hour_template,
    )?;
    let hour_ms = hour_started.elapsed().as_secs_f64() * 1_000.0;
    let today = NEWEST_HOUR / 24;
    let day_hours: Vec<Vec<u8>> = (0..24)
        .map(|hour| restarted(&hour_template, Period::Hour, (today - 1) * 24 + hour))
        .collect::<io::Result<_>>()?;
    let day_sources: Vec<&[u8]> = day_hours.iter().map(Vec::as_slice).collect();
    let mut day_template = Vec::new();
    let day_started = Instant::now();
    DayBuilder::day().build(
        &day_sources,
        PeriodName {
            start: today - 1,
            stamp: (today - 1) * 86_400,
        },
        &mut day_template,
    )?;
    let day_ms = day_started.elapsed().as_secs_f64() * 1_000.0;
    for hour in (today - 1) * 24..NEWEST_HOUR {
        let bytes = restarted(&hour_template, Period::Hour, hour)?;
        let name = format!("{:02}Z-{}.hour", hour % 24, hour * 3_600);
        uncached_write(&day_directory(&recording, hour / 24)?.join(name), &bytes)?;
    }
    let windows = window_minutes(days);
    for day in today - days..today {
        let bytes = restarted(&day_template, Period::Day, day)?;
        let directory = day_directory(&recording, day)?;
        uncached_write(&directory.join(format!("day-{}.day", day * 86_400)), &bytes)?;
        names_fill(&directory, (day, day + 1 < today), &windows)?;
    }
    windows_write(&recording, &windows, (processes, changing, &names))?;
    let minute_bytes_mean = minutes.iter().map(Vec::len).sum::<usize>() / minutes.len();
    let day_bytes = minute_bytes_mean * 1_440 + hour_template.len() * 24 + day_template.len();
    writeln!(
        io::stdout(),
        "processes {processes} changing {changing}% minute file {minute_bytes_mean} B, \
         hour file {} B built in {hour_ms:.0} ms, day file {} B built in {day_ms:.0} ms, \
         a day {day_bytes} B ({:.2} GB), generated in {:.1} s",
        hour_template.len(),
        day_template.len(),
        f64::from(u32::try_from(day_bytes / 1_000_000).unwrap_or(u32::MAX)) / 1_000.0,
        started.elapsed().as_secs_f64()
    )
}

/// Writes the current hour's minute files so far.
fn minutes_write(recording: &Path, minutes: &[Vec<u8>]) -> io::Result<()> {
    for (wall_minute, bytes) in (NEWEST_HOUR * 60..NOW_MINUTE).zip(minutes) {
        minute_write(recording, wall_minute, bytes)?;
    }
    Ok(())
}

/// Writes the minute file of wall minute `wall_minute`, named by the stamp its seal gave it.
fn minute_write(recording: &Path, wall_minute: u64, bytes: &[u8]) -> io::Result<()> {
    let name = format!(
        "{:02}-{:02}Z-{}-0-{}.minute",
        wall_minute / 60 % 24,
        wall_minute % 60,
        "ab".repeat(16),
        wall_minute * 60
    );
    uncached_write(
        &day_directory(recording, wall_minute / 1_440)?.join(name),
        bytes,
    )
}

/// The wall minutes whose minute files a generated recording of `days` ended days holds besides
/// the current hour's: the `WINDOW_MINUTES` before the current hour, and the `WINDOW_MINUTES`
/// before the window ending `AGO_DAYS` days back where the recording reaches that far.
fn window_minutes(days: u64) -> Vec<Range<u64>> {
    let ago_end = NOW_MINUTE - AGO_DAYS * 1_440;
    let oldest_day = NEWEST_HOUR / 24 - days;
    let ago = ((ago_end - WINDOW_MINUTES) / 1_440 >= oldest_day)
        .then_some(ago_end - WINDOW_MINUTES..ago_end);
    std::iter::once(NOW_MINUTE - WINDOW_MINUTES..NEWEST_HOUR * 60)
        .chain(ago)
        .collect()
}

/// Writes the minute file of each minute of `windows`, of a Mac running `processes` processes of
/// which `changing` percent change each second.
fn windows_write(
    recording: &Path,
    windows: &[Range<u64>],
    (processes, changing, names): (u64, u64, &[String]),
) -> io::Result<()> {
    for window in windows {
        for wall_minute in window.clone() {
            let bytes = minute_bytes(wall_minute, processes, changing, names)?;
            minute_write(recording, wall_minute, &bytes)?;
        }
    }
    Ok(())
}

/// Fills day `day`'s directory with an empty file under each name its minute files take, but for
/// the minutes of `windows`, which hold real ones, and where `hours`, under its hour files' names,
/// as a real day's directory holds them, so listing it costs what listing a real day does.
/// Yesterday's directory holds its real hour files, so it takes the minute names alone.
fn names_fill(
    directory: &Path,
    (day, hours): (u64, bool),
    windows: &[Range<u64>],
) -> io::Result<()> {
    for hour in 0..24 {
        for minute in 0..60 {
            let wall_minute = day * 1_440 + hour * 60 + minute;
            if windows.iter().any(|window| window.contains(&wall_minute)) {
                continue;
            }
            let name = format!("{hour:02}-{minute:02}Z-{}-0-1.minute", "cd".repeat(16));
            File::create(directory.join(name))?;
        }
        if hours {
            File::create(directory.join(format!("{hour:02}Z-1.hour")))?;
        }
    }
    Ok(())
}

/// Writes the current minute's open file, its first 30 seconds, as the recording process leaves
/// it between seals, in `open/` under its name.
fn open_write(recording: &Path, processes: u64, changing: u64, names: &[String]) -> io::Result<()> {
    let wall_minute = NEWEST_HOUR * 60 + NEWEST_MINUTES;
    let programs = |entry: u32| Program {
        executable_name: names[usize::try_from(entry).unwrap_or(0)].as_bytes(),
        app_path: entry
            .is_multiple_of(3)
            .then_some(b"/Applications/Generated.app".as_slice()),
    };
    let header = OpenHeader {
        run: [0xAB; 16],
        part: 0,
        wall_minute,
        boot: 1,
        retention_offset_ns: 0,
        facts: b"Mac17,8 Apple M5 Pro",
    };
    let mut writer = OpenFileWriter::new();
    let mut open = Vec::new();
    writer.begin(&header, &mut open)?;
    let mut second = Second::new();
    for offset in 0..30 {
        second_fill(&mut second, wall_minute * 60 + offset, processes, changing);
        writer.append(&second, programs, &mut open)?;
    }
    let directory = recording.join("open");
    fs::create_dir_all(&directory)?;
    let name = format!(
        "{:02}-{:02}Z-{}-0.open",
        NEWEST_HOUR % 24,
        NEWEST_MINUTES,
        "ab".repeat(16)
    );
    uncached_write(&directory.join(name), &open)
}

/// The hour of the day an hour or minute file's name starts with.
fn hour_of_name(name: &str) -> io::Result<u64> {
    let digits = name
        .get(..2)
        .ok_or_else(|| io::Error::other(format!("{name}: no hour")))?;
    digits.parse().map_err(io::Error::other)
}

/// The UTC date of wall day `day`.
fn date(day: u64) -> String {
    let days = signed(day);
    // Howard Hinnant's civil_from_days, from the epoch of 0000-03-01.
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The directory of wall day `day`, made where it is new.
fn day_directory(recording: &Path, day: u64) -> io::Result<PathBuf> {
    let path = recording.join(date(day));
    fs::create_dir_all(&path)?;
    Ok(path)
}

/// Writes `bytes` to a new file through a descriptor that bypasses the buffer cache, so a later
/// read finds them on the disk rather than in memory.
fn uncached_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    uncached(&file)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn uncached(file: &File) -> io::Result<()> {
    // SAFETY: `fcntl` with `F_NOCACHE` takes an int and touches no memory of ours.
    if unsafe { fcntl(file.as_raw_fd(), F_NOCACHE, 1_i32) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The minute file of wall minute `wall_minute` of a Mac running `processes` processes, of
/// which `changing` percent change each second, sealed from its open file as the recording
/// process would.
fn minute_bytes(
    wall_minute: u64,
    processes: u64,
    changing: u64,
    names: &[String],
) -> io::Result<Vec<u8>> {
    let programs = |entry: u32| Program {
        executable_name: names[usize::try_from(entry).unwrap_or(0)].as_bytes(),
        app_path: entry
            .is_multiple_of(3)
            .then_some(b"/Applications/Generated.app".as_slice()),
    };
    let header = OpenHeader {
        run: [0xAB; 16],
        part: 0,
        wall_minute,
        boot: 1,
        retention_offset_ns: 0,
        facts: b"Mac17,8 Apple M5 Pro",
    };
    let mut writer = OpenFileWriter::new();
    let mut open = Vec::new();
    writer.begin(&header, &mut open)?;
    let mut second = Second::new();
    for offset in 0..60 {
        second_fill(&mut second, wall_minute * 60 + offset, processes, changing);
        writer.append(&second, programs, &mut open)?;
    }
    let mut file = DecodedFile::new();
    let recovered = OpenFileReader::new().read(open.as_slice(), &mut file);
    read_back_whole(recovered, file.seconds.len())?;
    let mut sealed = Vec::new();
    MinuteEncoder::new().encode(&file, wall_minute * 60, &mut sealed)?;
    Ok(sealed)
}

/// Refuses a read of an open file of the bench's minute that failed, stopped at a record, or
/// found other than the 60 seconds written, as `seconds` counts them, so no figure is of a
/// shorter minute.
fn read_back_whole(recovered: Recovered, seconds: usize) -> io::Result<()> {
    if let Some(kind) = recovered.unreadable {
        return Err(kind.into());
    }
    if recovered.stopped_early || seconds != 60 {
        return Err(io::Error::other(
            "the open file did not read back as the 60 seconds written",
        ));
    }
    Ok(())
}

/// Fills `second` with second `tick` of a Mac running `processes` processes, of which `changing`
/// percent change.
fn second_fill(second: &mut Second, tick: u64, processes: u64, changing: u64) {
    let programs_count = (processes / 3).max(1);
    second.clear();
    second.tick = Tick {
        tick,
        wall_ns: tick * 1_000_000_000,
        continuous_ns: tick * 1_000_000_000,
        awake_ns: tick * 1_000_000_000,
        elapsed_ns: Some(1_000_000_000),
        sources: 0b1_1111,
    };
    machine_fill(second, tick);
    for process in 0..processes {
        second
            .processes
            .push(process_at(process, tick, changing, programs_count));
    }
}

/// Writes and seals `minutes` minutes of a Mac running `processes` processes as the recording
/// process does, through one writer, reader and encoder, to files in `directory`, and prints
/// the time a seal took. The files are removed after.
fn seal(directory: &Path, processes: u64, changing: u64, minutes: u64) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let names: Vec<String> = (0..processes)
        .map(|program| format!("generated-tool-{program}"))
        .collect();
    let programs = |entry: u32| Program {
        executable_name: names[usize::try_from(entry).unwrap_or(0)].as_bytes(),
        app_path: entry
            .is_multiple_of(3)
            .then_some(b"/Applications/Generated.app".as_slice()),
    };
    let mut writer = OpenFileWriter::new();
    let mut reader = OpenFileReader::new();
    let mut tables = OpenTables::new();
    let mut encoder = MinuteEncoder::new();
    let mut second = Second::new();
    let open_path = directory.join("open");
    let sealed_path = directory.join("sealed.minute");
    let mut seal_ms = 0.0;
    for minute in 0..minutes {
        let wall_minute = NEWEST_HOUR * 60 + minute;
        let header = OpenHeader {
            run: [0xAB; 16],
            part: 0,
            wall_minute,
            boot: 1,
            retention_offset_ns: 0,
            facts: b"Mac17,8 Apple M5 Pro",
        };
        let mut open = io::BufWriter::new(File::create(&open_path)?);
        writer.begin(&header, &mut open)?;
        for offset in 0..60 {
            second_fill(&mut second, wall_minute * 60 + offset, processes, changing);
            writer.append(&second, programs, &mut open)?;
        }
        open.flush()?;
        drop(open);
        let started = Instant::now();
        let source = File::open(&open_path)?;
        let recovered = reader.read_tables(&source, &mut tables);
        read_back_whole(recovered, tables.ticks.len())?;
        let mut sealed = File::create(&sealed_path)?;
        encoder.encode_open(&tables, &mut reader, &source, wall_minute * 60, &mut sealed)?;
        seal_ms += started.elapsed().as_secs_f64() * 1_000.0;
        fs::remove_file(&open_path)?;
        fs::remove_file(&sealed_path)?;
    }
    let minutes_count = f64::from(u32::try_from(minutes).unwrap_or(u32::MAX));
    writeln!(
        io::stdout(),
        "processes {processes} changing {changing}%: {minutes} minutes, a seal {:.0} ms",
        seal_ms / minutes_count
    )
}

/// A process's readings in second `tick`: idle, or, for the share that changes, CPU, energy,
/// wakeups, disk bytes and a moving footprint.
fn process_at(process: u64, tick: u64, changing: u64, programs: u64) -> SecondProcess {
    let random = mixed(process << 32 | tick);
    let mut values = [0; PROCESS_READINGS];
    values[RESIDENT_BYTES] = signed((process % 400 + 1) << 20);
    values[recording_files::second::FOOTPRINT_BYTES] = values[RESIDENT_BYTES] / 2;
    values[THREADS] = signed(process % 30 + 1);
    if random % 100 < changing {
        values[USER_NS] = signed(random % 20_000_000);
        values[SYSTEM_NS] = signed(random % 5_000_000);
        values[ENERGY_NJ] = signed(random % 30_000_000);
        values[recording_files::second::IDLE_WAKEUPS] = signed(random % 40);
        values[recording_files::second::INSTRUCTIONS] = signed(random % 90_000_000);
        values[recording_files::second::CYCLES] = signed(random % 60_000_000);
        values[DISK_READ_BYTES] = signed((random >> 8) % 3 * 4_096);
        values[DISK_WRITTEN_BYTES] = signed((random >> 12) % 2 * 16_384);
        values[RESIDENT_BYTES] += signed((random >> 16) % 64 * 4_096);
    }
    SecondProcess {
        identity: ProcessIdentity {
            pid: i32::try_from(process % 90_000).unwrap_or(1) + 100,
            unique_id: process,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: u32::try_from(process % programs).unwrap_or(0),
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// A Mac17,8's whole-Mac readings: 18 CPUs' ticks, 42 interfaces' counters, 18 cores' times in
/// 20 frequency states, 10 GPU states, memory, power, temperatures, fans and load.
fn machine_fill(second: &mut Second, tick: u64) {
    let mut push = |reading: u16, instance: u32, value: i64| {
        second.machine.push(MachineValue {
            series: Series { reading, instance },
            value,
        });
    };
    let random = mixed(tick);
    for cpu in 0..18 {
        let busy = signed((random >> cpu) % 60);
        push(30, cpu, busy);
        push(31, cpu, busy / 3);
        push(32, cpu, 0);
        push(33, cpu, 100 - busy);
    }
    for interface in 0..42 {
        let active = interface < 3;
        for reading in 40..47 {
            let value = if active {
                signed((random >> reading) % 90_000)
            } else {
                0
            };
            push(reading, interface, value);
        }
    }
    for core in 0..18 {
        for state in 0..20 {
            let value = if u64::from(state) == random % 20 {
                400_000_000
            } else {
                0
            };
            push(51, core * 256 + state, signed(value));
        }
    }
    for state in 0..10 {
        push(50, state, signed(u64::from(state) * 1_000));
    }
    for reading in 10..29 {
        push(reading, 0, signed(48 << 30) - signed(random % 1_000_000));
    }
    for reading in [2, 3, 4, 5] {
        push(
            reading,
            0,
            f64::to_bits(12.5 + f64::from(u32::try_from(random % 100).unwrap_or(0)) / 10.0)
                .cast_signed(),
        );
    }
    push(55, 0, f64::to_bits(1_800.0).cast_signed());
    push(55, 1, f64::to_bits(1_750.0).cast_signed());
    for reading in [90, 91, 92] {
        push(reading, 0, f64::to_bits(3.5).cast_signed());
    }
    push(1, 0, signed(random % 400_000_000));
    push(80, 0, signed(random % 10_000_000));
    push(81, 0, signed((random >> 7) % 30_000_000));
}

/// The error of a generated file that does not read back as one.
fn invalid<E>(_: E) -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

/// `template`, an hour or day file, starting at `start` instead and retained at its first
/// second: its fields written again and its columns' stored bytes as they were, each entry's
/// offset moved by the header's new length.
fn restarted(template: &[u8], period: Period, start: u64) -> io::Result<Vec<u8>> {
    let mut file = ColumnFile::new();
    file.read(template, period.magic()).map_err(invalid)?;
    let mut cursor = Cursor::new(file.fields());
    cursor.unsigned().map_err(invalid)?;
    cursor.unsigned().map_err(invalid)?;
    let rest = cursor.take(cursor.remaining()).map_err(invalid)?;
    let mut fields = vec![0_u8; 32];
    let mut writer = Writer::new(&mut fields);
    writer.unsigned(start).map_err(invalid)?;
    writer.unsigned(start * period.seconds()).map_err(invalid)?;
    let length = writer.length();
    fields.truncate(length);
    fields.extend_from_slice(rest);
    let old_start = file.entries().first().map_or(0, |entry| entry.offset);
    let header_length = 4 + fields.len() + file.entries().len() * 32;
    let new_start = u32::try_from(64 + header_length).map_err(io::Error::other)?;
    let mut header = u32::try_from(fields.len())
        .unwrap_or(0)
        .to_le_bytes()
        .to_vec();
    header.extend_from_slice(&fields);
    for entry in file.entries() {
        let mut moved = *entry;
        moved.offset = entry.offset - old_start + new_start;
        header.extend_from_slice(&moved.encode());
    }
    let mut prefix = vec![0_u8; 64];
    prefix[0..8].copy_from_slice(&period.magic());
    prefix[8..12].copy_from_slice(&recording_files::column::CONTAINER_VERSION.to_le_bytes());
    prefix[12..16].copy_from_slice(&u32::try_from(header.len()).unwrap_or(0).to_le_bytes());
    prefix[16..20].copy_from_slice(&recording_files::crc32c(&header).to_le_bytes());
    prefix.extend_from_slice(&header);
    prefix.extend_from_slice(&template[usize::try_from(old_start).unwrap_or(0)..]);
    Ok(prefix)
}

/// The files a read takes: the day files of the ended days the range reaches, the hour files
/// of the ended hours it reaches after them, the current hour's minute files and the open
/// files.
struct Plan {
    days: Vec<PathBuf>,
    hours: Vec<PathBuf>,
    minutes: Vec<PathBuf>,
    opens: Vec<PathBuf>,
}

impl Plan {
    fn files(&self) -> usize {
        self.days.len() + self.hours.len() + self.minutes.len() + self.opens.len()
    }
}

/// The files a chart of the newest `range_seconds` at `level` reads, from a listing of the day
/// directories the range reaches.
fn plan(directory: &Path, range_seconds: u64, level: Level) -> io::Result<Plan> {
    let recording = directory.join("recording");
    let now = (NEWEST_HOUR * 60 + NEWEST_MINUTES) * 60;
    let from = now - range_seconds;
    let today = NEWEST_HOUR / 24;
    let mut plan = Plan {
        days: Vec::new(),
        hours: Vec::new(),
        minutes: Vec::new(),
        opens: Vec::new(),
    };
    // A reader lists `open/` first, since a seal renames a minute file in before it deletes
    // the open file (recording-format.md, Which file a reader takes).
    for entry in fs::read_dir(recording.join("open"))? {
        let path = entry?.path();
        if path.extension().and_then(|extension| extension.to_str()) == Some("open") {
            plan.opens.push(path);
        }
    }
    let by_days = level >= Level::TenMinutes;
    for day in from / 86_400..=today {
        let listing = match fs::read_dir(recording.join(date(day))) {
            Ok(listing) => listing,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in listing {
            let path = entry?.path();
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            // The format names its files in lower case, so a name in another case is not one.
            match path.extension().and_then(|extension| extension.to_str()) {
                Some("day") if by_days && day < today => plan.days.push(path),
                Some("hour") if !by_days || day == today => {
                    let hour = day * 24 + hour_of_name(name)?;
                    if (hour + 1) * 3_600 > from && hour < NEWEST_HOUR {
                        plan.hours.push(path);
                    }
                }
                Some("minute") if day == today => {
                    let hour = day * 24 + hour_of_name(name)?;
                    if hour == NEWEST_HOUR {
                        plan.minutes.push(path);
                    }
                }
                _ => {}
            }
        }
    }
    plan.days.sort();
    plan.hours.sort();
    plan.minutes.sort();
    plan.opens.sort();
    Ok(plan)
}

/// What a file's name and its day directory's say of it.
fn file_name(path: &Path) -> Option<FileName> {
    let directory = path.parent()?.file_name()?.to_str()?;
    name_parse(directory, path.file_name()?.to_str()?).ok()
}

fn opened(path: &Path, cold: bool) -> io::Result<Counted> {
    let file = open_checked(path)?;
    if cold {
        uncached(&file)?;
    }
    Ok(Counted(file))
}

/// An App's key, which matches it across files.
type AppKey = (KeyKind, Vec<u8>);

/// What a read of one range gathered: each App's sums under the Overview's measures, and the
/// count of values decoded, which the timing keeps from being optimized away.
#[derive(Default)]
struct Gathered {
    sums: BTreeMap<AppKey, [i64; 4]>,
    values: usize,
    /// The files that passed their checks, which a run compares with its plan's, so a file
    /// refused is a failed run and never a faster one.
    decoded: usize,
}

impl Gathered {
    /// Adds what another share of a read gathered.
    fn absorb(&mut self, other: Self) {
        for (key, sums) in other.sums {
            let ours = self.sums.entry(key).or_insert([0; 4]);
            for (ours, theirs) in ours.iter_mut().zip(sums) {
                *ours += theirs;
            }
        }
        self.values += other.values;
        self.decoded += other.decoded;
    }
}

/// How a read is run: how many times, whether cold, and with how many threads, each taking an
/// equal share of each phase's files.
#[derive(Clone, Copy)]
struct Run {
    runs: u64,
    cold: bool,
    threads: usize,
    /// Whether a read at the second level takes the prototype per-second App summaries that
    /// `digest` wrote rather than every process row.
    digest: bool,
}

/// Reads a chart of `range_seconds` ending `ago_days` days back, drawn over `pixels` pixels, at
/// the level the format's rule picks: a window of minute files at the second or ten-second level,
/// and a range of day and hour files ending now at a coarser one.
fn read(
    directory: &Path,
    (range_seconds, ago_days, pixels): (u64, u64, u32),
    run: Run,
) -> io::Result<()> {
    let level = level_for(range_seconds, pixels);
    if level <= Level::TenSeconds {
        let to = NOW_MINUTE * 60 - ago_days * 86_400;
        return window_read(directory, (to - range_seconds, to, level), run);
    }
    if ago_days > 0 {
        return Err(io::Error::other(
            "--ago-days reads a window of minute files, at the second or ten-second level",
        ));
    }
    periods_read(directory, (range_seconds, level), run)
}

/// Reads a range of `range_seconds` ending now at `level`, a coarser one than ten seconds, from
/// its day and hour files and the current hour's minute and open files, `run.runs` times.
fn periods_read(
    directory: &Path,
    (range_seconds, level): (u64, Level),
    run: Run,
) -> io::Result<()> {
    let Run { runs, threads, .. } = run;
    let mut times = Vec::new();
    let mut phases = [0.0_f64; 4];
    let mut phase_reads = [[0_u64; 2]; 4];
    let mut files = 0;
    let mut values = 0;
    for _run in 0..runs {
        let started = Instant::now();
        let reads_started = reads_counted();
        let plan = plan(directory, range_seconds, level)?;
        let listed = started.elapsed().as_secs_f64();
        let mut gathered = Gathered::default();
        let mut periods = periods_ranked(&plan, (level, run), &mut gathered)?;
        let ranked = started.elapsed().as_secs_f64();
        let reads_ranked = reads_counted();
        current_hour_read(&plan, run, &mut gathered)?;
        let summarized = started.elapsed().as_secs_f64();
        let reads_summarized = reads_counted();
        let drawn = drawn_apps(&gathered.sums);
        gathered.values += shared(&mut periods, threads, |periods| {
            periods
                .iter_mut()
                .filter_map(|(file, period)| Some(period_frames(file, period.as_mut()?, &drawn)))
                .sum::<usize>()
        })
        .into_iter()
        .sum::<usize>();
        let whole = started.elapsed().as_secs_f64();
        let reads_whole = reads_counted();
        for (phase, (from, to)) in phase_reads.iter_mut().zip([
            (reads_started, reads_started),
            (reads_started, reads_ranked),
            (reads_ranked, reads_summarized),
            (reads_summarized, reads_whole),
        ]) {
            for (sum, (from, to)) in phase.iter_mut().zip(from.into_iter().zip(to)) {
                *sum += to - from;
            }
        }
        for (phase, (from, to)) in phases.iter_mut().zip([
            (0.0, listed),
            (listed, ranked),
            (ranked, summarized),
            (summarized, whole),
        ]) {
            *phase += (to - from) * 1_000.0;
        }
        times.push(whole * 1_000.0);
        files = plan.files();
        values += gathered.values;
        if gathered.decoded != files {
            return Err(io::Error::other(format!(
                "{} of {files} files decoded",
                gathered.decoded
            )));
        }
    }
    report(
        (level, files, range_seconds, run),
        (&phases, &phase_reads),
        &mut times,
        (runs, values),
    )
}

/// Reads a chart's window `from..to` at `level`, the second or ten seconds, `run.runs` times: the
/// minute files of the minutes it covers, and the open files where it ends now. This is the
/// retrieval a chart of the newest 15 minutes or hour, or of one held two weeks back, does, and
/// the recording process takes no part in it.
fn window_read(directory: &Path, (from, to, level): (u64, u64, Level), run: Run) -> io::Result<()> {
    assert!(level <= Level::TenSeconds, "a window reads minute files");
    assert!(from < to);
    let mut times = Vec::new();
    let mut phases = [0.0_f64; 2];
    let mut reads = [0_u64; 2];
    let mut files = 0;
    let mut values = 0;
    let mut apps = 0;
    let mut totals = [0_i64; 4];
    for _run in 0..run.runs {
        let started = Instant::now();
        let reads_started = reads_counted();
        let mut paths = window_plan(directory, from, to)?;
        let listed = started.elapsed().as_secs_f64();
        let gathered = window_files_read(&mut paths, level, run)?;
        let whole = started.elapsed().as_secs_f64();
        let reads_whole = reads_counted();

        phases[0] += listed * 1_000.0;
        phases[1] += (whole - listed) * 1_000.0;
        for (sum, (start, end)) in reads
            .iter_mut()
            .zip(reads_started.into_iter().zip(reads_whole))
        {
            *sum += end - start;
        }
        times.push(whole * 1_000.0);
        files = paths.len();
        values += gathered.values;
        apps = gathered.sums.len();
        totals = gathered.sums.values().fold([0; 4], |mut totals, sums| {
            for (total, sum) in totals.iter_mut().zip(sums) {
                *total += sum;
            }
            totals
        });
        if gathered.decoded != files {
            return Err(io::Error::other(format!(
                "{} of {files} files decoded",
                gathered.decoded
            )));
        }
    }
    let runs_count = f64::from(u32::try_from(run.runs).map_err(io::Error::other)?);
    let [reads_count, read_bytes] = reads.map(|sum| sum / run.runs.max(1));
    writeln!(
        io::stdout(),
        "level {level:?}, {files} files; mean ms: listing {:.1}, minute and open files {:.1} \
         ({reads_count} reads {:.0} KB); {apps} Apps, sums {totals:?}",
        phases[0] / runs_count,
        phases[1] / runs_count,
        f64::from(u32::try_from(read_bytes / 1_000).map_err(io::Error::other)?)
    )?;
    percentiles_write((to - from, run), &mut times, (run.runs, values))
}

/// The files a window `from..to` reads, each with whether it is an open file: the open files
/// where it ends now, listed first, since a seal renames a minute file in before it deletes the
/// open file (recording-format.md, Which file a reader takes), and the minute files of the
/// minutes it covers, from a listing of the day directories it reaches.
fn window_plan(directory: &Path, from: u64, to: u64) -> io::Result<Vec<(PathBuf, bool)>> {
    let recording = directory.join("recording");
    let mut paths = Vec::new();
    if to == NOW_MINUTE * 60 {
        for entry in fs::read_dir(recording.join("open"))? {
            let path = entry?.path();
            if path.extension().and_then(|extension| extension.to_str()) == Some("open") {
                paths.push((path, true));
            }
        }
    }
    for day in from / 86_400..=(to - 1) / 86_400 {
        let listing = match fs::read_dir(recording.join(date(day))) {
            Ok(listing) => listing,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in listing {
            let path = entry?.path();
            if let Some(FileName::Minute { wall_minute, .. }) = file_name(&path)
                && (from..to).contains(&(wall_minute * 60))
            {
                paths.push((path, false));
            }
        }
    }
    if paths.iter().all(|&(_, open)| open) {
        return Err(io::Error::other(format!(
            "no minute file covers {from}..{to}; generate at least {AGO_DAYS} days for a window \
             {AGO_DAYS} days back"
        )));
    }
    paths.sort();
    Ok(paths)
}

/// Reads a window's `paths` at `level`, a share of them a thread: each minute file's seconds at
/// the second level, or its ten-second summaries, and each open file replayed whole.
fn window_files_read(
    paths: &mut [(PathBuf, bool)],
    level: Level,
    run: Run,
) -> io::Result<Gathered> {
    let shares = shared(paths, run.threads, |paths| -> io::Result<Gathered> {
        let mut gathered = Gathered::default();
        let mut replay = (OpenFileReader::new(), DecodedFile::new());
        let mut seconds = SecondsRead {
            decoded: DecodedFile::new(),
            grouping: AppGrouping::new(),
            sums: Vec::new(),
        };
        let mut digested = DigestRead::default();
        for (path, open) in paths.iter() {
            let file = opened(path, run.cold)?;
            let name = file_name(path);
            if *open {
                let read = open_replayed(&file, name, &mut replay);
                gathered.values += read;
                gathered.decoded += usize::from(read > 0);
            } else if level == Level::Second && run.digest {
                let digest_file = opened(&digest_path(path), run.cold)?;
                let read =
                    minute_digest_read((&file, &digest_file), name, &mut digested, &mut gathered);
                gathered.decoded += usize::from(read);
            } else if level == Level::Second {
                let read = minute_seconds_read(&file, name, &mut seconds, &mut gathered);
                gathered.decoded += usize::from(read);
            } else {
                let read = minute_summaries_read(&file, name, &mut gathered);
                gathered.decoded += usize::from(read);
            }
        }
        Ok(gathered)
    });
    let mut gathered = Gathered::default();
    for share in shares {
        gathered.absorb(share?);
    }
    Ok(gathered)
}

/// What a read at the second level reuses from file to file: the decoded file, its Apps, and the
/// sums of each App's readings under the Overview's measures in each second, App by App.
struct SecondsRead {
    decoded: DecodedFile,
    grouping: AppGrouping,
    sums: Vec<[i64; 4]>,
}

/// Reads a minute file whole, once its header matches its name, as a chart at the second level
/// does: sums each App's readings under the Overview's measures in each of its seconds, and adds
/// each App's sums over the minute, which rank the Apps. Returns whether every part passed its
/// checks.
fn minute_seconds_read(
    file: &Counted,
    name: Option<FileName>,
    read: &mut SecondsRead,
    gathered: &mut Gathered,
) -> bool {
    let Ok(mut minute) = MinuteFile::read(file) else {
        return false;
    };
    if name.is_none_or(|name| name.minute_check(minute.header()).is_err()) {
        return false;
    }
    let SecondsRead {
        decoded,
        grouping,
        sums,
    } = read;
    if minute.decode_whole(file, decoded).is_err() {
        return false;
    }
    grouping.group(&decoded.tables);
    let seconds = decoded.seconds.len();
    sums.clear();
    sums.resize(grouping.apps.len() * seconds, [0; 4]);
    for (second, entry) in decoded.seconds.iter().enumerate() {
        let (Ok(start), Ok(end)) = (
            usize::try_from(entry.processes.start),
            usize::try_from(entry.processes.end),
        ) else {
            return false;
        };
        let Some(rows) = decoded.process_rows.get(start..end) else {
            return false;
        };
        if !seconds_sum(rows, &grouping.process_app, (second, seconds), sums) {
            return false;
        }
    }
    for (app, entry) in grouping.apps.iter().enumerate() {
        let key = (
            entry.kind,
            apps_slice(&decoded.tables.program_text, &entry.key).to_vec(),
        );
        let totals = gathered.sums.entry(key).or_insert([0; 4]);
        for cell in &sums[app * seconds..(app + 1) * seconds] {
            for (total, value) in totals.iter_mut().zip(cell) {
                *total += value;
            }
        }
    }
    gathered.values += decoded.process_rows.len();
    gathered.values += decoded
        .machine
        .iter()
        .filter(|value| OVERVIEW_READINGS.contains(&value.series.reading))
        .count();
    true
}

/// Adds each of one second's process `rows` under the Overview's measures to its App's sums of
/// that second, `sums[app * seconds + second]`. Returns whether every row's process has an App.
fn seconds_sum(
    rows: &[DecodedProcess],
    process_app: &[u32],
    (second, seconds): (usize, usize),
    sums: &mut [[i64; 4]],
) -> bool {
    assert!(second < seconds);
    for row in rows {
        let Some(app) = usize::try_from(row.process)
            .ok()
            .and_then(|process| process_app.get(process))
            .and_then(|&app| usize::try_from(app).ok())
        else {
            return false;
        };
        let Some(cell) = sums.get_mut(app * seconds + second) else {
            return false;
        };
        for (slot, measure) in OVERVIEW_MEASURES.into_iter().enumerate() {
            for &reading in MEASURES[measure].readings {
                if row.usage.has(reading) {
                    cell[slot] += row.usage.values[reading];
                }
            }
        }
    }
    true
}

/// The measures of the prototype per-second App summary: the Overview's.
const DIGEST_MEASURES: usize = OVERVIEW_MEASURES.len();
/// The bytes of the prototype's header: each measure's decompressed and stored lengths, as
/// little-endian `u64`s, before its frames.
const DIGEST_HEADER_BYTES: usize = DIGEST_MEASURES * 16;
/// The most bytes one App's second takes in a measure's column: its known and unknown counts and
/// its sum's change, each a varint of at most ten bytes.
const DIGEST_SECOND_BYTES_MAX: usize = 30;

/// The path of the prototype per-second App summary of the minute file at `path`.
fn digest_path(path: &Path) -> PathBuf {
    path.with_extension("seconds")
}

/// Writes beside each minute file of the recording in `directory` the prototype of a per-second
/// App summary a seal could write: for each of the Overview's measures, one zstd frame of each
/// App's seconds in table order, each second its known and unknown member counts and its sum's
/// change from the App's second before, as `member_add` sums them for the seal's ten-second
/// summaries. Prints its bytes beside the minute files' and the time to sum and to encode it, so
/// what keeping it costs is measured before the format changes.
fn digest(directory: &Path) -> io::Result<()> {
    let paths = digest_minutes(&directory.join("recording"))?;
    let mut decoded = DecodedFile::new();
    let mut grouping = AppGrouping::new();
    let mut seconds = Vec::new();
    let mut column = Vec::new();
    let mut frames = Vec::new();
    let mut totals = DigestTotals::default();
    for path in &paths {
        let file = opened(path, false)?;
        let mut minute = MinuteFile::read(&file).map_err(invalid)?;
        minute.decode_whole(&file, &mut decoded).map_err(invalid)?;

        let started = Instant::now();
        grouping.group(&decoded.tables);
        let apps = grouping.apps.len();
        digest_sum(&decoded, (&grouping.process_app, apps), &mut seconds)?;
        let summed = started.elapsed().as_secs_f64();
        let counts = (apps, decoded.seconds.len());
        let (bytes, column_bytes) = digest_encode(&seconds, counts, (&mut column, &mut frames))?;
        let encoded = started.elapsed().as_secs_f64() - summed;
        uncached_write(&digest_path(path), &bytes)?;

        totals.add(&DigestTotals {
            files: 1,
            apps,
            minute_bytes: file.length()?,
            stored_bytes: u64::try_from(bytes.len()).map_err(io::Error::other)?,
            column_bytes: u64::try_from(column_bytes).map_err(io::Error::other)?,
            summed_ms: summed * 1_000.0,
            encoded_ms: encoded * 1_000.0,
        });
    }
    totals.write()
}

/// The non-empty minute files of every day directory of `recording`, sorted: the generated
/// windows' minute files and the current hour's, and none of the empty names a day is filled
/// with.
fn digest_minutes(recording: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for day in fs::read_dir(recording)? {
        let day = day?;
        if !day.file_type()?.is_dir() || day.file_name() == "open" {
            continue;
        }
        for entry in fs::read_dir(day.path())? {
            let entry = entry?;
            let path = entry.path();
            if matches!(file_name(&path), Some(FileName::Minute { .. }))
                && entry.metadata()?.len() > 0
            {
                paths.push(path);
            }
        }
    }
    if paths.is_empty() {
        return Err(io::Error::other(
            "no minute file to digest; run generate first",
        ));
    }
    paths.sort();
    Ok(paths)
}

/// Sums the members of each of `apps` Apps under the Overview's measures in each second of
/// `decoded`, into `seconds[(measure * apps + app) * seconds_count + second]`, with `member_add`,
/// the function the seal's summaries take.
fn digest_sum(
    decoded: &DecodedFile,
    (process_app, apps): (&[u32], usize),
    seconds: &mut Vec<AppSecond>,
) -> io::Result<()> {
    let seconds_count = decoded.seconds.len();
    seconds.clear();
    seconds.resize(DIGEST_MEASURES * apps * seconds_count, AppSecond::default());
    for (second, entry) in decoded.seconds.iter().enumerate() {
        let start = usize::try_from(entry.processes.start).map_err(io::Error::other)?;
        let end = usize::try_from(entry.processes.end).map_err(io::Error::other)?;
        let rows = decoded
            .process_rows
            .get(start..end)
            .ok_or_else(|| io::Error::other("a second's rows lie past the file's"))?;
        digest_sum_second(rows, process_app, (second, seconds_count, apps), seconds)?;
    }
    Ok(())
}

/// Adds one second's process `rows` to their Apps' seconds under each of the Overview's measures.
fn digest_sum_second(
    rows: &[DecodedProcess],
    process_app: &[u32],
    (second, seconds_count, apps): (usize, usize, usize),
    seconds: &mut [AppSecond],
) -> io::Result<()> {
    assert!(second < seconds_count);
    for row in rows {
        let app = usize::try_from(row.process)
            .ok()
            .and_then(|process| process_app.get(process))
            .and_then(|&app| usize::try_from(app).ok())
            .ok_or_else(|| io::Error::other("a row's process has no App"))?;
        assert!(app < apps);
        for (slot, measure) in OVERVIEW_MEASURES.into_iter().enumerate() {
            let at = (slot * apps + app) * seconds_count + second;
            member_add(
                &mut seconds[at],
                &row.usage,
                row.attribution,
                MEASURES[measure],
            )
            .map_err(invalid)?;
        }
    }
    Ok(())
}

/// Encodes `seconds`, of `apps` Apps over `seconds_count` seconds, as the prototype's header and
/// one zstd frame a measure, through the scratch `column` and `frames`, and returns its bytes and
/// its columns' bytes before compression.
fn digest_encode(
    seconds: &[AppSecond],
    (apps, seconds_count): (usize, usize),
    (column, frames): (&mut Vec<u8>, &mut Vec<u8>),
) -> io::Result<(Vec<u8>, usize)> {
    let per_measure = apps * seconds_count;
    assert_eq!(per_measure * DIGEST_MEASURES, seconds.len());
    let mut bytes = Vec::with_capacity(DIGEST_HEADER_BYTES);
    let mut column_bytes = 0;
    frames.clear();
    let mut compressor = Compressor::new(3, per_measure * DIGEST_SECOND_BYTES_MAX);
    for measure in seconds.chunks(per_measure.max(1)) {
        column.clear();
        column.resize(per_measure * DIGEST_SECOND_BYTES_MAX, 0);
        let mut writer = Writer::new(column);
        for app in measure.chunks(seconds_count.max(1)) {
            let mut before = 0_i64;
            for second in app {
                writer.unsigned(u64::from(second.known)).map_err(invalid)?;
                writer
                    .unsigned(u64::from(second.unknown))
                    .map_err(invalid)?;
                if second.known > 0 {
                    let change = second
                        .known_sum
                        .checked_sub(before)
                        .ok_or_else(|| io::Error::other("a sum's change past an i64"))?;
                    writer.signed(change).map_err(invalid)?;
                    before = second.known_sum;
                }
            }
        }
        let length = writer.length();
        column.truncate(length);
        column_bytes += length;
        let start = frames.len();
        frames.resize(start + Compressor::output_bound(length), 0);
        let stored = compressor
            .compress(column, &mut frames[start..])
            .map_err(invalid)?;
        frames.truncate(start + stored);
        bytes.extend_from_slice(
            &u64::try_from(length)
                .map_err(io::Error::other)?
                .to_le_bytes(),
        );
        bytes.extend_from_slice(
            &u64::try_from(stored)
                .map_err(io::Error::other)?
                .to_le_bytes(),
        );
    }
    if seconds.is_empty() {
        for _measure in 0..DIGEST_MEASURES {
            bytes.extend_from_slice(&[0; 16]);
        }
    }
    assert_eq!(bytes.len(), DIGEST_HEADER_BYTES);
    bytes.extend_from_slice(frames);
    Ok((bytes, column_bytes))
}

/// What `digest` wrote, summed over its files.
#[derive(Default)]
struct DigestTotals {
    files: u64,
    apps: usize,
    minute_bytes: u64,
    stored_bytes: u64,
    column_bytes: u64,
    summed_ms: f64,
    encoded_ms: f64,
}

impl DigestTotals {
    fn add(&mut self, other: &Self) {
        self.files += other.files;
        self.apps = self.apps.max(other.apps);
        self.minute_bytes += other.minute_bytes;
        self.stored_bytes += other.stored_bytes;
        self.column_bytes += other.column_bytes;
        self.summed_ms += other.summed_ms;
        self.encoded_ms += other.encoded_ms;
    }

    fn write(&self) -> io::Result<()> {
        assert!(self.files > 0);
        let files = f64::from(u32::try_from(self.files).map_err(io::Error::other)?);
        let mean = |bytes: u64| f64::from(u32::try_from(bytes).unwrap_or(u32::MAX)) / files;
        let stored = mean(self.stored_bytes);
        writeln!(
            io::stdout(),
            "{} minute files, up to {} Apps; per minute: minute file {:.0} KB, digest {:.1} KB \
             stored ({:.1} KB decompressed), {:.0} MB a day; sum {:.2} ms, encode and compress \
             {:.2} ms",
            self.files,
            self.apps,
            mean(self.minute_bytes) / 1_000.0,
            stored / 1_000.0,
            mean(self.column_bytes) / 1_000.0,
            stored * 1_440.0 / 1_000_000.0,
            self.summed_ms / files,
            self.encoded_ms / files
        )
    }
}

/// What a read of the prototype reuses from file to file: the digest's bytes and a measure's
/// decompressed column, and the decompression context.
#[derive(Default)]
struct DigestRead {
    bytes: Vec<u8>,
    column: Vec<u8>,
    decompressor: Option<Decompressor>,
    sums: Vec<i64>,
}

/// Reads a minute at the second level from the prototype: the minute file's header, App table
/// and the Overview's whole-Mac columns, loaded together, and the digest beside it whole, each
/// measure's column decompressed and every App's seconds decoded. Adds each App's sums over the
/// minute, which rank the Apps. Returns whether every part passed its checks.
fn minute_digest_read(
    (file, digest_file): (&Counted, &Counted),
    name: Option<FileName>,
    read: &mut DigestRead,
    gathered: &mut Gathered,
) -> bool {
    let Ok(mut minute) = MinuteFile::read(file) else {
        return false;
    };
    if name.is_none_or(|name| name.minute_check(minute.header()).is_err()) {
        return false;
    }
    let mut wanted = vec![minute_ids::APPS];
    wanted.extend(
        minute
            .columns()
            .entries()
            .iter()
            .map(|entry| entry.id)
            .filter(|&id| {
                id >> 56 == minute_ids::MACHINE >> 56
                    && u16::try_from((id >> 32) & 0xFFFF)
                        .is_ok_and(|reading| OVERVIEW_READINGS.contains(&reading))
            }),
    );
    if minute.load(file, &wanted).is_err() {
        return false;
    }
    let Ok(apps) = minute.apps(file) else {
        return false;
    };
    for &id in &wanted[1..] {
        let Ok((_, bytes)) = minute.column(file, id) else {
            return false;
        };
        let mut cursor = Cursor::new(bytes);
        while !cursor.is_empty() {
            if cursor.unsigned().is_err() {
                return false;
            }
            gathered.values += 1;
        }
    }
    let seconds_count = minute.header().seconds;
    if !digest_decode(digest_file, (apps.len(), seconds_count), read, gathered) {
        return false;
    }
    for (key, sums) in apps.into_iter().zip(read.sums.chunks(DIGEST_MEASURES)) {
        let totals = gathered.sums.entry(key).or_insert([0; 4]);
        for (total, sum) in totals.iter_mut().zip(sums) {
            *total += sum;
        }
    }
    true
}

/// Reads the prototype digest of a minute of `apps` Apps and `seconds_count` seconds whole and
/// decodes each measure's column into `read.sums[app * DIGEST_MEASURES + measure]`, each App's
/// sum over the minute. Returns whether every part passed its checks.
fn digest_decode(
    digest_file: &Counted,
    (apps, seconds_count): (usize, usize),
    read: &mut DigestRead,
    gathered: &mut Gathered,
) -> bool {
    let Ok(length) = digest_file.length().map(usize::try_from) else {
        return false;
    };
    let Ok(length) = length else {
        return false;
    };
    read.bytes.resize(length, 0);
    if digest_file.read_exact_at(&mut read.bytes, 0).is_err() {
        return false;
    }
    let Some((header, mut frames)) = read.bytes.split_at_checked(DIGEST_HEADER_BYTES) else {
        return false;
    };
    let decompressor = read.decompressor.get_or_insert_with(Decompressor::new);
    read.sums.clear();
    read.sums.resize(apps * DIGEST_MEASURES, 0);
    for (measure, lengths) in header.as_chunks::<16>().0.iter().enumerate() {
        let Some((column_bytes, stored)) = digest_lengths(lengths) else {
            return false;
        };
        let Some((frame, rest)) = frames.split_at_checked(stored) else {
            return false;
        };
        frames = rest;
        read.column.resize(column_bytes, 0);
        if decompressor.decompress(frame, &mut read.column).is_err() {
            return false;
        }
        let sums = (read.sums.as_mut_slice(), measure);
        if !digest_column_decode(&read.column, (apps, seconds_count), sums, gathered) {
            return false;
        }
    }
    frames.is_empty()
}

/// A measure's decompressed and stored lengths in the prototype's header, or none where either
/// passes a `usize`.
fn digest_lengths(lengths: &[u8; 16]) -> Option<(usize, usize)> {
    let (column_bytes, stored) = lengths.split_at(8);
    let column_bytes = usize::try_from(u64::from_le_bytes(column_bytes.try_into().ok()?)).ok()?;
    let stored = usize::try_from(u64::from_le_bytes(stored.try_into().ok()?)).ok()?;
    Some((column_bytes, stored))
}

/// Decodes one measure's decompressed `column` of `apps` Apps over `seconds_count` seconds into
/// `sums[app * DIGEST_MEASURES + measure]`. Returns whether it held exactly those seconds.
fn digest_column_decode(
    column: &[u8],
    (apps, seconds_count): (usize, usize),
    (sums, measure): (&mut [i64], usize),
    gathered: &mut Gathered,
) -> bool {
    let mut cursor = Cursor::new(column);
    for app in 0..apps {
        let mut sum = 0_i64;
        let mut before = 0_i64;
        for _second in 0..seconds_count {
            let (Ok(known), Ok(_unknown)) = (cursor.unsigned(), cursor.unsigned()) else {
                return false;
            };
            if known > 0 {
                let Ok(change) = cursor.signed() else {
                    return false;
                };
                before += change;
                sum += before;
            }
            gathered.values += 1;
        }
        sums[app * DIGEST_MEASURES + measure] = sum;
    }
    cursor.is_empty()
}

/// Runs `work` on `threads` equal shares of `items`, each on a thread of its own where there are
/// more than one, and returns each share's result in order.
fn shared<T: Send, R: Send>(
    items: &mut [T],
    threads: usize,
    work: impl Fn(&mut [T]) -> R + Sync,
) -> Vec<R> {
    let share = items.len().div_ceil(threads).max(1);
    if threads == 1 {
        return vec![work(items)];
    }
    std::thread::scope(|scope| {
        let work = &work;
        let handles: Vec<_> = items
            .chunks_mut(share)
            .map(|chunk| scope.spawn(move || work(chunk)))
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

/// Reads the current hour's minute files' summaries and replays its open files, a share of them
/// a thread, and adds what each gathered.
fn current_hour_read(plan: &Plan, run: Run, gathered: &mut Gathered) -> io::Result<()> {
    let mut paths: Vec<(&PathBuf, bool)> = plan
        .minutes
        .iter()
        .map(|path| (path, false))
        .chain(plan.opens.iter().map(|path| (path, true)))
        .collect();
    let shares = shared(&mut paths, run.threads, |paths| -> io::Result<Gathered> {
        let mut gathered = Gathered::default();
        let mut replay = (OpenFileReader::new(), DecodedFile::new());
        for &mut (path, open) in paths {
            let file = opened(path, run.cold)?;
            if open {
                let read = open_replayed(&file, file_name(path), &mut replay);
                gathered.values += read;
                gathered.decoded += usize::from(read > 0);
            } else {
                let read = minute_summaries_read(&file, file_name(path), &mut gathered);
                gathered.decoded += usize::from(read);
            }
        }
        Ok(gathered)
    });
    for share in shares {
        gathered.absorb(share?);
    }
    Ok(())
}

/// Reads the rankings of the day and hour files of `plan` at `level`, or for hour files of a
/// range read by days, at their minute level, a share of them a thread.
fn periods_ranked(
    plan: &Plan,
    (level, run): (Level, Run),
    gathered: &mut Gathered,
) -> io::Result<Vec<(Counted, Option<Ranked>)>> {
    let hour_level = if level >= Level::TenMinutes {
        Level::Minute
    } else {
        level
    };
    let mut places: Vec<(&PathBuf, Period, Level)> = plan
        .days
        .iter()
        .map(|path| (path, Period::Day, level))
        .chain(
            plan.hours
                .iter()
                .map(|path| (path, Period::Hour, hour_level)),
        )
        .collect();
    let shares = shared(&mut places, run.threads, |places| {
        let mut gathered = Gathered::default();
        let mut periods = Vec::new();
        for &mut (path, period, level) in places {
            let file = opened(path, run.cold)?;
            let ranked = period_ranks(&file, (period, level, file_name(path)), &mut gathered);
            gathered.decoded += usize::from(ranked.is_some());
            periods.push((file, ranked));
        }
        Ok::<_, io::Error>((periods, gathered))
    });
    let mut periods = Vec::new();
    for share in shares {
        let (share_periods, share_gathered) = share?;
        periods.extend(share_periods);
        gathered.absorb(share_gathered);
    }
    Ok(periods)
}

/// Prints a read's mean phases and its percentiles.
fn report(
    (level, files, range_seconds, run): (Level, usize, u64, Run),
    (phases, phase_reads): (&[f64; 4], &[[u64; 2]; 4]),
    times: &mut [f64],
    (runs, values): (u64, usize),
) -> io::Result<()> {
    let runs_count = f64::from(u32::try_from(runs).unwrap_or(1));
    let reads = |phase: usize| {
        let [count, bytes] = phase_reads[phase].map(|sum| sum / runs.max(1));
        format!(
            "{count} reads {:.0} KB",
            f64::from(u32::try_from(bytes).unwrap_or(u32::MAX)) / 1e3
        )
    };
    writeln!(
        io::stdout(),
        "level {level:?}, {files} files; mean ms: listing {:.1}, day and hour rankings {:.1} \
         ({}), current hour's summaries and open file {:.1} ({}), drawn Apps' frames {:.1} ({})",
        phases[0] / runs_count,
        phases[1] / runs_count,
        reads(1),
        phases[2] / runs_count,
        reads(2),
        phases[3] / runs_count,
        reads(3)
    )?;
    percentiles_write((range_seconds, run), times, (runs, values))
}

/// Prints a read's percentiles over its runs' `times`.
fn percentiles_write(
    (range_seconds, run): (u64, Run),
    times: &mut [f64],
    (runs, values): (u64, usize),
) -> io::Result<()> {
    assert!(!times.is_empty(), "a read reports at least one run");
    times.sort_by(f64::total_cmp);
    // The nearest rank, which rounds up.
    let at = |percent: usize| times[(times.len() * percent).div_ceil(100).max(1) - 1];
    writeln!(
        io::stdout(),
        "{} s {} threads {} runs {runs}: p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms \
         (values {values})",
        range_seconds,
        if run.cold { "cold" } else { "warm" },
        run.threads,
        at(50),
        at(95),
        times[times.len() - 1]
    )
}

/// Reads what an Overview ranks from an hour or day file at `level`, once its header matches its
/// name: its App table, the four measures' rankings and the whole-Mac readings, loaded together,
/// and adds each App's sums.
fn period_ranks(
    file: &Counted,
    (period, level, name): (Period, Level, Option<FileName>),
    gathered: &mut Gathered,
) -> Option<Ranked> {
    let mut period_file = PeriodFile::read(file, period).ok()?;
    name?.period_check(period, period_file.header()).ok()?;
    let mut wanted = vec![ids::APPS];
    wanted.extend(OVERVIEW_MEASURES.map(|measure| ids::owner(level, false, measure, Part::Rank)));
    // A reading of up to 1,024 instances takes up to four chunk columns; a load skips the rest.
    wanted.extend(
        OVERVIEW_READINGS
            .into_iter()
            .flat_map(|code| (0..4).map(move |chunk| ids::machine(level, code, chunk))),
    );
    period_file.load(file, &wanted).ok()?;
    let apps = period_file.apps(file).ok()?;
    let spans = period.spans(level);
    let mut ranks_by_measure = Vec::new();
    for (slot, measure) in OVERVIEW_MEASURES.into_iter().enumerate() {
        let ranks = period_file
            .ranks(file, level, (measure, false))
            .ok()?
            .to_vec();
        for (app, key) in apps.iter().enumerate() {
            if let Some(row) = ranks.get(app * spans..(app + 1) * spans) {
                let sum: i64 = row.iter().map(|rank| rank.sum).sum();
                gathered.sums.entry(key.clone()).or_insert([0; 4])[slot] += sum;
            }
        }
        gathered.values += ranks.len();
        ranks_by_measure.push(ranks);
    }
    for code in OVERVIEW_READINGS {
        gathered.values += period_file
            .machine_summaries(file, level, code)
            .map_or(0, |series| series.len());
    }
    Some(Ranked {
        file: period_file,
        level,
        ranks: ranks_by_measure,
    })
}

/// An hour or day file whose rankings a read took: the file, the level it read and each
/// measure's ranking.
struct Ranked {
    file: PeriodFile,
    level: Level,
    ranks: Vec<Vec<Rank>>,
}

/// The Apps the Overview draws: the top of each of its rankings.
fn drawn_apps(sums: &BTreeMap<AppKey, [i64; 4]>) -> Vec<Vec<AppKey>> {
    (0..OVERVIEW_MEASURES.len())
        .map(|slot| {
            let mut ranked: Vec<(&AppKey, i64)> =
                sums.iter().map(|(key, sums)| (key, sums[slot])).collect();
            ranked.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
            ranked
                .into_iter()
                .take(RANKS_DRAWN)
                .map(|(key, _)| key.clone())
                .collect()
        })
        .collect()
}

/// Reads the drawn Apps' frames of each measure from an hour or day file: the measures' frames
/// indexes, loaded together, then the drawn rows of every measure, loaded together, and each
/// row's details, checked against its ranking.
fn period_frames(file: &Counted, ranked: &mut Ranked, drawn: &[Vec<AppKey>]) -> usize {
    let level = ranked.level;
    let period_file = &mut ranked.file;
    let Ok(apps) = period_file.apps(file) else {
        return 0;
    };
    let rows: Vec<Vec<usize>> = drawn
        .iter()
        .map(|keys| {
            keys.iter()
                .filter_map(|key| apps.binary_search(key).ok())
                .collect()
        })
        .collect();
    let indexes: Vec<u64> = OVERVIEW_MEASURES
        .map(|measure| ids::owner(level, false, measure, Part::Index))
        .to_vec();
    if period_file.load(file, &indexes).is_err() {
        return 0;
    }
    let mut ranges = Vec::new();
    for (measure, rows) in OVERVIEW_MEASURES.into_iter().zip(&rows) {
        if let Ok(frames) = period_file.frames_index(file, level, (measure, false)) {
            ranges.extend(period_file.frame_ranges(frames, rows.iter().copied()));
        }
    }
    if period_file.load_ranges(file, &ranges).is_err() {
        return 0;
    }
    let spans = period_file.period().spans(level);
    let mut values = 0;
    for ((measure, rows), ranks) in OVERVIEW_MEASURES.into_iter().zip(&rows).zip(&ranked.ranks) {
        let Ok(frames) = period_file.frames_index(file, level, (measure, false)) else {
            continue;
        };
        for &row in rows {
            if let Some(row_ranks) = ranks.get(row * spans..(row + 1) * spans) {
                values += period_file
                    .details(file, frames, row, row_ranks)
                    .map_or(0, |details| details.len());
            }
        }
    }
    values
}

/// Replays an open file of the current minute, once its header matches its name, as a reader
/// of the newest seconds does, and returns the process rows it holds, none where it fails.
fn open_replayed(
    file: &Counted,
    name: Option<FileName>,
    (reader, decoded): &mut (OpenFileReader, DecodedFile),
) -> usize {
    let recovered = reader.read(file, decoded);
    if !recovered.header || name.is_none_or(|name| name.open_check(&decoded.tables).is_err()) {
        return 0;
    }
    decoded.process_rows.len()
}

/// Reads what an Overview takes from a minute file of the current hour, once its header matches
/// its name: its App table, the four measures' ten-second summaries and the whole-Mac readings,
/// loaded together, and returns whether every part passed its checks.
fn minute_summaries_read(file: &Counted, name: Option<FileName>, gathered: &mut Gathered) -> bool {
    let Ok(mut minute) = MinuteFile::read(file) else {
        return false;
    };
    if name.is_none_or(|name| name.minute_check(minute.header()).is_err()) {
        return false;
    }
    let mut wanted = vec![minute_ids::APPS];
    wanted.extend(
        OVERVIEW_MEASURES.map(|measure| minute_ids::app_summary(minute_ids::TEN_SECONDS, measure)),
    );
    wanted.extend(
        OVERVIEW_READINGS.map(|code| minute_ids::machine_summary(minute_ids::TEN_SECONDS, code)),
    );
    if minute.load(file, &wanted).is_err() {
        return false;
    }
    let Ok(apps) = minute.apps(file) else {
        return false;
    };
    let mut whole = true;
    for (slot, measure) in OVERVIEW_MEASURES.into_iter().enumerate() {
        if let Ok(owners) = minute.app_summaries(file, (measure, false), apps.len()) {
            for (key, spans) in apps.iter().zip(&owners) {
                let sum: i64 = spans.iter().flatten().map(|summary| summary.sum).sum();
                gathered.sums.entry(key.clone()).or_insert([0; 4])[slot] += sum;
            }
            gathered.values += owners.len();
        } else {
            whole = false;
        }
    }
    for code in OVERVIEW_READINGS {
        gathered.values += minute
            .machine_summaries(file, code)
            .map_or(0, |series| series.len());
    }
    whole
}
