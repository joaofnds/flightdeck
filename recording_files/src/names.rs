//! The names of the recording's files (docs/recording-format.md, Where the files live), parsed
//! from a file's name and its day directory's, so a reader checks a file's header against them
//! and refuses a copy under another name rather than counting it twice.
use crate::Refusal;
use crate::minute::MinuteHeader;
use crate::open_file::OpenTables;
use crate::period::{Period, PeriodHeader, PeriodName};

#[cfg(test)]
mod tests;

/// What a file's name and its day directory's say of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileName {
    Minute {
        wall_minute: u64,
        run: [u8; 16],
        part: u32,
        stamp: u64,
    },
    Hour {
        wall_hour: u64,
        stamp: u64,
    },
    Day {
        wall_day: u64,
        stamp: u64,
    },
    /// An open file in `open/`, whose name gives only its minute of the day.
    Open {
        minute_of_day: u64,
        run: [u8; 16],
        part: u32,
    },
}

/// Parses the name `file` of a file in directory `directory`: a day directory named by its UTC
/// date, or `open`.
pub fn name_parse(directory: &str, file: &str) -> Result<FileName, Refusal> {
    if let Some(rest) = file.strip_suffix(".open") {
        if directory != "open" {
            return Err(Refusal);
        }
        let (minute_of_day, rest) = minute_of_day_parse(rest)?;
        let (run, part) = rest.split_once('-').ok_or(Refusal)?;
        return Ok(FileName::Open {
            minute_of_day,
            run: run_parse(run)?,
            part: u32::try_from(decimal(part)?).map_err(|_| Refusal)?,
        });
    }
    let day = day_of_date(directory)?;
    if let Some(rest) = file.strip_suffix(".minute") {
        let (minute_of_day, rest) = minute_of_day_parse(rest)?;
        let mut fields = rest.splitn(3, '-');
        let (run, part, stamp) = (
            fields.next().ok_or(Refusal)?,
            fields.next().ok_or(Refusal)?,
            fields.next().ok_or(Refusal)?,
        );
        return Ok(FileName::Minute {
            wall_minute: day.strict_mul(1_440).strict_add(minute_of_day),
            run: run_parse(run)?,
            part: u32::try_from(decimal(part)?).map_err(|_| Refusal)?,
            stamp: stamp_parse(stamp)?,
        });
    }
    if let Some(rest) = file.strip_suffix(".hour") {
        let (hour, stamp) = rest.split_once("Z-").ok_or(Refusal)?;
        let hour = two_digits(hour, 24)?;
        return Ok(FileName::Hour {
            wall_hour: day.strict_mul(24).strict_add(hour),
            stamp: stamp_parse(stamp)?,
        });
    }
    if let Some(stamp) = file
        .strip_suffix(".day")
        .and_then(|rest| rest.strip_prefix("day-"))
    {
        return Ok(FileName::Day {
            wall_day: day,
            stamp: stamp_parse(stamp)?,
        });
    }
    Err(Refusal)
}

/// The temporary name `file` of `open/`, written back, where it is one a seal or a build of the
/// process writes, so a start deletes those and leaves every other name alone.
pub fn temporary_parse(file: &str) -> Result<Name, Refusal> {
    let inner = file
        .strip_prefix('.')
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .ok_or(Refusal)?;
    let written = if let Some(rest) = inner.strip_suffix(".day") {
        let date = rest.get(..10).ok_or(Refusal)?;
        let stamp = rest.get(10..).and_then(|rest| rest.strip_prefix('-'));
        let name = PeriodName {
            start: day_of_date(date)?,
            stamp: stamp_parse(stamp.ok_or(Refusal)?)?,
        };
        period_temp_name(Period::Day, name)
    } else {
        // A minute's or an hour's temporary name is its name in a day's directory, and the
        // epoch's date stands for the day the name leaves out.
        match name_parse("1970-01-01", inner)? {
            FileName::Minute {
                wall_minute,
                run,
                part,
                stamp,
            } => minute_temp_name(wall_minute, run, part, stamp),
            FileName::Hour { wall_hour, stamp } => period_temp_name(
                Period::Hour,
                PeriodName {
                    start: wall_hour,
                    stamp,
                },
            ),
            FileName::Day { .. } | FileName::Open { .. } => return Err(Refusal),
        }
    };
    if written.as_str() == file {
        Ok(written)
    } else {
        Err(Refusal)
    }
}

