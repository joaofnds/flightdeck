//! Generates a recording of the new format and times the reads an Overview needs from it, cold
//! and warm (docs/recording-research.md, The recording's files measured). A generated recording
//! holds one hour of distinct minute files, the hour file built from them, written under each
//! hour's own name, and the day file built from 24 of those, written under each day's own name,
//! so its sizes and read times are those of real files while its readings repeat. Each hour and
//! day file names the minute files beside it, as a reader requires before it takes one, and a
//! minute no read opens is an empty file under its name, so listing a day costs what listing a
//! real one does. The window `read --ago-days` reads holds its real minute files and hour files.
//!
//! `recording_bench ranked --directory NEW --end-second SECOND`
//! `recording_bench generate --directory PATH [--processes N] [--changing PERCENT] [--days N]`
//! `recording_bench read --directory PATH --range quarter-hour|hour|day|week|month|year
//!     [--ago-days N] [--runs N] [--cold yes|no] [--pixels N] [--threads N]
//!     [--app-seconds yes|no]`
//! `recording_bench lines --directory RECORDING --from SECOND --to SECOND [--runs N]
//!     [--cold yes|no] [--pixels N] [--threads N]`
//! `recording_bench seal --directory PATH [--processes N] [--changing PERCENT] [--minutes N]`
//!
//! `ranked` seals the hour before SECOND into NEW/recording, with a CPU spike ten minutes
//! before SECOND. Its run is ready for a private collector to continue recording beside it.
//!
//! Each run of `read` reads the Overview's lines through the crate's reader, `read::Reader`, as a
//! chart does, then the Apps through the bench's own reads, which list and plan the files by
//! rules of their own, while the crate's reader reads a page's Apps in its read of the lines
//! (`read::Points::with_apps`).
//! `--cold` and `--threads` apply to the Apps' reads only: the reader reads its files on one
//! thread through the page cache, so its runs after the first read them warm.
//! `lines` reads the Overview's lines of wall seconds `--from` to `--to` of any recording, one
//! the collector wrote included, through the crate's reader. With `--threads N` each of N threads
//! reads a share of the range with a reader of its own, the shares meeting at the bounds of the
//! files the level reads. With `--cold yes` each run reads a copy of the files the range may take
//! made beside the recording before the run's timing starts, written past the page cache, so its
//! reads find the files on the disk, as after `purge` but without root.
//!
//! A read of the Apps at the second level takes each App's seconds as the sum of its process
//! groups' seconds the seal wrote into each minute file with `--app-seconds yes`, and otherwise
//! decodes every process and coalition row.
//!
//! `seal` writes and seals minutes as the recording process does, through one writer, reader
//! and encoder made at its start, to files in `PATH` it removes after, so its peak footprint is
//! the recording process's share of the format without acquisition.
use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::ops::Range;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use model::programs::Program;
use recording_files::ReadAt;
use recording_files::apps::{AppGrouping, KeyKind, slice as apps_slice};
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::column::open_checked;
use recording_files::facts::{self, Facts, facts_encode};
use recording_files::level::{Level, PLOT_PIXELS_MAX, level_for};
use recording_files::lines::{CpuLevel, Line};
use recording_files::machine::{CORE_STATE_STRIDE, DisksScan, code};
use recording_files::minute::{MinuteEncoder, MinuteFile, ids as minute_ids};
use recording_files::names::{FileName, WALL_DAY_END, name_parse};
use recording_files::open_file::{
    Appended, DecodedCoalition, DecodedFile, DecodedProcess, OpenFileReader, OpenFileWriter,
    OpenHeader, OpenTables, Recovered,
};
use recording_files::period::{
    DayBuilder, HourBuilder, Part, Period, PeriodFile, PeriodName, Rank, ids,
};
use recording_files::read::{Points, Reader};
use recording_files::retention::RetentionPeriod;
use recording_files::second::{
    Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, Label, MachineValue,
    PROCESS_READINGS, ProcessIdentity, RESIDENT_BYTES, SYSTEM_NS, Second, SecondProcess, Series,
    THREADS, Tick, USER_NS, Usage,
};
use recording_files::summary::{AppSecond, MEASURES};
use recording_files::varint::Cursor;

#[path = "recording_bench/placed.rs"]
mod placed;
#[path = "recording_bench/ranked.rs"]
mod ranked;

#[cfg(test)]
#[path = "recording_bench/tests.rs"]
mod tests;

use placed::{Unplaced, minute_inode, placed};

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

/// The lines the Overview's charts draw (`overview` in `desktop/src/live_projection.rs`): CPU
/// activity, GPU activity, memory in use with the used memory its compressed line reaches,
/// system power, disk and network throughput, memory pressure, the fans and the chip's
/// temperature of the correlation chart, and the thermal state.
const OVERVIEW_LINES: [Line; 18] = [
    Line::CpuBusy,
    Line::CpuLevelBusy(CpuLevel::Fastest),
    Line::CpuLevelBusy(CpuLevel::Slower),
    Line::GpuActive,
    Line::MemoryApp,
    Line::MemoryWired,
    Line::MemoryCompressed,
    Line::MemoryTotal,
    Line::MemoryUsed,
    Line::Power,
    Line::DiskRead,
    Line::DiskWritten,
    Line::NetworkReceived,
    Line::NetworkSent,
    Line::MemoryPressure,
    Line::FanMean,
    Line::SocCelsius,
    Line::ThermalPressure,
];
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
    let known = match command.as_str() {
        "ranked" => &["--directory", "--end-second"][..],
        _ => &FLAGS[..],
    };
    let flags = Flags(flags_parsed(flags, known)?);
    let directory = PathBuf::from(flags.value("--directory").ok_or_else(usage)?);
    match command.as_str() {
        "ranked" => ranked::generate(&directory, flags.number("--end-second", 0)?),
        "generate" => generate(
            &directory,
            flags.number("--processes", 1_000)?,
            flags.number("--changing", 25)?,
            flags.number("--days", 31)?,
        ),
        "read" => {
            let range_seconds = match flags.value("--range") {
                Some("quarter-hour") => 900,
                Some("hour") => 3_600,
                Some("day") => 86_400,
                Some("week") => 7 * 86_400,
                Some("month") => 30 * 86_400,
                Some("year") => 365 * 86_400,
                _ => return Err(usage()),
            };
            let app_seconds = match flags.value("--app-seconds") {
                None | Some("no") => false,
                Some("yes") => true,
                Some(_) => return Err(usage()),
            };
            read(
                &directory,
                (
                    range_seconds,
                    flags.number("--ago-days", 0)?,
                    flags.pixels()?,
                ),
                flags.run(app_seconds)?,
            )
        }
        "lines" => lines(
            &directory,
            (flags.lines_seconds()?, flags.pixels()?),
            flags.run(false)?,
        ),
        "seal" => seal(
            &directory,
            flags.number("--processes", 1_000)?,
            flags.number("--changing", 25)?,
            flags.number("--minutes", 3)?,
        ),
        _ => Err(usage()),
    }
}

/// The flags a command was given, each with its value.
struct Flags(Vec<(String, String)>);

