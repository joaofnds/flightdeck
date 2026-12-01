//! Generates a recording of the new format and times the reads a page needs from it, cold and
//! warm (docs/recording-research.md, The recording's files measured). A generated recording
//! holds one hour of distinct minute files, from which its hour files are made, the same
//! readings under each hour's own name, so its sizes and read times are those of real files
//! while its readings repeat.
//!
//! `recording_bench generate --directory PATH [--processes N] [--changing PERCENT] [--days N]`
//! `recording_bench read --directory PATH --range day|month [--runs N] [--cold yes|no]`
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Instant;

use model::programs::Program;
use recording_files::column::{ColumnFile, open_checked};
use recording_files::hour::{HOUR_MAGIC, HourFile, Resolution, hour_build};
use recording_files::minute::{MinuteEncoder, MinuteFile, ids};
use recording_files::open_file::{DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader};
use recording_files::second::{
    Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, MachineValue, PROCESS_READINGS,
    ProcessIdentity, RESIDENT_BYTES, SYSTEM_NS, Second, SecondProcess, Series, THREADS, Tick,
    USER_NS, Usage,
};

/// `F_NOCACHE` of macOS's `sys/fcntl.h`: the descriptor's reads and writes bypass the unified
/// buffer cache, so a read of a file written this way comes from the disk.
const F_NOCACHE: i32 = 48;

unsafe extern "C" {
    fn fcntl(descriptor: i32, command: i32, ...) -> i32;
}

/// The whole-Mac readings the Overview draws: each CPU's ticks, power, GPU energy, memory in
/// use, each interface's bytes, each disk's bytes.
const OVERVIEW_READINGS: [u16; 14] = [30, 31, 32, 33, 2, 1, 12, 15, 16, 21, 40, 41, 80, 81];
/// The App measures the Overview draws: CPU, memory, disk and power.
const OVERVIEW_MEASURES: [usize; 4] = [0, 1, 2, 3];
/// The process readings the Overview's newest sixteen minutes sum by App.
const OVERVIEW_PROCESS_READINGS: [usize; 6] = [
    USER_NS,
    SYSTEM_NS,
    RESIDENT_BYTES,
    DISK_READ_BYTES,
    DISK_WRITTEN_BYTES,
    ENERGY_NJ,
];
/// The wall hour the generated recording's newest hour is, 2026-12-01 13Z.
const NEWEST_HOUR: u64 = 498_925;

fn main() -> io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, flags)) = arguments.split_first() else {
        return Err(usage());
    };
    let flag = |name: &str| {
        flags
            .chunks(2)
            .find(|pair| pair[0] == name)
            .and_then(|pair| pair.get(1).cloned())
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
            number("--days", 30)?,
        ),
        "read" => {
            let month = match flag("--range").as_deref() {
                Some("day") => false,
                Some("month") => true,
                _ => return Err(usage()),
            };
            let cold = flag("--cold").as_deref() != Some("no");
            read(&directory, month, number("--runs", 20)?, cold)
        }
        _ => Err(usage()),
    }
}

fn usage() -> io::Error {
    io::Error::other(
        "usage: recording_bench generate --directory PATH [--processes N] [--changing PERCENT] \
         [--days N] | read --directory PATH --range day|month [--runs N] [--cold yes|no]",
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
    for (minute, bytes) in minutes.iter().enumerate().take(59) {
        let wall_minute = NEWEST_HOUR * 60 + u64::try_from(minute).unwrap_or(0);
        let name = format!(
            "{:02}-{:02}Z-{}-0-{stamp}.minute",
            NEWEST_HOUR % 24,
            minute,
            "ab".repeat(16)
        );
        uncached_write(
            &day_directory(&recording, wall_minute / 60)?.join(name),
            bytes,
        )?;
    }
    let sources: Vec<&[u8]> = minutes.iter().map(Vec::as_slice).collect();
    let mut template = Vec::new();
    hour_build(&sources, NEWEST_HOUR, stamp, &mut template)?;
    for back in 1..=days * 24 {
        let hour = NEWEST_HOUR - back;
        let bytes =
            rehour(&template, hour, hour * 3_600).map_err(|_| io::ErrorKind::InvalidData)?;
        let name = format!("{:02}Z-{}.hour", hour % 24, hour * 3_600);
        uncached_write(&day_directory(&recording, hour)?.join(name), &bytes)?;
    }
    let minute_bytes_mean = minutes.iter().map(Vec::len).sum::<usize>() / minutes.len();
    let day_bytes = minute_bytes_mean * 1_440 + template.len() * 24;
    writeln!(
        io::stdout(),
        "processes {processes} changing {changing}% minute file {minute_bytes_mean} B, \
         hour file {} B, a day {day_bytes} B ({:.2} GB), generated in {:.1} s",
        template.len(),
        f64::from(u32::try_from(day_bytes / 1_000_000).unwrap_or(u32::MAX)) / 1_000.0,
        started.elapsed().as_secs_f64()
    )
}

/// The directory of the UTC day of wall hour `hour`, made where it is new.
fn day_directory(recording: &Path, hour: u64) -> io::Result<PathBuf> {
    let days = signed(hour / 24);
    // Howard Hinnant's days_from_civil, inverted: civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let path = recording.join(format!("{year:04}-{month:02}-{day:02}"));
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
    let programs_count = (processes / 3).max(1);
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
        let tick = wall_minute * 60 + offset;
        second.clear();
        second.tick = Tick {
            tick,
            wall_ns: tick * 1_000_000_000,
            continuous_ns: tick * 1_000_000_000,
            awake_ns: tick * 1_000_000_000,
            elapsed_ns: Some(1_000_000_000),
            sources: 0b1_1111,
        };
        machine_fill(&mut second, tick);
        for process in 0..processes {
            second
                .processes
                .push(process_at(process, tick, changing, programs_count));
        }
        writer.append(&second, programs, &mut open)?;
    }
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open.as_slice(), &mut file);
    let mut sealed = Vec::new();
    MinuteEncoder::new().encode(&file, wall_minute * 60, &mut sealed)?;
    Ok(sealed)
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