/// Parses `HH-MMZ-` at the start of a name, and returns its minute of the day and the rest.
fn minute_of_day_parse(name: &str) -> Result<(u64, &str), Refusal> {
    let (time, rest) = name.split_once("Z-").ok_or(Refusal)?;
    let (hour, minute) = time.split_once('-').ok_or(Refusal)?;
    let minute_of_day = two_digits(hour, 24)?
        .strict_mul(60)
        .strict_add(two_digits(minute, 60)?);
    Ok((minute_of_day, rest))
}

/// The wall day a day directory named `YYYY-MM-DD` begins, in days since 1970-01-01.
pub fn day_of_date(date: &str) -> Result<u64, Refusal> {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(Refusal);
    }
    let year = padded(&date[0..4], 4)?;
    let month = two_digits(&date[5..7], 13)?;
    let day = two_digits(&date[8..10], 32)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1970..=9_999).contains(&year) || month == 0 || day == 0 || day > days_in_month {
        return Err(Refusal);
    }
    // Howard Hinnant's days_from_civil, for a year from 1970 to 9,999, whose every step the
    // checks above keep within a u64.
    let (year, month) = if month <= 2 {
        (year.strict_sub(1), month.strict_add(9))
    } else {
        (year, month.strict_sub(3))
    };
    let era = year / 400;
    let year_of_era = year.strict_sub(era.strict_mul(400));
    let day_of_year = (month.strict_mul(153).strict_add(2) / 5)
        .strict_add(day)
        .strict_sub(1);
    let day_of_era = year_of_era
        .strict_mul(365)
        .strict_add(year_of_era / 4)
        .strict_sub(year_of_era / 100)
        .strict_add(day_of_year);
    Ok(era
        .strict_mul(146_097)
        .strict_add(day_of_era)
        .strict_sub(719_468))
}

/// Two decimal digits below `bound`.
fn two_digits(text: &str, bound: u64) -> Result<u64, Refusal> {
    let value = padded(text, 2)?;
    if value < bound {
        Ok(value)
    } else {
        Err(Refusal)
    }
}

/// A decimal number of digits alone, within a `u64`, written as the writer writes it: with no
/// leading zero, so one number has one name and a copy under another is refused.
fn decimal(text: &str) -> Result<u64, Refusal> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits || (text.len() > 1 && text.starts_with('0')) {
        return Err(Refusal);
    }
    text.parse().map_err(|_| Refusal)
}

/// A stamp, refused past the largest the retention clock's signed offset holds, so a name can
/// never set a lost clock's floor where every new file would count as expired.
fn stamp_parse(text: &str) -> Result<u64, Refusal> {
    let stamp = decimal(text)?;
    if stamp <= crate::retention::STAMP_MAX {
        Ok(stamp)
    } else {
        Err(Refusal)
    }
}

/// A decimal number of exactly `digits` digits, which a date or a time pads with zeros.
fn padded(text: &str, digits: usize) -> Result<u64, Refusal> {
    if text.len() != digits || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Refusal);
    }
    text.parse().map_err(|_| Refusal)
}

/// A run's 32 lowercase hexadecimal digits.
fn run_parse(text: &str) -> Result<[u8; 16], Refusal> {
    let lowercase = text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if text.len() != 32 || !lowercase {
        return Err(Refusal);
    }
    let mut run = [0; 16];
    for (index, byte) in run.iter_mut().enumerate() {
        let start = index.strict_mul(2);
        let digits = &text[start..start.strict_add(2)];
        *byte = u8::from_str_radix(digits, 16).map_err(|_| Refusal)?;
    }
    Ok(run)
}

impl FileName {
    /// The name the process writes for this file, which is the name it was parsed from, since a
    /// parse refuses every other spelling of one file, so a listed name is never used as it came.
    #[must_use]
    pub fn name(&self) -> Name {
        match *self {
            Self::Minute {
                wall_minute,
                run,
                part,
                stamp,
            } => minute_name(wall_minute, run, part, stamp),
            Self::Hour { wall_hour, stamp } => period_name(
                Period::Hour,
                PeriodName {
                    start: wall_hour,
                    stamp,
                },
            ),
            Self::Day { wall_day, stamp } => period_name(
                Period::Day,
                PeriodName {
                    start: wall_day,
                    stamp,
                },
            ),
            Self::Open {
                minute_of_day,
                run,
                part,
            } => open_name(minute_of_day, run, part),
        }
    }