impl Flags {
    fn value(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(flag, _)| flag == name)
            .map(|(_, value)| value.as_str())
    }

    fn number(&self, name: &str, default: u64) -> io::Result<u64> {
        self.value(name)
            .map_or(Ok(default), |value| value.parse().map_err(io::Error::other))
    }

    /// The width of the plots a read draws, in device pixels, the Overview's by default, and at
    /// least one.
    fn pixels(&self) -> io::Result<u32> {
        let pixels = u32::try_from(self.number("--pixels", u64::from(OVERVIEW_PIXELS))?)
            .map_err(io::Error::other)?;
        if pixels == 0 {
            return Err(usage());
        }
        Ok(pixels)
    }

    /// The wall seconds `--from` to `--to`, a range the crate's reader takes: not empty, no
    /// longer than the longest retention period, and ending by the last day the format names.
    fn lines_seconds(&self) -> io::Result<Range<u64>> {
        let (Some(from), Some(to)) = (self.value("--from"), self.value("--to")) else {
            return Err(usage());
        };
        let from: u64 = from.parse().map_err(io::Error::other)?;
        let to: u64 = to.parse().map_err(io::Error::other)?;
        let named = to <= WALL_DAY_END * 86_400;
        if from >= to || to - from > RetentionPeriod::SECONDS_MAX || !named {
            return Err(usage());
        }
        Ok(from..to)
    }

    /// How a read is run: 20 times, cold, on one thread unless the flags say otherwise.
    fn run(&self, app_seconds: bool) -> io::Result<Run> {
        let cold = match self.value("--cold") {
            None | Some("yes") => true,
            Some("no") => false,
            Some(_) => return Err(usage()),
        };
        let threads = usize::try_from(self.number("--threads", 1)?)
            .ok()
            .filter(|&threads| (1..=THREADS_MAX).contains(&threads))
            .ok_or_else(usage)?;
        Ok(Run {
            runs: self.number("--runs", 20)?,
            cold,
            threads,
            app_seconds,
        })
    }
}

/// The flags the bench takes, each with a value.
const FLAGS: [&str; 14] = [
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
    "--app-seconds",
    "--from",
    "--to",
];

/// `flags` as pairs of a known flag and its value, refusing an unknown flag, a flag without its
/// value and a flag given twice.
fn flags_parsed(flags: &[String], known: &[&str]) -> io::Result<Vec<(String, String)>> {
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
         [--ago-days N] [--runs N] [--cold yes|no] [--pixels N] [--threads N] \
         [--app-seconds yes|no] | lines --directory RECORDING --from SECOND --to SECOND \
         [--runs N] [--cold yes|no] [--pixels N] [--threads N] | seal --directory PATH \
         [--processes N] [--changing PERCENT] [--minutes N] | \
         ranked --directory NEW --end-second SECOND",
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
    let minutes: Vec<Vec<Vec<u8>>> = (0..60)
        .map(|minute| minute_bytes(NEWEST_HOUR * 60 + minute, processes, changing, &names))
        .collect::<io::Result<_>>()?;
    let stamp = NEWEST_HOUR * 3_600;
    minutes_write(&recording, &minutes)?;
    let windows = window_minutes(days);
    windows_write(&recording, &windows, (processes, changing, &names))?;
    open_write(&recording, processes, changing, &names)?;
    let unplaced: Vec<Unplaced<'_>> = minutes
        .iter()
        .flatten()
        .map(|bytes| Unplaced(bytes))
        .collect();
    let sources: Vec<&Unplaced<'_>> = unplaced.iter().collect();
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
    let (day_template, day_ms) = day_template(&recording, &hour_template, today - 1)?;
    hours_write(&recording, &hour_template, (today - 1) * 24..NEWEST_HOUR)?;
    // A window older than yesterday reads its ended hours from hour files at the ten-second level.
    let window_hours = window_hours(&windows).filter(|&hour| hour < (today - 1) * 24);
    hours_write(&recording, &hour_template, window_hours)?;
    days_write(&recording, &day_template, today - days..today, &windows)?;
    let minute_bytes_mean = minutes.iter().flatten().map(Vec::len).sum::<usize>() / minutes.len();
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

/// The day file of wall day `day`, built from 24 copies of `hour_template`, and the milliseconds
/// its build took.
fn day_template(recording: &Path, hour_template: &[u8], day: u64) -> io::Result<(Vec<u8>, f64)> {
    let hours: Vec<Vec<u8>> = (day * 24..(day + 1) * 24)
        .map(|hour| period_placed(recording, hour_template, Period::Hour, hour))
        .collect::<io::Result<_>>()?;
    let sources: Vec<&[u8]> = hours.iter().map(Vec::as_slice).collect();
    let name = PeriodName {
        start: day,
        stamp: day * 86_400,
    };
    let mut template = Vec::new();
    let started = Instant::now();
    DayBuilder::day().build(&sources, name, &mut template)?;
    Ok((template, started.elapsed().as_secs_f64() * 1_000.0))
}

/// Writes the day file of each wall day of `days`, `template` placed at the day, and the names of
/// the hour files of each but the last, yesterday, which holds its real ones.
fn days_write(
    recording: &Path,
    template: &[u8],
    days: Range<u64>,
    windows: &[Range<u64>],
) -> io::Result<()> {
    for day in days.clone() {
        let bytes = period_placed(recording, template, Period::Day, day)?;
        let directory = day_directory(recording, day)?;
        uncached_write(&directory.join(format!("day-{}.day", day * 86_400)), &bytes)?;
        if day + 1 < days.end {
            hour_names_fill(&directory, day, windows)?;
        }
    }
    Ok(())
}

/// Writes the current hour's minute files so far, each minute's parts.
fn minutes_write(recording: &Path, minutes: &[Vec<Vec<u8>>]) -> io::Result<()> {
    for (wall_minute, parts) in (NEWEST_HOUR * 60..NOW_MINUTE).zip(minutes) {
        minute_parts_write(recording, wall_minute, parts)?;
    }
    Ok(())
}

/// Writes the minute file of each of wall minute `wall_minute`'s `parts`, named by its part and
/// the stamp its seal gave it.
fn minute_parts_write(recording: &Path, wall_minute: u64, parts: &[Vec<u8>]) -> io::Result<()> {
    for (part, bytes) in parts.iter().enumerate() {
        let name = format!(
            "{:02}-{:02}Z-{}-{part}-{}.minute",
            wall_minute / 60 % 24,
            wall_minute % 60,
            "ab".repeat(16),
            wall_minute * 60
        );
        uncached_write(
            &day_directory(recording, wall_minute / 1_440)?.join(name),
            bytes,
        )?;
    }
    Ok(())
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

/// Writes the hour file of each wall hour of `hours`, `template` placed at the hour.
fn hours_write(
    recording: &Path,
    template: &[u8],
    hours: impl Iterator<Item = u64>,
) -> io::Result<()> {
    for hour in hours {
        let bytes = period_placed(recording, template, Period::Hour, hour)?;
        let name = format!("{:02}Z-{}.hour", hour % 24, hour * 3_600);
        uncached_write(&day_directory(recording, hour / 24)?.join(name), &bytes)?;
    }
    Ok(())
}

/// The wall hours the minutes of `windows` lie in.
fn window_hours(windows: &[Range<u64>]) -> impl Iterator<Item = u64> + '_ {
    windows
        .iter()
        .flat_map(|window| window.start / 60..window.end.div_ceil(60))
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
            let parts = minute_bytes(wall_minute, processes, changing, names)?;
            minute_parts_write(recording, wall_minute, &parts)?;
        }
    }
    Ok(())
}

