//! The minutes of an hour without a file, added up as they are read. A read of spans longer than a
//! minute keeps a few points of each App from an hour's file and would keep sixty from its
//! minutes, so a day of them, as after an update that writes every hour's file again, would pass
//! what a read may hold, and so would a day that ends late in an hour.
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use super::joined::{Taken, Unread};
use super::{
    Asked, Coverage, DayListing, Decoding, FileDecoder, FileOwners, Listed, Plan, Reader, Spans,
    SummarizedFile, SummaryRead,
};
use crate::ReadError;
use crate::level::Level;
use crate::names::FileName;
use crate::period::Period;
use crate::read::minute_seconds;
use crate::read::open_cache::SharedBudget;

/// The minutes a thread holds before it adds them to those before them: those of the shortest span
/// longer than one.
const WAITING_MAX: usize = 10;

/// Sealed files a read takes as one.
pub(super) enum Together {
    Alone(FileName),
    Minutes(Minutes),
}

/// Minutes a read adds up.
pub(super) struct Minutes {
    /// The wall seconds they lie in, an hour or ten minutes of one.
    seconds: Range<u64>,
    /// In their order, since a directory lists its files in none.
    names: Vec<FileName>,
}

/// The sealed files `names` that a read of `plan` takes, each alone but the minutes of an hour,
/// which stand together where the read adds them up. Those of the range's last hour stand together
/// by ten minutes, and its newest ten minutes each alone, since a minute joins these every minute
/// and those it joined would all be read again.
pub(super) fn minutes_together(plan: &Plan, names: &[FileName]) -> Vec<Together> {
    let start = |name: &FileName| match *name {
        FileName::Minute { wall_minute, .. } => Some(minute_seconds(wall_minute).start),
        _ => None,
    };
    let newest = names.iter().filter_map(start).max();
    let mut alone = Vec::with_capacity(names.len());
    let mut stretches = BTreeMap::<u64, Minutes>::new();
    for &name in names {
        let second = start(&name).filter(|_| plan.level() > Level::Minute);
        let seconds = (second.zip(newest))
            .and_then(|(second, newest)| minutes_together_seconds(plan, second, newest));
        let Some(seconds) = seconds else {
            alone.push(name);
            continue;
        };
        let minutes = stretches.entry(seconds.start).or_insert_with(|| Minutes {
            seconds,
            names: Vec::new(),
        });
        minutes.names.push(name);
    }

    // The most to read goes first, so a read does not end with one thread at work.
    let stretches = stretches.into_values().map(|mut minutes| {
        minutes.names.sort_unstable();
        match minutes.names.as_slice() {
            &[name] => Together::Alone(name),
            _ => Together::Minutes(minutes),
        }
    });
    stretches
        .chain(alone.into_iter().map(Together::Alone))
        .collect()
}

/// The wall seconds whose minutes a read of `plan` adds that of second `second` to, none where it
/// stands alone, as where the read's newest minute, that of second `newest`, lies in the same ten.
fn minutes_together_seconds(plan: &Plan, second: u64, newest: u64) -> Option<Range<u64>> {
    let stretch = |level: Level| {
        let width = level.span_seconds();
        let start = second.strict_sub(second.strict_rem(width));
        start..start.strict_add(width)
    };
    let hour = stretch(Level::Hour);
    if hour.end < plan.seconds().end {
        return Some(hour);
    }

    let ten_minutes = stretch(Level::TenMinutes);
    (!ten_minutes.contains(&newest)).then_some(ten_minutes)
}

impl Minutes {
    /// Those `file` is made from, which a read added up.
    pub(super) fn of(file: &SummarizedFile) -> Self {
        assert!(file.coverage.inode.is_none());
        let sources = file.coverage.sources.iter();
        Self {
            seconds: file.spans.seconds.clone(),
            names: sources.map(|&(name, _)| name).collect(),
        }
    }
}

impl SummarizedFile {
    /// What `minutes` add up to for a read of `plan`, before any of them is in. It has the name of
    /// their hour, which a file made from them would have.
    fn of_minutes(minutes: &Minutes, plan: &Plan, asked: Asked<'_>) -> Self {
        let name = FileName::Hour {
            // Floors to the hour.
            wall_hour: minutes.seconds.start.strict_div(Period::Hour.seconds()),
            stamp: 0,
        };
        let mut spans = Spans::of(plan.level(), minutes.seconds.clone(), asked);
        spans.kept_from = plan.stamp_kept_min;
        spans.first_stamp = u64::MAX;
        Self {
            name,
            level: plan.spans_level(&name),
            spans,
            coverage: Coverage {
                inode: None,
                sources: Vec::new(),
                apart: Vec::new(),
                places: 0,
                complete: true,
            },
        }
    }