    /// Checks a minute file's header against its name: its wall minute, run, part and stamp.
    pub fn minute_check(&self, header: &MinuteHeader) -> Result<(), Refusal> {
        match *self {
            Self::Minute {
                wall_minute,
                run,
                part,
                stamp,
            } if wall_minute == header.wall_minute
                && run == header.run
                && part == header.part
                && stamp == header.stamp =>
            {
                Ok(())
            }
            _ => Err(Refusal),
        }
    }

    /// Whether both name a minute file of one minute, run and part, whatever their stamps, so the
    /// one took the other's place.
    pub(crate) fn same_minute(&self, other: &Self) -> bool {
        let of = |name: &Self| match *name {
            Self::Minute {
                wall_minute,
                run,
                part,
                ..
            } => Some((wall_minute, run, part)),
            _ => None,
        };
        of(self).is_some() && of(self) == of(other)
    }

    /// Checks an hour or day file's header against its name: its wall hour or day and stamp.
    pub fn period_check(&self, period: Period, header: &PeriodHeader) -> Result<(), Refusal> {
        let (start, stamp) = match (*self, period) {
            (Self::Hour { wall_hour, stamp }, Period::Hour) => (wall_hour, stamp),
            (Self::Day { wall_day, stamp }, Period::Day) => (wall_day, stamp),
            _ => return Err(Refusal),
        };
        if start == header.start && stamp == header.stamp {
            Ok(())
        } else {
            Err(Refusal)
        }
    }

    /// Checks an open file's header, as its reader decoded it, against its name: its minute of
    /// the day, run and part.
    pub fn open_check(&self, tables: &OpenTables) -> Result<(), Refusal> {
        match *self {
            Self::Open {
                minute_of_day,
                run,
                part,
            } if minute_of_day == tables.wall_minute % 1_440
                && run == tables.run
                && part == tables.part =>
            {
                Ok(())
            }
            _ => Err(Refusal),
        }
    }
}

/// The most bytes of a name the process writes: a minute file's temporary name, a dot, its
/// minute, run of 32 digits, part and stamp of up to 20 digits each, and `.minute.tmp`.
pub const WRITTEN_NAME_BYTES_MAX: usize = 96;

pub(crate) struct Isolated {
    pub run: [u8; 16],
    pub part: u32,
    pub inode: u64,
    pub stamp: u64,
}

impl Isolated {
    pub fn name(&self) -> Name {
        Name::damaged(self.run, self.part, self.inode, self.stamp)
    }
}

/// A name the process writes, in a buffer of its own ended by a NUL, so writing one allocates
/// nothing and a system call takes it as it is.
#[derive(Clone, Copy)]
pub struct Name {
    bytes: [u8; WRITTEN_NAME_BYTES_MAX + 1],
    length: usize,
}