/// `template`, an hour or day file, placed at wall hour or day `start` of the recording, beside a
/// file for each minute it names.
fn period_placed(
    recording: &Path,
    template: &[u8],
    period: Period,
    start: u64,
) -> io::Result<Vec<u8>> {
    day_directory(recording, start * period.seconds() / 86_400)?; // floors to the day it lies in
    placed(template, (period, start), |minute| {
        minute_inode(&recording.join(minute))
    })
}

/// Fills day `day`'s directory with an empty file under the name of each of its hour files but
/// those of the hours of `windows`, which it holds, so listing it costs what listing a real day
/// does.
fn hour_names_fill(directory: &Path, day: u64, windows: &[Range<u64>]) -> io::Result<()> {
    for hour in 0..24 {
        if !window_hours(windows).any(|window_hour| window_hour == day * 24 + hour) {
            File::create(directory.join(format!("{hour:02}Z-1.hour")))?;
        }
    }
    Ok(())
}

/// Writes the current minute's open files, its first 30 seconds in as many parts as their rows
/// take, as the recording process leaves them between seals, in `open/` under their names.
fn open_write(recording: &Path, processes: u64, changing: u64, names: &[String]) -> io::Result<()> {
    let directory = recording.join("open");
    fs::create_dir_all(&directory)?;
    let minute = GeneratedMinute {
        ticks: NOW_MINUTE * 60..NOW_MINUTE * 60 + 30,
        first_part: 0,
        peak: None,
        processes,
        changing,
        names,
    };
    parts_write(
        minute,
        (&mut OpenFileWriter::new(), &mut Second::new()),
        |_| Ok(Vec::new()),
        |open, part, _| {
            let name = format!(
                "{:02}-{:02}Z-{}-{part}.open",
                NEWEST_HOUR % 24,
                NEWEST_MINUTES,
                "ab".repeat(16)
            );
            uncached_write(&directory.join(name), &open)
        },
    )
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

/// Writes `bytes` to a new file private to the user, as a recording's files are, through a
/// descriptor that bypasses the buffer cache, so a later read finds them on the disk rather than
/// in memory.
fn uncached_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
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

/// The minute files of wall minute `wall_minute` of a Mac running `processes` processes, of
/// which `changing` percent change each second, one a part, sealed from its open files as the
/// recording process would.
fn minute_bytes(
    wall_minute: u64,
    processes: u64,
    changing: u64,
    names: &[String],
) -> io::Result<Vec<Vec<u8>>> {
    let minute = GeneratedMinute {
        ticks: wall_minute * 60..wall_minute * 60 + 60,
        first_part: 0,
        peak: None,
        processes,
        changing,
        names,
    };
    minute_sealed(minute, wall_minute * 60)
}

fn minute_sealed(minute: GeneratedMinute<'_>, stamp: u64) -> io::Result<Vec<Vec<u8>>> {
    let mut parts = Vec::new();
    let mut reader = OpenFileReader::new();
    let mut encoder = MinuteEncoder::new();
    parts_write(
        minute,
        (&mut OpenFileWriter::new(), &mut Second::new()),
        |_| Ok(Vec::new()),
        |open, _, seconds| {
            let mut file = DecodedFile::new();
            let recovered = reader.read(open.as_slice(), &mut file);
            read_back_whole(recovered, file.seconds.len(), seconds)?;
            let mut sealed = Vec::new();
            encoder.encode(&file, stamp, &mut sealed)?;
            parts.push(sealed);
            Ok(())
        },
    )?;
    Ok(parts)
}

/// Consecutive ticks of a single wall minute. The ranked replay numbers its parts across
/// the whole run and names the exact tick at which to inject the peak.
struct GeneratedMinute<'names> {
    ticks: Range<u64>,
    first_part: u32,
    peak: Option<u64>,
    processes: u64,
    changing: u64,
    names: &'names [String],
}

/// Appends `minute` through `writer` as the recording process does, opening the next part with
/// `part_open` where a second would pass a file's bounds, and handing each part, its number and
/// the seconds it holds to `part_close` once its last second is in.
fn parts_write<Sink: Write>(
    minute: GeneratedMinute<'_>,
    (writer, second): (&mut OpenFileWriter, &mut Second),
    mut part_open: impl FnMut(u32) -> io::Result<Sink>,
    mut part_close: impl FnMut(Sink, u32, usize) -> io::Result<()>,
) -> io::Result<()> {
    assert!(!minute.ticks.is_empty());
    let wall_minute = minute.ticks.start / 60;
    assert_eq!((minute.ticks.end - 1) / 60, wall_minute);
    let facts = facts_m5_pro()?;
    let header = |part| OpenHeader {
        run: [0xAB; 16],
        part,
        wall_minute,
        boot: 1,
        retention_offset_ns: 0,
        facts: &facts,
    };
    let programs = |entry: u32| Program {
        executable_name: minute.names[usize::try_from(entry).unwrap_or(0)].as_bytes(),
        app_path: entry
            .is_multiple_of(3)
            .then_some(b"/Applications/Generated.app".as_slice()),
    };

    let mut part = minute.first_part;
    let mut sink = part_open(part)?;
    writer.begin(&header(part), &mut sink)?;
    let mut seconds = 0;
    for tick in minute.ticks {
        second_fill(second, tick, minute.processes, minute.changing);
        if let Some(peak) = minute.peak {
            ranked::probe(second, peak);
        }
        if let Appended::NewPartNeeded = writer.append(second, programs, &mut sink)? {
            part_close(sink, part, seconds)?;
            part += 1;
            sink = part_open(part)?;
            writer.begin(&header(part), &mut sink)?;
            seconds = 0;
            // A file with no second yet takes any second.
            let appended = writer.append(second, programs, &mut sink)?;
            assert!(matches!(appended, Appended::Written));
        }
        seconds += 1;
    }
    part_close(sink, part, seconds)
}