    /// Whether this minute can be added to others: it read whole, so no open file has more of it,
    /// and the retention period cuts none of it, which it cuts more of by the next read.
    fn adds_up(&self) -> bool {
        self.spans.whole() && !self.spans.cut
    }

    /// Adds `minutes` to those before them.
    fn add(&mut self, minutes: &[Self]) -> Result<(), ReadError> {
        for minute in minutes {
            let Some(inode) = minute.coverage.inode else {
                unreachable!("a minute read has a file");
            };
            self.spans.take(&minute.spans)?;
            self.spans.first_stamp = self.spans.first_stamp.min(minute.spans.first_stamp);
            self.coverage.sources.push((minute.name, inode));
        }
        FileOwners::together(&mut self.spans.owners, self.spans.level)
    }

    /// Whether this is what `minutes`, which the listing holds, add up to for a read of the plan,
    /// which leaves out what it does not ask of any more.
    fn stands_for(&self, (listing, plan): (&DayListing<'_>, &Plan), minutes: &Minutes) -> bool {
        let coverage = &self.coverage;
        self.spans.seconds == minutes.seconds
            && self.stands(listing, plan, self.name)
            && self.spans.level <= plan.level()
            && (self.spans.rows.is_empty() || self.rows_reach(plan))
            && minutes.names.iter().all(|minute| {
                let source = |(name, _): &(FileName, u64)| name == minute;
                coverage.sources.iter().any(source) || coverage.apart.contains(minute)
            })
    }
}

impl Reader {
    /// What the last read made of `minutes` where it still stands, or else what to read of them,
    /// and those of them that stand apart from it.
    pub(super) fn minutes_kept(
        &mut self,
        listed: Listed<'_>,
        minutes: Minutes,
    ) -> (Result<SummarizedFile, Unread>, Vec<FileName>) {
        let (listing, plan, asked) = listed;
        let stands = |file: &SummarizedFile| {
            // A minute that stood apart can add up where a read asks for nothing it lost.
            let alike = file.coverage.apart.is_empty() || file.spans.asked() == asked;
            file.coverage.inode.is_none() && alike && file.stands_for((listing, plan), &minutes)
        };
        match self.summarized_take(asked, stands) {
            Some(Taken::Whole(file)) => {
                let apart = file.coverage.apart.clone();
                (Ok(Arc::unwrap_or_clone(file)), apart)
            }
            Some(Taken::Lacking(file, lacking)) => {
                let apart = file.coverage.apart.clone();
                (Err(Unread::Joining(file, lacking)), apart)
            }
            None => (Err(Unread::Minutes(minutes)), Vec::new()),
        }
    }
}

impl FileDecoder {
    /// Reads `minutes` into one summary, and those that cannot be added to it each into its own.
    /// None of them counts where they add up to more than a sum holds, which only a file a hand or
    /// a fault made does.
    pub(super) fn summary_minutes(
        &mut self,
        minutes: &Minutes,
        listed: Listed<'_>,
        decoding: Decoding<'_>,
    ) -> Vec<SummaryRead> {
        let (_, plan, asked) = listed;
        let rows = decoding.rows;
        let refused = |error| {
            let read = |&name: &FileName| SummaryRead::failed(name, error);
            minutes.names.iter().map(read).collect()
        };
        // The rows of the minutes last until they are added, so only those they add up to count.
        let passing = SharedBudget::new(usize::MAX);
        let passing = Decoding {
            rows: &passing,
            ..decoding
        };
        let mut together = SummarizedFile::of_minutes(minutes, plan, asked);
        let mut waiting = Vec::with_capacity(WAITING_MAX);
        let mut reads = Vec::new();
        for some in minutes.names.chunks(WAITING_MAX) {
            for &name in some {
                if let Err(error) = rows.check() {
                    return refused(error);
                }
                let read = self.summary_opened(name, listed, passing);
                match read.file {
                    Ok(minute) if minute.adds_up() => waiting.push(minute),
                    file => {
                        together.coverage.apart.push(name);
                        reads.push(SummaryRead { file, ..read });
                    }
                }
            }
            if let Err(error) = together.add(&waiting) {
                return refused(error);
            }
            waiting.clear();
        }
        if together.coverage.sources.is_empty() {
            return reads;
        }
        for owners in &together.spans.owners {
            if let Err(error) = rows.charge(owners.rows_bytes()) {
                return refused(error);
            }
        }
        reads.insert(0, SummaryRead::taken(together));
        reads
    }
}