impl Name {
    /// The name `parts` write, each a text or a number.
    fn written(parts: &[Part<'_>]) -> Self {
        let mut name = Self {
            bytes: [0; WRITTEN_NAME_BYTES_MAX + 1],
            length: 0,
        };
        for part in parts {
            match *part {
                Part::Text(text) => name.push(text.as_bytes()),
                Part::Decimal(value) => name.push_decimal(value, 1),
                Part::Padded(value, digits) => name.push_decimal(value, digits),
                Part::Run(run) => {
                    for byte in run {
                        name.push(&[HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 0xf)]]);
                    }
                }
            }
        }
        name
    }

    /// The name `text`, one the code chooses, such as `lock` or `open`.
    #[must_use]
    pub fn text(text: &str) -> Self {
        assert!(!text.is_empty());
        assert!(text.bytes().all(|byte| byte != b'/'));
        assert!(text.bytes().all(|byte| byte != 0));
        Self::written(&[Part::Text(text)])
    }

    /// The name `value` in decimal.
    #[must_use]
    pub fn decimal(value: u64) -> Self {
        Self::written(&[Part::Decimal(value)])
    }

    /// One inode of a damaged part. A second failed repair has a different inode.
    pub(crate) fn damaged(run: [u8; 16], part: u32, inode: u64, stamp: u64) -> Self {
        Self::written(&[
            Part::Run(run),
            Part::Text("-"),
            Part::Decimal(u64::from(part)),
            Part::Text("-"),
            Part::Decimal(inode),
            Part::Text("-"),
            Part::Decimal(stamp),
            Part::Text(".bad"),
        ])
    }

    /// Accept only canonical names inside the damaged directory.
    pub(crate) fn damaged_parse(name: &str) -> Option<Isolated> {
        let (run, rest) = name.strip_suffix(".bad")?.split_once('-')?;
        let (part, rest) = rest.split_once('-')?;
        let (inode, stamp) = rest.split_once('-')?;
        let stamp = stamp_parse(stamp).ok()?;
        let part = u32::try_from(decimal(part).ok()?).ok()?;
        let inode = decimal(inode).ok()?;
        Some(Isolated {
            run: run_parse(run).ok()?,
            part,
            inode,
            stamp,
        })
    }

    /// The temporary name of this one: a dot before it and `.tmp` after.
    #[must_use]
    pub fn temporary(&self) -> Self {
        Self::written(&[
            Part::Text("."),
            Part::Text(self.as_str()),
            Part::Text(".tmp"),
        ])
    }

    fn push(&mut self, bytes: &[u8]) {
        let end = self.length.strict_add(bytes.len());
        // Every name's parts are within the longest a name takes, and the NUL after it stays.
        assert!(end <= WRITTEN_NAME_BYTES_MAX);
        self.bytes[self.length..end].copy_from_slice(bytes);
        self.length = end;
    }

    /// Writes `value` in decimal, padded with zeros to `digits`.
    fn push_decimal(&mut self, value: u64, digits: usize) {
        let mut text = [0_u8; 20];
        let mut rest = value;
        let mut count = 0_usize;
        for slot in text.iter_mut().rev() {
            *slot = b'0'.strict_add(u8::try_from(rest % 10).unwrap_or_else(|_| unreachable!()));
            rest /= 10;
            count = count.strict_add(1);
            if rest == 0 && count >= digits {
                break;
            }
        }
        assert_eq!(rest, 0);
        self.push(&text[text.len().strict_sub(count)..]);
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        match std::str::from_utf8(&self.bytes[..self.length]) {
            Ok(text) => text,
            Err(error) => unreachable!("a written name is ASCII: {error}"),
        }
    }

    #[must_use]
    pub fn c_str(&self) -> &std::ffi::CStr {
        match std::ffi::CStr::from_bytes_with_nul(&self.bytes[..=self.length]) {
            Ok(text) => text,
            Err(error) => unreachable!("a written name holds no NUL: {error}"),
        }
    }
}