/// Refuses a read of an open file of the bench's minute that failed, stopped at a record, or
/// found other than the `written` seconds the bench appended to it, as `seconds` counts them, so
/// no figure is of a shorter part.
fn read_back_whole(recovered: Recovered, seconds: usize, written: usize) -> io::Result<()> {
    if let Some(kind) = recovered.unreadable {
        return Err(kind.into());
    }
    if recovered.stopped_early || seconds != written {
        return Err(io::Error::other(
            "the open file did not read back as the seconds written",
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
/// process does, each minute in as many parts as its rows take, through one writer, reader and
/// encoder, to files in `directory`, and prints the parts and the time a minute's seals took. The
/// files are removed after.
fn seal(directory: &Path, processes: u64, changing: u64, minutes: u64) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let names: Vec<String> = (0..processes)
        .map(|program| format!("generated-tool-{program}"))
        .collect();
    let mut writer = OpenFileWriter::new();
    let mut reader = OpenFileReader::new();
    let mut tables = OpenTables::new();
    let mut encoder = MinuteEncoder::new();
    let mut second = Second::new();
    let open_path = directory.join("open");
    let sealed_path = directory.join("sealed.minute");
    let mut seal_ms = 0.0;
    let mut parts = 0_u64;
    for minute in 0..minutes {
        let wall_minute = NEWEST_HOUR * 60 + minute;
        let generated = GeneratedMinute {
            ticks: wall_minute * 60..wall_minute * 60 + 60,
            first_part: 0,
            peak: None,
            processes,
            changing,
            names: &names,
        };
        parts_write(
            generated,
            (&mut writer, &mut second),
            |_| Ok(io::BufWriter::new(File::create(&open_path)?)),
            |mut open, _, seconds| {
                open.flush()?;
                drop(open);
                let started = Instant::now();
                let source = File::open(&open_path)?;
                let recovered = reader.read_tables(&source, &mut tables);
                read_back_whole(recovered, tables.ticks.len(), seconds)?;
                let mut sealed = File::create(&sealed_path)?;
                encoder.encode_open(
                    &tables,
                    &mut reader,
                    &source,
                    wall_minute * 60,
                    &mut sealed,
                )?;
                seal_ms += started.elapsed().as_secs_f64() * 1_000.0;
                parts += 1;
                fs::remove_file(&open_path)?;
                fs::remove_file(&sealed_path)
            },
        )?;
    }
    let minutes_count = f64::from(u32::try_from(minutes).unwrap_or(u32::MAX));
    writeln!(
        io::stdout(),
        "processes {processes} changing {changing}%: {minutes} minutes in {parts} parts, \
         a minute's seals {:.0} ms",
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

/// A Mac17,8's whole-Mac readings, each reading its collector writes: 18 CPUs' ticks, 42
/// interfaces' counters, each core's time in each of its frequency states, labeled with the
/// state's clock, 15 GPU states, memory, power, temperatures, fans, load, one disk, open files,
/// GPU driver statistics, and the collector's own counts, CPU time and footprint. Each tick
/// also carries the latest battery reading while it is fresh.
fn machine_fill(second: &mut Second, tick: u64) {
    let random = mixed(tick);
    machine_fill_cpus(second, random);
    machine_fill_interfaces(second, random);
    machine_fill_cores(second, random);
    for state in 0..15 {
        machine_push(second, (50, state), signed(u64::from(state) * 1_000));
    }
    for reading in 10..29 {
        machine_push(
            second,
            (reading, 0),
            signed(48 << 30) - signed(random % 1_000_000),
        );
    }
    for reading in [2, 3, 4, 5] {
        let watts = 12.5 + f64::from(converted::<_, u32>(random % 100)) / 10.0;
        machine_push(second, (reading, 0), f64::to_bits(watts).cast_signed());
    }
    machine_push(second, (55, 0), f64::to_bits(1_800.0).cast_signed());
    machine_push(second, (55, 1), f64::to_bits(1_750.0).cast_signed());
    for reading in [90, 91, 92] {
        machine_push(second, (reading, 0), f64::to_bits(3.5).cast_signed());
    }
    machine_push(second, (1, 0), signed(random % 400_000_000));
    machine_fill_disk(second, random);
    for (name, value) in [
        ("open_files", 8_000 + signed(random % 1_000)),
        ("open_files_limit", 368_640),
        ("thermal_pressure", 0),
        ("gpu_memory_in_use_bytes", 500 << 20),
        ("gpu_memory_allocated_bytes", 3 << 30),
        ("gpu_device_percent", signed(random % 101)),
        ("gpu_renderer_percent", signed(random % 87)),
        ("gpu_tiler_percent", signed(random % 43)),
        ("gpu_recovery_count", 0),
        ("gpu_last_recovery_time", 0),
        ("gpu_driver_in_use_bytes", 0),
        ("gpu_allocated_pb_size", 134_217_728),
        ("gpu_split_scene_count", 0),
        ("gpu_tiled_scene_bytes", signed(random % 97) * 16_384),
        ("processes_refused", 0),
        ("processes_gone", 0),
        ("dropped_starts", 0),
        ("dropped_execs", 0),
        ("dropped_exits", 0),
        ("machine_values_left_out", 0),
        ("process_rows_left_out", 0),
        ("coalition_rows_left_out", 0),
        ("recording_cpu_ns", 4_000_000 + signed(random % 2_000_000)),
        ("recording_footprint_bytes", 60 << 20),
    ] {
        machine_push(second, (code(name), 0), value);
    }
    machine_fill_battery(second);
}

/// Each of the 18 CPUs' ticks, of which a random share are busy.
fn machine_fill_cpus(second: &mut Second, random: u64) {
    for cpu in 0..18 {
        let busy = signed((random >> cpu) % 60);
        machine_push(second, (30, cpu), busy);
        machine_push(second, (31, cpu), busy / 3);
        machine_push(second, (32, cpu), 0);
        machine_push(second, (33, cpu), 100 - busy);
    }
}

/// Each of 42 interfaces' counters and its index and name, of which the first 3 carry traffic.
fn machine_fill_interfaces(second: &mut Second, random: u64) {
    for interface in 0..42 {
        let active = interface < 3;
        label_push(
            second,
            (code("interface_received_bytes"), interface),
            u64::from(interface) + 2,
            format!("en{interface}").as_bytes(),
        );
        for reading in 40..47 {
            let value = if active {
                signed((random >> reading) % 90_000)
            } else {
                0
            };
            machine_push(second, (reading, interface), value);
        }
    }
    machine_push(second, (code("interfaces_left_out"), 0), 0);
}

/// Each core's time in each of its frequency states, labeled with the state's clock: cores 0 to 11
/// are Performance cores and 12 to 17 Super cores, as an M5 Pro numbers them, and each spends the
/// second in one random state.
fn machine_fill_cores(second: &mut Second, random: u64) {
    for core in 0..18 {
        let clocks_khz: &[u64] = if core < 12 {
            &PERFORMANCE_CLOCKS_KHZ
        } else {
            &SUPER_CLOCKS_KHZ
        };
        let active = random % converted::<_, u64>(clocks_khz.len());
        for (state, &clock_khz) in (0..).zip(clocks_khz) {
            let series = (
                code("core_state_active_ns"),
                core * CORE_STATE_STRIDE + state,
            );
            label_push(second, series, clock_khz, b"");
            let value = if u64::from(state) == active {
                400_000_000
            } else {
                0
            };
            machine_push(second, series, value);
        }
    }
}

/// The battery's readings, on AC power and not charging.
fn machine_fill_battery(second: &mut Second) {
    for (name, value) in [
        ("battery_charge_current", 2_900),
        ("battery_charge_maximum", 6_000),
        ("battery_full_charge_capacity", 6_100),
        ("battery_design_capacity", 6_250),
        ("battery_cycle_count", 120),
        ("battery_charging", 0),
        ("battery_external_power", 1),
        ("battery_voltage_mv", 12_600),
        ("battery_current_ma", 0),
        ("battery_adapter_watts", 140),
    ] {
        machine_push(second, (code(name), 0), value);
    }
}

/// The clocks of a Performance core's frequency states and a Super core's, as an M5 Pro's
/// collector labels them.
const PERFORMANCE_CLOCKS_KHZ: [u64; 15] = [
    1_344_000, 1_644_000, 1_992_000, 2_304_000, 2_652_000, 2_964_000, 3_240_000, 3_504_000,
    3_696_000, 3_876_000, 4_044_000, 4_176_000, 4_284_000, 4_308_000, 4_380_000,
];
const SUPER_CLOCKS_KHZ: [u64; 20] = [
    1_308_000, 1_620_000, 1_980_000, 2_292_000, 2_580_000, 2_880_000, 3_180_000, 3_432_000,
    3_648_000, 3_828_000, 3_984_000, 4_104_000, 4_188_000, 4_236_000, 4_284_000, 4_308_000,
    4_332_000, 4_428_000, 4_512_000, 4_608_000,
];

/// The readings and labels of the internal disk, which reads and writes a little each second.
fn machine_fill_disk(second: &mut Second, random: u64) {
    label_push(second, (code("disk_read_bytes"), 0), 1, b"APPLE SSD");
    label_push(second, (code("disk_written_bytes"), 0), 2, b"");
    let reads = signed(random % 100 + 1);
    let writes = signed((random >> 9) % 300 + 1);
    for (name, value) in [
        ("disk_read_bytes", reads * 4_096),
        ("disk_written_bytes", writes * 4_096),
        ("disk_reads", reads),
        ("disk_writes", writes),
        ("disk_read_ns", reads * 60_000),
        ("disk_write_ns", writes * 40_000),
        ("disk_read_errors", 0),
        ("disk_write_errors", 0),
        ("disk_failed", 0),
    ] {
        machine_push(second, (code(name), 0), value);
    }
    machine_push(
        second,
        (code("disks_scan_state"), 0),
        signed(DisksScan::Complete.value()),
    );
    machine_push(second, (code("disks_left_out"), 0), 0);
}

fn machine_push(second: &mut Second, (reading, instance): (u16, u32), value: i64) {
    second.machine.push(MachineValue {
        series: Series { reading, instance },
        value,
    });
}

fn label_push(second: &mut Second, (reading, instance): (u16, u32), number: u64, text: &[u8]) {
    let start: u32 = converted(second.label_text.len());
    second.label_text.extend_from_slice(text);
    let end: u32 = converted(second.label_text.len());
    second.labels.push(Label {
        series: Series { reading, instance },
        number,
        text: start..end,
    });
}

/// The facts of the Mac the generated seconds stand for, an M5 Pro whose 6 Super and 12
/// Performance CPUs are the 18 CPUs `machine_fill` reads.
fn facts_m5_pro() -> io::Result<Vec<u8>> {
    let facts = Facts {
        model: Some(b"Mac17,8"),
        chip: Some(b"Apple M5 Pro"),
        levels: Some([
            facts::Level {
                name: b"Super",
                logical_cpus: 6,
            },
            facts::Level {
                name: b"Performance",
                logical_cpus: 12,
            },
        ]),
        ..Facts::default()
    };
    let mut encoded = vec![0; FACTS_BYTES_MAX];
    let length = facts_encode(&facts, &mut encoded).map_err(invalid)?;
    encoded.truncate(length);
    Ok(encoded)
}

/// The error of a generated file that does not read back as one.
fn invalid<E>(_: E) -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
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
    /// Whether a read at the second level takes each App's seconds from its groups' seconds the
    /// seal wrote rather than from every process row.
    app_seconds: bool,
}

/// Reads a chart of `range_seconds` ending `ago_days` days back, drawn over `pixels` pixels, at
/// the level the format's rule picks: a window of minute files at the second or ten-second level,
/// and a range of day and hour files ending now at a coarser one.
fn read(
    directory: &Path,
    (range_seconds, ago_days, pixels): (u64, u64, u32),
    run: Run,
) -> io::Result<()> {
    // A range days back starts after the first wall second.
    let ago = ago_days
        .checked_mul(86_400)
        .filter(|ago| {
            ago.checked_add(range_seconds)
                .is_some_and(|back| back <= NOW_MINUTE * 60)
        })
        .ok_or_else(usage)?;
    let level = level_for(range_seconds, pixels);
    // The lines' range ends now with the open file's minute, which the Apps' reads take whole,
    // and days back with the window's minute files, as no open file holds a minute there.
    let lines_to = match ago {
        0 => (NOW_MINUTE + 1) * 60,
        _ => NOW_MINUTE * 60 - ago,
    };
    let lines = (lines_to - range_seconds..lines_to, pixels);
    if level <= Level::TenSeconds {
        let to = NOW_MINUTE * 60 - ago;
        return window_read(directory, (to - range_seconds, to, level), &lines, run);
    }
    if ago_days > 0 {
        return Err(io::Error::other(
            "--ago-days reads a window of minute files, at the second or ten-second level",
        ));
    }
    periods_read(directory, (range_seconds, level), &lines, run)
}

/// Reads a range of `range_seconds` ending now at `level`, a coarser one than ten seconds,
/// `run.runs` times: the Overview's lines of `lines`, the seconds and the plot's pixels, through
/// the crate's reader, then the Apps from the range's day and hour files and the current hour's
/// minute and open files.
fn periods_read(
    directory: &Path,
    (range_seconds, level): (u64, Level),
    lines: &(Range<u64>, u32),
    run: Run,
) -> io::Result<()> {
    let mut runs = ReadRuns::default();
    for _run in 0..run.runs {
        runs.add(&periods_read_once(
            directory,
            (range_seconds, level),
            lines,
            run,
        )?);
    }

    let ReadRuns {
        phases_ms,
        phase_reads,
        mut times,
        files,
        values,
    } = runs;
    report(
        (level, files, range_seconds, run),
        (&phases_ms, &phase_reads),
        &mut times,
        (run.runs, values),
    )
}

/// One run of `periods_read`, whose phases are the lines, the listing, the day and hour
/// rankings, the current hour's summaries and open file, and the drawn Apps' frames.
fn periods_read_once(
    directory: &Path,
    (range_seconds, level): (u64, Level),
    (lines, pixels): &(Range<u64>, u32),
    run: Run,
) -> io::Result<ReadRun<5>> {
    let started = Instant::now();
    let read = lines_read(&directory.join("recording"), lines.clone(), *pixels)?;
    let lines_elapsed = started.elapsed().as_secs_f64();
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
    gathered.values += shared(&mut periods, run.threads, |periods| {
        periods
            .iter_mut()
            .filter_map(|(file, period)| Some(period_frames(file, period.as_mut()?, &drawn)))
            .sum::<usize>()
    })
    .into_iter()
    .sum::<usize>();
    let whole = started.elapsed().as_secs_f64();
    let reads_whole = reads_counted();

    if gathered.decoded != plan.files() {
        return Err(io::Error::other(format!(
            "{} of {} files decoded",
            gathered.decoded,
            plan.files()
        )));
    }
    Ok(ReadRun {
        phases_ms: [
            (0.0, lines_elapsed),
            (lines_elapsed, listed),
            (listed, ranked),
            (ranked, summarized),
            (summarized, whole),
        ]
        .map(|(from, to)| (to - from) * 1_000.0),
        phase_reads: [
            (reads_started, reads_started),
            (reads_started, reads_started),
            (reads_started, reads_ranked),
            (reads_ranked, reads_summarized),
            (reads_summarized, reads_whole),
        ]
        .map(|(from, to)| [to[0] - from[0], to[1] - from[1]]),
        whole_ms: whole * 1_000.0,
        files: [
            read.files,
            u64::try_from(plan.files()).map_err(io::Error::other)?,
        ],
        values: read.values + gathered.values,
    })
}

/// Reads a chart's window `from..to` at `level`, the second or ten seconds, `run.runs` times: the
/// Overview's lines of `lines`, the seconds and the plot's pixels, through the crate's reader, then
/// the Apps from the minute files of the minutes the window covers, and the open files where it
/// ends now. This is the retrieval a chart of the newest 15 minutes or hour, or of one held two
/// weeks back, does, and the recording process takes no part in it.
fn window_read(
    directory: &Path,
    (from, to, level): (u64, u64, Level),
    lines: &(Range<u64>, u32),
    run: Run,
) -> io::Result<()> {
    assert!(level <= Level::TenSeconds, "a window reads minute files");
    assert!(from < to);
    let mut runs = ReadRuns::default();
    let mut apps = 0;
    let mut totals = [0_i64; 4];
    for _run in 0..run.runs {
        let (read, gathered) = window_read_once(directory, (from, to, level), lines, run)?;
        runs.add(&read);
        apps = gathered.sums.len();
        totals = gathered.sums.values().fold([0; 4], |mut totals, sums| {
            for (total, sum) in totals.iter_mut().zip(sums) {
                *total += sum;
            }
            totals
        });
    }

    let ReadRuns {
        phases_ms,
        phase_reads,
        mut times,
        files,
        values,
    } = runs;
    let runs_count = f64::from(u32::try_from(run.runs).map_err(io::Error::other)?);
    // Each mean floors to a whole read or byte.
    let [reads_count, read_bytes] = phase_reads[2].map(|sum| sum / run.runs.max(1));
    writeln!(
        io::stdout(),
        "level {level:?}, lines {} files, Apps {} files; mean ms: lines {:.1}, listing {:.1}, \
         minute and open files {:.1} ({reads_count} reads {:.0} KB); {apps} Apps, sums {totals:?}",
        files[0],
        files[1],
        phases_ms[0] / runs_count,
        phases_ms[1] / runs_count,
        phases_ms[2] / runs_count,
        f64::from(u32::try_from(read_bytes / 1_000).map_err(io::Error::other)?)
    )?;
    percentiles_write((to - from, run), &mut times, (run.runs, values))
}

/// One run of `window_read`, whose phases are the lines, the listing, and the minute and open
/// files, with the Apps it gathered.
fn window_read_once(
    directory: &Path,
    (from, to, level): (u64, u64, Level),
    (lines, pixels): &(Range<u64>, u32),
    run: Run,
) -> io::Result<(ReadRun<3>, Gathered)> {
    let started = Instant::now();
    let read = lines_read(&directory.join("recording"), lines.clone(), *pixels)?;
    let lines_elapsed = started.elapsed().as_secs_f64();
    let reads_started = reads_counted();
    let mut paths = window_plan(directory, from, to)?;
    let listed = started.elapsed().as_secs_f64();
    let gathered = window_files_read(&mut paths, level, run)?;
    let whole = started.elapsed().as_secs_f64();
    let reads_whole = reads_counted();

    if gathered.decoded != paths.len() {
        return Err(io::Error::other(format!(
            "{} of {} files decoded",
            gathered.decoded,
            paths.len()
        )));
    }
    let run = ReadRun {
        phases_ms: [
            (0.0, lines_elapsed),
            (lines_elapsed, listed),
            (listed, whole),
        ]
        .map(|(from, to)| (to - from) * 1_000.0),
        phase_reads: [
            [0, 0],
            [0, 0],
            [
                reads_whole[0] - reads_started[0],
                reads_whole[1] - reads_started[1],
            ],
        ],
        whole_ms: whole * 1_000.0,
        files: [
            read.files,
            u64::try_from(paths.len()).map_err(io::Error::other)?,
        ],
        values: read.values + gathered.values,
    };
    Ok((run, gathered))
}

/// One run of a read: each phase's milliseconds and its reads and bytes, the whole run's
/// milliseconds, the files its lines and its Apps read, and the values it drew, which keep the
/// timing from being optimized away.
struct ReadRun<const PHASES: usize> {
    phases_ms: [f64; PHASES],
    phase_reads: [[u64; 2]; PHASES],
    whole_ms: f64,
    files: [u64; 2],
    values: usize,
}

/// The runs of a read so far: each phase's milliseconds and its reads and bytes summed over the
/// runs, each run's milliseconds, the files of the last run, and the values of every run.
struct ReadRuns<const PHASES: usize> {
    phases_ms: [f64; PHASES],
    phase_reads: [[u64; 2]; PHASES],
    times: Vec<f64>,
    files: [u64; 2],
    values: usize,
}

impl<const PHASES: usize> Default for ReadRuns<PHASES> {
    fn default() -> Self {
        Self {
            phases_ms: [0.0; PHASES],
            phase_reads: [[0; 2]; PHASES],
            times: Vec::new(),
            files: [0; 2],
            values: 0,
        }
    }
}

impl<const PHASES: usize> ReadRuns<PHASES> {
    fn add(&mut self, run: &ReadRun<PHASES>) {
        for (sum, phase_ms) in self.phases_ms.iter_mut().zip(run.phases_ms) {
            *sum += phase_ms;
        }
        for (sums, reads) in self.phase_reads.iter_mut().zip(run.phase_reads) {
            for (sum, read) in sums.iter_mut().zip(reads) {
                *sum += read;
            }
        }
        self.times.push(run.whole_ms);
        self.files = run.files;
        self.values += run.values;
    }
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
        for (path, open) in paths.iter() {
            let file = opened(path, run.cold)?;
            let name = file_name(path);
            if *open {
                let read = open_replayed(&file, name, &mut replay);
                gathered.values += read;
                gathered.decoded += usize::from(read > 0);
            } else if level == Level::Second && run.app_seconds {
                let read = minute_app_seconds_read(&file, name, &mut gathered);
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

/// Reads a minute file whole, once its header matches its name, sums each App's readings under the
/// Overview's measures in each of its seconds, and adds each App's sums over the minute, which
/// rank the Apps. Returns whether every part passed its checks.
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
        let (Ok(start), Ok(end)) = (
            usize::try_from(entry.coalitions.start),
            usize::try_from(entry.coalitions.end),
        ) else {
            return false;
        };
        let Some(rows) = decoded.coalition_rows.get(start..end) else {
            return false;
        };
        if !coalitions_sum(rows, &grouping.coalition_app, (second, seconds), sums) {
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

/// Adds each of one second's coalition `rows` as `seconds_sum` adds its processes, leaving out a
/// coalition whose totals count for no App.
fn coalitions_sum(
    rows: &[DecodedCoalition],
    coalition_app: &[Option<u32>],
    (second, seconds): (usize, usize),
    sums: &mut [[i64; 4]],
) -> bool {
    assert!(second < seconds);
    for row in rows {
        let Some(&app) = usize::try_from(row.coalition)
            .ok()
            .and_then(|coalition| coalition_app.get(coalition))
        else {
            return false;
        };
        let Some(app) = app else {
            continue;
        };
        let Some(cell) = usize::try_from(app)
            .ok()
            .and_then(|app| sums.get_mut(app * seconds + second))
        else {
            return false;
        };
        for (slot, measure) in OVERVIEW_MEASURES.into_iter().enumerate() {
            for &reading in MEASURES[measure].coalition_readings {
                if row.usage.has(reading) {
                    cell[slot] += row.usage.values[reading];
                }
            }
        }
    }
    true
}

/// Reads a minute's Apps at the second level as a chart of its newest sixteen minutes does: the
/// minute file's header, App and group tables, seconds and each process group's seconds under the
/// Overview's measures, loaded together. Adds each App's sums over the minute, its groups' sums,
/// which rank the Apps. Returns whether every part passed its checks and the file held each
/// group's seconds.
fn minute_app_seconds_read(
    file: &Counted,
    name: Option<FileName>,
    gathered: &mut Gathered,
) -> bool {
    let Ok(mut minute) = MinuteFile::read(file) else {
        return false;
    };
    if name.is_none_or(|name| name.minute_check(minute.header()).is_err()) {
        return false;
    }
    let mut wanted = vec![minute_ids::APPS, minute_ids::GROUPS, minute_ids::SECONDS];
    wanted.extend(OVERVIEW_MEASURES.map(minute_ids::group_seconds));
    if minute.load(file, &wanted).is_err() {
        return false;
    }
    let Ok(apps) = minute.apps(file) else {
        return false;
    };
    let Ok(groups) = minute.groups(file, apps.len()) else {
        return false;
    };
    let Ok((_, bytes)) = minute.column(file, minute_ids::SECONDS) else {
        return false;
    };
    let mut cursor = Cursor::new(bytes);
    while !cursor.is_empty() {
        if cursor.unsigned().is_err() {
            return false;
        }
        gathered.values += 1;
    }
    let Ok(group_app) = groups
        .iter()
        .map(|&(app, _)| usize::try_from(app))
        .collect::<Result<Vec<usize>, _>>()
    else {
        return false;
    };
    let mut sums = vec![[0_i64; 4]; apps.len()];
    for (slot, measure) in OVERVIEW_MEASURES.into_iter().enumerate() {
        let each = |group: usize, _second: usize, one: AppSecond| {
            sums[group_app[group]][slot] += one.known_sum;
            gathered.values += 1;
        };
        if minute
            .group_seconds_rows(file, measure, groups.len(), 0..groups.len(), each)
            .is_err()
        {
            return false;
        }
    }
    for (key, sums) in apps.into_iter().zip(sums) {
        let totals = gathered.sums.entry(key).or_insert([0; 4]);
        for (total, sum) in totals.iter_mut().zip(sums) {
            *total += sum;
        }
    }
    true
}

/// What a read of the Overview's lines took: the files the reader opened, and the values of its
/// points, which keep the timing from being optimized away.
struct LinesRead {
    files: u64,
    values: usize,
}

/// Reads the Overview's lines of wall seconds `seconds` of the recording at `recording`, for
/// plots `pixels` wide, through the crate's reader, as a chart does. A reader made for the read
/// keeps no sealed minute of an earlier run. A gap fails the read, since a refused file reads
/// less, and a run that drew one would report a faster time.
fn lines_read(recording: &Path, seconds: Range<u64>, pixels: u32) -> io::Result<LinesRead> {
    let mut reader = Reader::new();
    let mut points = Points::new(&OVERVIEW_LINES);
    reader
        .read(recording, seconds, pixels, &mut points)
        .map_err(|error| io::Error::other(format!("the lines' read failed: {error:?}")))?;
    if let Some(gap) = points.gaps().first() {
        return Err(io::Error::other(format!(
            "the lines' read drew {} gaps, the first {gap:?}",
            points.gaps().len()
        )));
    }
    let values = (0..points.count())
        .map(|index| {
            OVERVIEW_LINES
                .iter()
                .filter(|&&line| points.value(index, line).is_some())
                .count()
        })
        .sum();
    Ok(LinesRead {
        files: reader.files_read(),
        values,
    })
}

/// Reads the Overview's lines of wall seconds `seconds` of the recording at `recording` for plots
/// `pixels` wide, `run.runs` times, each run on `run.threads` threads, each reading its share of
/// the range (`lines_shares`) with a reader of its own. Every run must read the values one reader
/// reads of the whole range, so a share that drew less or more fails the run.
fn lines(recording: &Path, (seconds, pixels): (Range<u64>, u32), run: Run) -> io::Result<()> {
    let level = level_for(seconds.end - seconds.start, pixels);
    let mut shares = Vec::new();
    for share in lines_shares(&seconds, level, run.threads) {
        let share_pixels = lines_share_pixels(&share, level)?;
        shares.push((share, share_pixels));
    }
    let whole = lines_read(recording, seconds.clone(), pixels)?;
    let mut times = Vec::new();
    let mut files = 0;
    for _run in 0..run.runs {
        let copy = if run.cold {
            Some(lines_recording_copied(recording, &seconds)?)
        } else {
            None
        };
        let read_from = copy.as_ref().map_or(recording, ColdCopy::path);
        let started = Instant::now();
        let reads = shared(&mut shares, run.threads, |shares| {
            shares
                .iter()
                .map(|(share, share_pixels)| lines_read(read_from, share.clone(), *share_pixels))
                .collect::<Vec<_>>()
        });
        let elapsed = started.elapsed().as_secs_f64();
        if let Some(copy) = copy {
            copy.removed()?;
        }
        let mut values = 0;
        files = 0;
        for read in reads.into_iter().flatten() {
            let read = read?;
            values += read.values;
            files += read.files;
        }
        if values != whole.values {
            return Err(io::Error::other(format!(
                "{} shares read {values} values where one reader read {}",
                shares.len(),
                whole.values
            )));
        }
        times.push(elapsed * 1_000.0);
    }
    writeln!(
        io::stdout(),
        "level {level:?}, {} shares, {files} files, {} values a run",
        shares.len(),
        whole.values
    )?;
    let values = whole.values * usize::try_from(run.runs).map_err(io::Error::other)?;
    percentiles_write(
        (seconds.end - seconds.start, run),
        &mut times,
        (run.runs, values),
    )
}

/// The widest plot whose read of `share` takes `level`, which a thread reading a share of a range
/// passes, so it reads at the level of the whole range.
fn lines_share_pixels(share: &Range<u64>, level: Level) -> io::Result<u32> {
    let seconds = share.end - share.start;
    // Floors, so each pixel holds at least one whole span and the read takes this level.
    let widest = (seconds / level.span_seconds()).clamp(1, u64::from(PLOT_PIXELS_MAX));
    let pixels = u32::try_from(widest).map_err(io::Error::other)?;
    if level_for(seconds, pixels) != level {
        return Err(io::Error::other(format!(
            "a share of {seconds} s reads at {:?}, not {level:?}",
            level_for(seconds, pixels)
        )));
    }
    Ok(pixels)
}

/// A copy of a recording a cold run reads, removed when dropped.
struct ColdCopy(Option<PathBuf>);

impl ColdCopy {
    fn path(&self) -> &Path {
        let Some(path) = &self.0 else {
            unreachable!("a copy is removed only as it is consumed or dropped");
        };
        path
    }

    /// Removes the copy, failing where it cannot.
    fn removed(mut self) -> io::Result<()> {
        let Some(path) = self.0.take() else {
            unreachable!("a copy is removed only as it is consumed or dropped");
        };
        fs::remove_dir_all(path)
    }
}

impl Drop for ColdCopy {
    fn drop(&mut self) {
        if let Some(path) = self.0.take()
            && let Err(error) = fs::remove_dir_all(&path)
        {
            eprintln!("the cold copy {} was not removed: {error}", path.display());
        }
    }
}

/// A copy of the recording at `recording` made beside it, under its name and `.cold`, of the files
/// a read of wall seconds `seconds` may take: its clock and period, its open files, and the files
/// of the days `seconds` reaches. Each file is written past the page cache, so a read of the copy
/// finds it on the disk, and the copy is private to the user, as the recording is. Fails where
/// the copy's path already exists, so it never writes into a directory it did not make, and a
/// copy that fails part way is removed.
fn lines_recording_copied(recording: &Path, seconds: &Range<u64>) -> io::Result<ColdCopy> {
    let (Some(parent), Some(name)) = (recording.parent(), recording.file_name()) else {
        return Err(io::Error::other("a recording's path names its directory"));
    };
    let mut copy_name = name.to_owned();
    copy_name.push(".cold");
    let path = parent.join(copy_name);
    DirBuilder::new().mode(0o700).create(&path)?;
    let copy = ColdCopy(Some(path));
    for name in ["clock", "period"] {
        let from = recording.join(name);
        match fs::symlink_metadata(&from) {
            Ok(metadata) if metadata.is_file() => {
                uncached_write(&copy.path().join(name), &fs::read(&from)?)?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    // Both divisions floor, to the day each of the first and the last second lies in.
    let days = (seconds.start / 86_400..=(seconds.end - 1) / 86_400).map(date);
    for directory in std::iter::once("open".to_owned()).chain(days) {
        let listing = match fs::read_dir(recording.join(&directory)) {
            Ok(listing) => listing,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let target = copy.path().join(&directory);
        DirBuilder::new().mode(0o700).create(&target)?;
        let mut files = Vec::new();
        for entry in listing {
            let entry = entry?;
            let name = entry
                .file_name()
                .to_str()
                .and_then(|name| name_parse(&directory, name).ok());
            if let Some(name) = name
                && entry.file_type()?.is_file()
            {
                files.push((name, entry.path()));
            }
        }
        // An hour or day file names its minute files' inodes, so it follows them into the copy.
        files.sort_by_key(|(name, _)| matches!(name, FileName::Hour { .. } | FileName::Day { .. }));
        for (name, path) in &files {
            let bytes = lines_recording_copied_bytes(copy.path(), name, fs::read(path)?)?;
            let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            uncached_write(&target.join(name), &bytes)?;
        }
    }
    Ok(copy)
}

/// The bytes a copy at `copy` holds of the file `name`, whose bytes are `bytes`: of an hour or
/// day file, with the inodes the copies of its minute files have, and of any other its own. An
/// hour or day file that fails its checks stays as it is, since a reader refuses it in the
/// recording and in the copy alike.
fn lines_recording_copied_bytes(
    copy: &Path,
    name: &FileName,
    bytes: Vec<u8>,
) -> io::Result<Vec<u8>> {
    let period = match *name {
        FileName::Hour { wall_hour, .. } => (Period::Hour, wall_hour),
        FileName::Day { wall_day, .. } => (Period::Day, wall_day),
        FileName::Minute { .. } | FileName::Open { .. } => return Ok(bytes),
    };
    let copied = placed(&bytes, period, |minute| {
        match fs::symlink_metadata(copy.join(minute)) {
            Ok(metadata) => Ok(Some(metadata.ino())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    });
    match copied {
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(bytes),
        copied => copied,
    }
}

/// The shares of wall seconds `seconds` that `threads` threads reading at `level` each take, in
/// order and together the whole range: about equal, each meeting the next at a bound of the files
/// `level` reads, a minute for the second level, an hour for the ten-second and minute levels and
/// a day above (read/plan.rs), so each file is read by one thread, and each at least one of the
/// level's spans long, so a thread reads it at that level. A range of fewer such files than
/// `threads` takes one share a file.
fn lines_shares(seconds: &Range<u64>, level: Level, threads: usize) -> Vec<Range<u64>> {
    assert!(seconds.start < seconds.end);
    assert!(threads > 0);
    let file_seconds = match level {
        Level::Second => 60,
        Level::TenSeconds | Level::Minute => 3_600,
        Level::TenMinutes | Level::Hour => 86_400,
    };
    let length = seconds.end - seconds.start;
    let threads: u64 = converted(threads);
    let mut starts = vec![seconds.start];
    for thread in 1..threads {
        // Both divisions floor, so a share starts at the bound before its equal share's start.
        let start = (seconds.start + length * thread / threads) / file_seconds * file_seconds;
        let spanned = |from: u64, to: u64| to >= from + level.span_seconds();
        if spanned(starts[starts.len() - 1], start) && spanned(start, seconds.end) {
            starts.push(start);
        }
    }
    let mut ends = starts[1..].to_vec();
    ends.push(seconds.end);
    starts
        .into_iter()
        .zip(ends)
        .map(|(start, end)| start..end)
        .collect()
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

/// Prints a read's mean phases and its percentiles: the files the lines' read opened and those
/// the Apps' reads took, then each phase's time and the reads of the Apps' phases.
fn report(
    (level, files, range_seconds, run): (Level, [u64; 2], u64, Run),
    (phases, phase_reads): (&[f64; 5], &[[u64; 2]; 5]),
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
        "level {level:?}, lines {} files, Apps {} files; mean ms: lines {:.1}, listing {:.1}, \
         day and hour rankings {:.1} ({}), current hour's summaries and open file {:.1} ({}), \
         drawn Apps' frames {:.1} ({})",
        files[0],
        files[1],
        phases[0] / runs_count,
        phases[1] / runs_count,
        phases[2] / runs_count,
        reads(2),
        phases[3] / runs_count,
        reads(3),
        phases[4] / runs_count,
        reads(4)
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
/// name: its App table and the four measures' rankings, loaded together, and adds each App's
/// sums.
fn period_ranks(
    file: &Counted,
    (period, level, name): (Period, Level, Option<FileName>),
    gathered: &mut Gathered,
) -> Option<Ranked> {
    let mut period_file = PeriodFile::read(file, period).ok()?;
    name?.period_check(period, period_file.header()).ok()?;
    let mut wanted = vec![ids::APPS];
    wanted.extend(OVERVIEW_MEASURES.map(|measure| ids::owner(level, false, measure, Part::Rank)));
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

/// Reads the Apps an Overview takes from a minute file of the current hour, once its header
/// matches its name: its App table and the four measures' ten-second summaries, loaded together,
/// and returns whether every part passed its checks.
fn minute_summaries_read(file: &Counted, name: Option<FileName>, gathered: &mut Gathered) -> bool {
    let Ok(mut minute) = MinuteFile::read(file) else {
        return false;
    };
    if name.is_none_or(|name| name.minute_check(minute.header()).is_err()) {
        return false;
    }
    let mut wanted = vec![minute_ids::APPS];
    wanted.extend(OVERVIEW_MEASURES.map(minute_ids::app_summary));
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
    whole
}

/// `value` as a `Target`, which holds every value the bench converts, so the program stops where it
/// does not rather than make up a value.
fn converted<Value: Copy + Display, Target: TryFrom<Value>>(value: Value) -> Target
where
    Target::Error: Display,
{
    match Target::try_from(value) {
        Ok(target) => target,
        Err(error) => unreachable!("{value} is in the bench's range: {error}"),
    }
}
