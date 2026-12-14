use std::io::Write;

use recording_files::lifecycle::{Cleanup, DELETIONS_PER_PASS_MAX};

use super::LINE_BYTES_MAX;

/// A snapshot of this run. Positions are tick numbers, or zero before the first such tick.
/// Loss counts are cumulative, so a later report catches up after a full pipe drops a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub sampled: u64,
    pub appended: u64,
    pub durable: u64,
    pub sealed: u64,
    pub backlog_ns: u64,
    pub lost_ticks: u64,
    pub lost_values: u64,
    pub deferred: bool,
    pub interfaces_failed: bool,
    pub reason: Reason,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reason {
    Writing,
    #[default]
    Recording,
    Gap,
    DiskFull,
    Reserve,
    Backlog,
    Checkpoint,
}

const PREFIX: &str = "progress 1 ";

impl Progress {
    /// One report without its newline. Even seven 20-digit counts leave room for the reason.
    pub fn encode<'a>(&self, buffer: &'a mut [u8; LINE_BYTES_MAX]) -> &'a str {
        encode_line(
            buffer,
            format_args!(
                "{PREFIX}{} {} {} {} {} {} {} {} {} {}",
                self.reason.word(),
                self.sampled,
                self.appended,
                self.durable,
                self.sealed,
                self.backlog_ns,
                self.lost_ticks,
                self.lost_values,
                u8::from(self.deferred),
                u8::from(self.interfaces_failed)
            ),
        )
    }

    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        if line.len() >= LINE_BYTES_MAX {
            return None;
        }
        let mut fields = line.strip_prefix(PREFIX)?.split(' ');
        let reason = Reason::parse(fields.next()?)?;
        let mut number = || parse_number(fields.next()?);
        let report = Self {
            reason,
            sampled: number()?,
            appended: number()?,
            durable: number()?,
            sealed: number()?,
            backlog_ns: number()?,
            lost_ticks: number()?,
            lost_values: number()?,
            deferred: parse_flag(fields.next()?)?,
            interfaces_failed: parse_flag(fields.next()?)?,
        };
        let consistent = match report.reason {
            Reason::Recording => report.sampled > 0 && report.appended == report.sampled,
            Reason::Checkpoint => report.appended <= report.sampled,
            _ => report.appended < report.sampled,
        };
        if fields.next().is_some()
            || !consistent
            || report.durable > report.appended
            || report.sealed > report.appended
        {
            return None;
        }
        Some(report)
    }
}

const CLEANUP_PREFIX: &str = "cleanup 1 ";

/// Keep the retention pass separate from per-tick progress. Older helpers can still
/// report recording progress, and a delayed cleanup never indicates a failed append.
pub fn cleanup_encode<'a>(cleanup: &Cleanup, buffer: &'a mut [u8; LINE_BYTES_MAX]) -> &'a str {
    encode_line(
        buffer,
        format_args!(
            "{CLEANUP_PREFIX}{} {} {} {}",
            cleanup.removed,
            cleanup.remaining,
            u8::from(cleanup.incomplete),
            u8::from(cleanup.failed),
        ),
    )
}

/// Accept only a whole pass result. An unknown line cannot clear an existing warning.
#[must_use]
pub fn cleanup_parse(line: &str) -> Option<Cleanup> {
    if line.len() >= LINE_BYTES_MAX {
        return None;
    }
    let mut fields = line.strip_prefix(CLEANUP_PREFIX)?.split(' ');
    let cleanup = Cleanup {
        removed: parse_number(fields.next()?)?,
        remaining: parse_number(fields.next()?)?,
        incomplete: parse_flag(fields.next()?)?,
        failed: parse_flag(fields.next()?)?,
    };
    if cleanup.removed > crate::u64_from_usize(DELETIONS_PER_PASS_MAX) || fields.next().is_some() {
        return None;
    }
    Some(cleanup)
}

fn encode_line<'a>(
    buffer: &'a mut [u8; LINE_BYTES_MAX],
    message: std::fmt::Arguments<'_>,
) -> &'a str {
    let mut remaining = &mut buffer[..];
    let result = remaining.write_fmt(message);
    assert!(result.is_ok());
    let length = LINE_BYTES_MAX.strict_sub(remaining.len());
    assert!(length < LINE_BYTES_MAX);
    let Ok(line) = str::from_utf8(&buffer[..length]) else {
        unreachable!("the report holds only ASCII words and numbers");
    };
    line
}

fn parse_number(field: &str) -> Option<u64> {
    if !field.as_bytes().first()?.is_ascii_digit() {
        return None;
    }
    field.parse().ok()
}

fn parse_flag(field: &str) -> Option<bool> {
    match field {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

impl Reason {
    fn word(self) -> &'static str {
        match self {
            Self::Writing => "writing",
            Self::Recording => "recording",
            Self::Gap => "gap",
            Self::DiskFull => "disk-full",
            Self::Reserve => "reserve",
            Self::Backlog => "backlog",
            Self::Checkpoint => "checkpoint",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        [
            Self::Writing,
            Self::Recording,
            Self::Gap,
            Self::DiskFull,
            Self::Reserve,
            Self::Backlog,
            Self::Checkpoint,
        ]
        .into_iter()
        .find(|reason| reason.word() == word)
    }
}