/// `template`, an hour file, under wall hour `hour` and stamp `stamp`: its fields written again
/// and its columns' stored bytes as they were, each entry's offset moved by the header's new
/// length.
fn rehour(template: &[u8], hour: u64, stamp: u64) -> Result<Vec<u8>, recording_files::Refusal> {
    let mut file = ColumnFile::new();
    file.read(template, HOUR_MAGIC)?;
    let mut cursor = recording_files::varint::Cursor::new(&file.fields);
    cursor.unsigned()?;
    cursor.unsigned()?;
    let rest = cursor.take(cursor.remaining())?;
    let mut fields = vec![0_u8; 32];
    let mut writer = recording_files::varint::Writer::new(&mut fields);
    writer.unsigned(hour)?;
    writer.unsigned(stamp)?;
    let length = writer.length();
    fields.truncate(length);
    fields.extend_from_slice(rest);
    let old_start = file.entries.first().map_or(0, |entry| entry.offset);
    let header_length = 4 + fields.len() + file.entries.len() * 32;
    let new_start = u32::try_from(64 + header_length).map_err(|_| recording_files::Refusal)?;
    let mut header = u32::try_from(fields.len())
        .unwrap_or(0)
        .to_le_bytes()
        .to_vec();
    header.extend_from_slice(&fields);
    for entry in &file.entries {
        let mut moved = *entry;
        moved.offset = entry.offset - old_start + new_start;
        header.extend_from_slice(&moved.encode());
    }
    let mut prefix = vec![0_u8; 64];
    prefix[0..8].copy_from_slice(&HOUR_MAGIC);
    prefix[8..12].copy_from_slice(&recording_files::column::CONTAINER_VERSION.to_le_bytes());
    prefix[12..16].copy_from_slice(&u32::try_from(header.len()).unwrap_or(0).to_le_bytes());
    prefix[16..20].copy_from_slice(&recording_files::crc32c(&header).to_le_bytes());
    prefix.extend_from_slice(&header);
    prefix.extend_from_slice(&template[usize::try_from(old_start).unwrap_or(0)..]);
    Ok(prefix)
}

/// The files a read of the newest day, or the newest thirty days, takes: the ended hours'
/// files, the current hour's minute files, and the newest sixteen of those.
struct Plan {
    hours: Vec<PathBuf>,
    minutes: Vec<PathBuf>,
}

fn plan(directory: &Path, month: bool) -> io::Result<Plan> {
    let recording = directory.join("recording");
    let hours_back = if month { 720 } else { 23 };
    let mut hours = Vec::new();
    let mut minutes = Vec::new();
    let mut days: Vec<PathBuf> = fs::read_dir(&recording)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<_>>()?;
    days.sort();
    for day in days
        .iter()
        .rev()
        .take(usize::try_from(hours_back / 24 + 2).unwrap_or(0))
    {
        for entry in fs::read_dir(day)? {
            let path = entry?.path();
            // The format names its files in lower case, so a name in another case is not one.
            match path.extension().and_then(|extension| extension.to_str()) {
                Some("hour") => hours.push(path),
                Some("minute") => minutes.push(path),
                _ => {}
            }
        }
    }
    hours.sort();
    let keep = usize::try_from(hours_back).unwrap_or(0);
    let hours = hours.split_off(hours.len().saturating_sub(keep));
    minutes.sort();
    Ok(Plan { hours, minutes })
}

fn opened(path: &Path, cold: bool) -> io::Result<File> {
    let file = open_checked(path)?;
    if cold {
        uncached(&file)?;
    }
    Ok(file)
}

