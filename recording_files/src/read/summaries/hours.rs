//! The minutes of an hour without a file, added up as they are read. A read of spans longer than a
//! minute keeps a few points of each App from an hour's file and would keep sixty from its
//! minutes, so a day of them, as after an update that writes every hour's file again, would pass
//! what a read may hold.
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::Arc;

use super::{
    Asked, Coverage, DayListing, Decoding, FileDecoder, FileOwners, Listed, Plan, Reader, Spans,
    SummarizedFile, SummaryRead, Taken,
};
use crate::ReadError;
use crate::level::Level;
use crate::names::FileName;
use crate::period::Period;
use crate::read::open_cache::SharedBudget;

/// The minutes a thread holds before it adds them to those before them: those of the shortest span
/// longer than one.
const WAITING_MAX: usize = 10;

/// The sealed files `names` that a read of `plan` takes, each alone but the minutes of an hour,
/// which stand together where the read adds them up. It leaves the range's last hour as it is,
/// since a minute joins that one every minute, and it holds no more than an hour of them.
pub(super) fn hours_together(plan: &Plan, names: &[FileName]) -> Vec<Vec<FileName>> {
    let hours_end = plan.seconds().end.div_ceil(Period::Hour.seconds());
    let mut together: Vec<Vec<FileName>> = Vec::with_capacity(names.len());
    let mut places = BTreeMap::<u64, usize>::new();
    for &name in names {
        let hour = match name {
            FileName::Minute { wall_minute, .. } if plan.level() > Level::Minute => {
                Some(wall_minute / 60) // floors to the hour
            }
            _ => None,
        };
        let Some(hour) = hour.filter(|hour| hour.strict_add(1) < hours_end) else {
            together.push(vec![name]);
            continue;
        };
        match places.entry(hour) {
            Entry::Occupied(place) => together[*place.get()].push(name),
            Entry::Vacant(place) => {
                place.insert(together.len());
                together.push(vec![name]);
            }
        }
    }
    // A directory lists its files in no order.
    for minutes in &mut together {
        minutes.sort_unstable();
    }
    together
}

impl SummarizedFile {
    /// What the minutes of the hour of `minute` add up to for a read of `plan`, before any of them
    /// is in.
    fn of_hour(minute: &FileName, plan: &Plan, asked: Asked<'_>) -> Self {
        let FileName::Minute { wall_minute, .. } = *minute else {
            unreachable!("only minutes are added up");
        };
        let name = FileName::Hour {
            wall_hour: wall_minute / 60, // floors to the hour
            stamp: 0,
        };
        let seconds = super::read_summaries_listed_seconds(&name);
        let mut spans = Spans::of(plan.level(), seconds, asked);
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

    /// Whether this minute can be added to others of its hour: it read whole, so no open file has
    /// more of it, and the retention period cuts none of it, which it cuts more of by the next
    /// read.
    fn adds_up(&self) -> bool {
        self.spans.whole() && !self.spans.cut
    }

    /// Adds `minutes` to this hour.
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

    /// Whether this is what `minutes`, those of one hour that the listing holds, add up to for a
    /// read of the plan, which leaves out what it does not ask of any more.
    fn stands_for(&self, (listing, plan): (&DayListing<'_>, &Plan), minutes: &[FileName]) -> bool {
        let coverage = &self.coverage;
        self.stands(listing, plan, self.name)
            && self.spans.level <= plan.level()
            && (self.spans.rows.is_empty() || self.rows_reach(plan))
            && minutes.iter().all(|minute| {
                let source = |(name, _): &(FileName, u64)| name == minute;
                coverage.sources.iter().any(source) || coverage.apart.contains(minute)
            })
    }
}

impl Reader {
    /// What the last read made of `minutes`, those of one hour, where it still stands.
    pub(super) fn hour_kept(
        &mut self,
        listed: Listed<'_>,
        minutes: &[FileName],
    ) -> Option<SummarizedFile> {
        let (listing, plan, asked) = listed;
        let stands = |file: &SummarizedFile| {
            file.coverage.inode.is_none() && file.stands_for((listing, plan), minutes)
        };
        match self.summarized_take(asked, stands)? {
            Taken::Whole(file) => Some(Arc::unwrap_or_clone(file)),
            // Its minutes are read again, since what each of them lacks is no less of them all.
            Taken::Lacking(..) => None,
        }
    }
}

impl FileDecoder {
    /// Reads `minutes`, those of one hour, into one summary, and those that cannot be added to it
    /// each into its own. None of the hour counts where it adds up to more than a sum holds, which
    /// only a file a hand or a fault made does.
    pub(super) fn summary_hour(
        &mut self,
        minutes: &[FileName],
        listed: Listed<'_>,
        decoding: Decoding<'_>,
    ) -> Vec<SummaryRead> {
        let (_, plan, asked) = listed;
        let rows = decoding.rows;
        let refused = |error| {
            let read = |&name: &FileName| SummaryRead::failed(name, error);
            minutes.iter().map(read).collect()
        };
        // The rows of the minutes last until they are added, so only the hour's count.
        let passing = SharedBudget::new(usize::MAX);
        let passing = Decoding {
            rows: &passing,
            ..decoding
        };
        let mut hour = SummarizedFile::of_hour(&minutes[0], plan, asked);
        let mut waiting = Vec::with_capacity(WAITING_MAX);
        let mut reads = Vec::new();
        for some in minutes.chunks(WAITING_MAX) {
            for &name in some {
                if let Err(error) = rows.check() {
                    return refused(error);
                }
                let read = self.summary_opened(name, listed, passing);
                match read.file {
                    Ok(minute) if minute.adds_up() => waiting.push(minute),
                    file => {
                        hour.coverage.apart.push(name);
                        reads.push(SummaryRead { file, ..read });
                    }
                }
            }
            if let Err(error) = hour.add(&waiting) {
                return refused(error);
            }
            waiting.clear();
        }
        if hour.coverage.sources.is_empty() {
            return reads;
        }
        for owners in &hour.spans.owners {
            if let Err(error) = rows.charge(owners.rows_bytes()) {
                return refused(error);
            }
        }
        reads.insert(0, SummaryRead::taken(hour));
        reads
    }
}