impl std::fmt::Debug for Name {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Name {}

const HEX: [u8; 16] = *b"0123456789abcdef";

/// A part of a written name.
enum Part<'text> {
    Text(&'text str),
    Decimal(u64),
    Padded(u64, usize),
    Run([u8; 16]),
}

/// `HH-MMZ-` of `wall_minute`, a minute since the epoch, UTC.
fn minute_parts(wall_minute: u64) -> [Part<'static>; 4] {
    let minute_of_day = wall_minute % 1_440;
    [
        Part::Padded(minute_of_day / 60, 2),
        Part::Text("-"),
        Part::Padded(minute_of_day % 60, 2),
        Part::Text("Z-"),
    ]
}

/// The name of the open file of `wall_minute`, run `run` and part `part`, in `open/`.
#[must_use]
pub fn open_name(wall_minute: u64, run: [u8; 16], part: u32) -> Name {
    let [hour, dash, minute, zone] = minute_parts(wall_minute);
    Name::written(&[
        hour,
        dash,
        minute,
        zone,
        Part::Run(run),
        Part::Text("-"),
        Part::Decimal(u64::from(part)),
        Part::Text(".open"),
    ])
}

/// An independently verifiable sweep under the sample part's open name.
#[must_use]
pub fn event_group(tick: u64, before: u64, total: u32) -> Name {
    Name::written(&[
        Part::Decimal(tick),
        Part::Text("."),
        Part::Decimal(before),
        Part::Text("."),
        Part::Decimal(u64::from(total)),
    ])
}

/// Accept only canonical overflow groups whose final event number fits.
pub fn parse_event_group(text: &str) -> Result<(u64, u64, u32), Refusal> {
    use crate::bounds::{EVENT_PAGE_EVENTS, EVENT_PAGES_MAX, SECOND_EVENTS_MAX};
    let (tick, rest) = text.split_once('.').ok_or(Refusal)?;
    let (before, total) = rest.split_once('.').ok_or(Refusal)?;
    let tick = decimal(tick)?;
    let before = decimal(before)?;
    let total = u32::try_from(decimal(total)?).map_err(|_| Refusal)?;
    let count = crate::convert::usize_from_u32(total);
    if tick == 0
        || count <= SECOND_EVENTS_MAX
        || count.div_ceil(EVENT_PAGE_EVENTS) > EVENT_PAGES_MAX
    {
        return Err(Refusal);
    }
    before.checked_add(u64::from(total)).ok_or(Refusal)?;
    Ok((tick, before, total))
}

/// The name of a minute file in its date's directory.
#[must_use]
pub fn minute_name(wall_minute: u64, run: [u8; 16], part: u32, stamp: u64) -> Name {
    minute_name_written("", wall_minute, run, part, stamp, "")
}

/// The name a seal writes a minute file under in `open/`, before it renames it in.
#[must_use]
pub fn minute_temp_name(wall_minute: u64, run: [u8; 16], part: u32, stamp: u64) -> Name {
    minute_name_written(".", wall_minute, run, part, stamp, ".tmp")
}

fn minute_name_written(
    before: &str,
    wall_minute: u64,
    run: [u8; 16],
    part: u32,
    stamp: u64,
    after: &str,
) -> Name {
    let [hour, dash, minute, zone] = minute_parts(wall_minute);
    Name::written(&[
        Part::Text(before),
        hour,
        dash,
        minute,
        zone,
        Part::Run(run),
        Part::Text("-"),
        Part::Decimal(u64::from(part)),
        Part::Text("-"),
        Part::Decimal(stamp),
        Part::Text(".minute"),
        Part::Text(after),
    ])
}

/// The name of the hour or day file `name` names, in its date's directory: an hour's by its
/// hour of the day and stamp, a day's by its stamp alone.
#[must_use]
pub fn period_name(period: Period, name: PeriodName) -> Name {
    match period {
        Period::Hour => Name::written(&[
            Part::Padded(name.start % 24, 2),
            Part::Text("Z-"),
            Part::Decimal(name.stamp),
            Part::Text(".hour"),
        ]),
        Period::Day => Name::written(&[
            Part::Text("day-"),
            Part::Decimal(name.stamp),
            Part::Text(".day"),
        ]),
    }
}

/// The name a build writes the hour or day file `name` names under in `open/`, before it is
/// renamed in: a day's carries its date, since `open/` holds the builds of every day.
#[must_use]
pub fn period_temp_name(period: Period, name: PeriodName) -> Name {
    match period {
        Period::Hour => Name::written(&[
            Part::Text("."),
            Part::Padded(name.start % 24, 2),
            Part::Text("Z-"),
            Part::Decimal(name.stamp),
            Part::Text(".hour.tmp"),
        ]),
        Period::Day => {
            let date = date_name(name.start);
            Name::written(&[
                Part::Text("."),
                Part::Text(date.as_str()),
                Part::Text("-"),
                Part::Decimal(name.stamp),
                Part::Text(".day.tmp"),
            ])
        }
    }
}

/// The first wall day no day directory can be named for, 10000-01-01, since a name holds four
/// digits of its year.
pub const WALL_DAY_END: u64 = 2_932_897;

/// The name `YYYY-MM-DD` of the directory of `wall_day`, a day since 1970-01-01, UTC.
#[must_use]
pub fn date_name(wall_day: u64) -> Name {
    // Howard Hinnant's civil_from_days, from the epoch of 0000-03-01, for a day before 10000.
    assert!(wall_day < WALL_DAY_END);
    let shifted = wall_day.strict_add(719_468);
    let era = shifted / 146_097;
    let day_of_era = shifted.strict_sub(era.strict_mul(146_097));
    let year_of_era = day_of_era
        .strict_sub(day_of_era / 1_460)
        .strict_add(day_of_era / 36_524)
        .strict_sub(day_of_era / 146_096)
        / 365;
    let day_of_year = day_of_era.strict_sub(
        year_of_era
            .strict_mul(365)
            .strict_add(year_of_era / 4)
            .strict_sub(year_of_era / 100),
    );
    let month_from_march = day_of_year.strict_mul(5).strict_add(2) / 153;
    let day = day_of_year
        .strict_sub(month_from_march.strict_mul(153).strict_add(2) / 5)
        .strict_add(1);
    let month = if month_from_march < 10 {
        month_from_march.strict_add(3)
    } else {
        month_from_march.strict_sub(9)
    };
    let year = year_of_era
        .strict_add(era.strict_mul(400))
        .strict_add(u64::from(month <= 2));
    Name::written(&[
        Part::Padded(year, 4),
        Part::Text("-"),
        Part::Padded(month, 2),
        Part::Text("-"),
        Part::Padded(day, 2),
    ])
}
