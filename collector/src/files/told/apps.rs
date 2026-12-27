use std::fmt::{self, Display, Formatter};

use recording_files::open_file::Programs;
use recording_files::second::Second;
use recording_files::work::{APPS_MAX, AppHash, Work, WorkSum};

use super::LINE_BYTES_MAX;
use super::progress::{encode_line, parse_number};

/// The most Apps one line tells of. A second in which more worked takes more lines.
pub const LINE_APPS_MAX: usize = 11;

/// What the Apps of one recorded second worked, as one line of it tells. Whoever draws them need
/// not read the files, which hold every reading of every process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Apps {
    pub tick: u64,
    /// The continuous nanoseconds since the tick before it, in which they worked.
    pub elapsed_ns: u64,
    /// The Apps that all the lines of the second tell of. A reader who heard of fewer lacks a line.
    pub told_apart: usize,
    /// What all the others did together.
    pub others_ns: i64,
    worked: [(AppHash, i64); LINE_APPS_MAX],
    count: usize,
}

const PREFIX: &str = "apps 1 ";
const NUMBER_BYTES_MAX: usize = 20;
/// A space, the hash of an App in 16 digits, a colon and what it did.
const APP_BYTES_MAX: usize = 1 + 16 + 1 + NUMBER_BYTES_MAX;
/// `APPS_MAX` in decimal.
const TOLD_APART_BYTES_MAX: usize = 2;
const _: () = assert!(APPS_MAX < 100);
const _: () = assert!(
    PREFIX.len()
        + 3 * NUMBER_BYTES_MAX
        + TOLD_APART_BYTES_MAX
        + 3
        + LINE_APPS_MAX * APP_BYTES_MAX
        + 1
        < LINE_BYTES_MAX
);

impl Apps {
    /// Those of `second`, added up in `sum`, line by line. One line where no App worked. None after
    /// a missed tick, over which nobody knows what an App did, and none where they did more than a
    /// file can sum, which a read refuses too.
    pub fn of(
        second: &Second,
        programs: &impl Programs,
        sum: &mut WorkSum,
    ) -> impl Iterator<Item = Self> {
        let tick = second.tick.tick;
        let told = second.tick.elapsed_ns.and_then(|elapsed_ns| {
            let Ok(work) = sum.of(second, programs) else {
                return None;
            };
            Some((elapsed_ns, work))
        });
        told.into_iter()
            .flat_map(move |(elapsed_ns, work)| Self::lines((tick, elapsed_ns), work))
    }

    fn lines(second: (u64, u64), work: Work<'_>) -> impl Iterator<Item = Self> {
        assert!(work.apps.len() <= APPS_MAX);
        let none = work.apps.is_empty().then_some(work.apps);
        let lines = work.apps.chunks(LINE_APPS_MAX).chain(none);
        lines.map(move |apps| Self::new(second, work.apps.len(), work.others_ns, apps))
    }

    /// A line that tells of `apps`, some of the `told_apart` of tick `tick`, which lasted
    /// `elapsed_ns`.
    fn new(
        (tick, elapsed_ns): (u64, u64),
        told_apart: usize,
        others_ns: i64,
        apps: &[(AppHash, i64)],
    ) -> Self {
        assert!(apps.len() <= told_apart);
        let mut worked = [(AppHash::default(), 0); LINE_APPS_MAX];
        worked[..apps.len()].copy_from_slice(apps);
        Self {
            tick,
            elapsed_ns,
            told_apart,
            others_ns,
            worked,
            count: apps.len(),
        }
    }

    /// The Apps it tells of, the busiest first, and what each did.
    #[must_use]
    pub fn apps(&self) -> &[(AppHash, i64)] {
        &self.worked[..self.count]
    }

    /// The Apps as a line without its newline.
    pub fn encode<'a>(&self, buffer: &'a mut [u8; LINE_BYTES_MAX]) -> &'a str {
        let apps = AppsText(self.apps());
        encode_line(
            buffer,
            format_args!(
                "{PREFIX}{} {} {} {}{apps}",
                self.tick, self.elapsed_ns, self.told_apart, self.others_ns
            ),
        )
    }

    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        if line.len() >= LINE_BYTES_MAX {
            return None;
        }
        let mut fields = line.strip_prefix(PREFIX)?.split(' ');
        let tick = parse_number(fields.next()?)?;
        let elapsed_ns = parse_number(fields.next()?)?;
        let told_apart = usize::try_from(parse_number(fields.next()?)?).ok()?;
        let others_ns = parse_ns(fields.next()?)?;
        let mut apps = [(AppHash::default(), 0); LINE_APPS_MAX];
        let mut count = 0;
        for field in fields {
            *apps.get_mut(count)? = parse_app(field)?;
            count += 1;
        }
        if count > told_apart || told_apart > APPS_MAX {
            return None;
        }
        let apps = &apps[..count];
        Some(Self::new((tick, elapsed_ns), told_apart, others_ns, apps))
    }
}

fn parse_app(field: &str) -> Option<(AppHash, i64)> {
    let (hash, ns) = field.split_once(':')?;
    let hash = u64::from_str_radix(hash, 16).ok()?;
    Some((AppHash(hash), parse_ns(ns)?))
}

fn parse_ns(field: &str) -> Option<i64> {
    i64::try_from(parse_number(field)?).ok()
}

/// What each App did as the line holds it, each after a space.
struct AppsText<'a>(&'a [(AppHash, i64)]);

impl Display for AppsText<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for (AppHash(hash), ns) in self.0 {
            write!(formatter, " {hash:016x}:{ns}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