fn read(directory: &Path, month: bool, runs: u64, cold: bool) -> io::Result<()> {
    let mut times = Vec::new();
    let mut phases = [0.0_f64; 4];
    let mut total = 0;
    for _run in 0..runs {
        let started = Instant::now();
        let plan = plan(directory, month)?;
        let listed = started.elapsed().as_secs_f64();
        let resolution = if month {
            Resolution::Minute
        } else {
            Resolution::TenSeconds
        };
        for path in &plan.hours {
            total += hour_read(&opened(path, cold)?, resolution);
        }
        let hours = started.elapsed().as_secs_f64();
        for path in &plan.minutes {
            total += minute_summaries_read(&opened(path, cold)?);
        }
        let summaries = started.elapsed().as_secs_f64();
        for path in plan.minutes.iter().rev().take(16) {
            total += minute_seconds_read(&opened(path, cold)?);
        }
        let whole = started.elapsed().as_secs_f64();
        for (phase, (from, to)) in phases.iter_mut().zip([
            (0.0, listed),
            (listed, hours),
            (hours, summaries),
            (summaries, whole),
        ]) {
            *phase += (to - from) * 1_000.0;
        }
        times.push(whole * 1_000.0);
        assert!(plan.hours.len() + plan.minutes.len() > 0);
    }
    let runs_count = f64::from(u32::try_from(runs).unwrap_or(1));
    writeln!(
        io::stdout(),
        "mean ms: listing {:.1}, hour files {:.1}, current hour's summaries {:.1}, \
         newest sixteen minutes {:.1}",
        phases[0] / runs_count,
        phases[1] / runs_count,
        phases[2] / runs_count,
        phases[3] / runs_count
    )?;
    times.sort_by(f64::total_cmp);
    // The nearest rank, which rounds up.
    let at = |percent: usize| times[(times.len() * percent).div_ceil(100).max(1) - 1];
    writeln!(
        io::stdout(),
        "{} {} runs {runs}: p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms (values {total})",
        if month { "30 days" } else { "a day" },
        if cold { "cold" } else { "warm" },
        at(50),
        at(95),
        times[times.len() - 1]
    )
}

/// Reads what an Overview takes from an hour file: its runs, its App table, the four App
/// measures and the whole-Mac readings, at `resolution`, and counts the values read.
fn hour_read(file: &File, resolution: Resolution) -> usize {
    let Ok(mut hour) = HourFile::read(file) else {
        return 0;
    };
    let runs = hour.runs(file).map_or(0, |runs| runs.len());
    let apps = hour.apps(file, resolution).map_or(0, |apps| apps.len());
    let mut values = 0;
    for measure in OVERVIEW_MEASURES {
        values += hour
            .owner_summaries(file, resolution, (measure, false), apps, runs)
            .map_or(0, |owners| owners.len());
    }
    for code in OVERVIEW_READINGS {
        values += hour
            .machine_summaries(file, resolution, code, runs)
            .map_or(0, |series| series.len());
    }
    values
}

/// Reads what an Overview takes from a minute file of the current hour: its ten-second
/// summaries.
fn minute_summaries_read(file: &File) -> usize {
    let Ok(mut minute) = MinuteFile::read(file) else {
        return 0;
    };
    let apps = minute.apps(file).map_or(0, |apps| apps.len());
    let mut values = 0;
    for measure in OVERVIEW_MEASURES {
        values += minute
            .app_summaries(file, measure, false, apps)
            .map_or(0, |owners| owners.len());
    }
    for code in OVERVIEW_READINGS {
        values += minute
            .machine_summaries(file, code)
            .map_or(0, |series| series.len());
    }
    values
}

/// Reads what an Overview takes from one of its newest sixteen minutes: the process and
/// program tables and bitmaps that group its seconds by App, the readings it sums, and the
/// whole-Mac series it draws, each column decompressed and its values decoded.
fn minute_seconds_read(file: &File) -> usize {
    let Ok(mut minute) = MinuteFile::read(file) else {
        return 0;
    };
    let mut wanted = vec![ids::PROGRAMS, ids::PROCESSES, ids::PROCESS_PRESENCE];
    wanted.extend(OVERVIEW_PROCESS_READINGS.map(ids::process_values));
    wanted.extend(
        minute
            .columns
            .entries
            .iter()
            .map(|entry| entry.id)
            .filter(|id| id >> 56 == ids::MACHINE >> 56)
            .filter(|id| {
                OVERVIEW_READINGS.contains(&u16::try_from((id >> 32) & 0xFFFF).unwrap_or(0))
            }),
    );
    let mut values = 0;
    for id in wanted {
        if let Ok((entry, bytes)) = minute.column(file, id) {
            let mut cursor = recording_files::varint::Cursor::new(bytes);
            for _value in 0..entry.value_count {
                if cursor.unsigned().is_err() {
                    break;
                }
                values += 1;
            }
        }
    }
    values
}
