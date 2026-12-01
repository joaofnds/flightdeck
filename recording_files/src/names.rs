//! The names of the recording's files (docs/recording-format.md, Where the files live), parsed
//! from a file's name and its day directory's, so a reader checks a file's header against them
//! and refuses a copy under another name rather than counting it twice.
use crate::Refusal;
use crate::minute::MinuteHeader;
use crate::open_file::DecodedFile;
use crate::period::{Period, PeriodHeader};

#[cfg(test)]
mod tests;

/// What a file's name and its day directory's say of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
            wall_minute: day * 1_440 + minute_of_day,
            run: run_parse(run)?,
            part: u32::try_from(decimal(part)?).map_err(|_| Refusal)?,
            stamp: decimal(stamp)?,
        });
    }
    if let Some(rest) = file.strip_suffix(".hour") {
        let (hour, stamp) = rest.split_once("Z-").ok_or(Refusal)?;
        let hour = two_digits(hour, 24)?;
        return Ok(FileName::Hour {
            wall_hour: day * 24 + hour,
            stamp: decimal(stamp)?,
        });
    }
    if let Some(stamp) = file
        .strip_suffix(".day")
        .and_then(|rest| rest.strip_prefix("day-"))
    {
        return Ok(FileName::Day {
            wall_day: day,
            stamp: decimal(stamp)?,
        });
    }
    Err(Refusal)
}

/// Parses `HH-MMZ-` at the start of a name, and returns its minute of the day and the rest.
fn minute_of_day_parse(name: &str) -> Result<(u64, &str), Refusal> {
    let (time, rest) = name.split_once("Z-").ok_or(Refusal)?;
    let (hour, minute) = time.split_once('-').ok_or(Refusal)?;
    Ok((two_digits(hour, 24)? * 60 + two_digits(minute, 60)?, rest))
}

/// The wall day a day directory named `YYYY-MM-DD` begins, in days since 1970-01-01.
pub fn day_of_date(date: &str) -> Result<u64, Refusal> {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(Refusal);
    }
    let year = decimal(&date[0..4])?;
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
    // Howard Hinnant's days_from_civil, for a year from 1970.
    let (year, month) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = year / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Ok(era * 146_097 + day_of_era - 719_468)
}

/// Two decimal digits below `bound`.
fn two_digits(text: &str, bound: u64) -> Result<u64, Refusal> {
    if text.len() != 2 {
        return Err(Refusal);
    }
    let value = decimal(text)?;
    if value < bound {
        Ok(value)
    } else {
        Err(Refusal)
    }
}

/// A decimal number of digits alone, within a `u64`.
fn decimal(text: &str) -> Result<u64, Refusal> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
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
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).map_err(|_| Refusal)?;
    }
    Ok(run)
}

impl FileName {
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
    pub fn open_check(&self, file: &DecodedFile) -> Result<(), Refusal> {
        match *self {
            Self::Open {
                minute_of_day,
                run,
                part,
            } if minute_of_day == file.wall_minute % 1_440
                && run == file.run
                && part == file.part =>
            {
                Ok(())
            }
            _ => Err(Refusal),
        }
    }
}
