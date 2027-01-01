//! The stretches of a line in which it stood out, by rules that say from where it does until it no
//! longer does. The list of what happened and the count of what keeps coming back both find theirs
//! here, so that neither tells of a stretch the other does not know.
use std::ops::Range;

use num_traits::ToPrimitive;

use crate::charts::facts::{LineStretch, seconds_f32};
use crate::charts::states::FANS_FAST_RPM;

/// From where a line stands out until it no longer does. It goes on through `gap` bins under
/// `off`, or as many minutes where bins are longer, so work that pauses for breath is told once.
#[derive(Clone, Copy)]
pub(crate) struct Rule {
    pub(crate) on: f32,
    pub(crate) off: f32,
    pub(crate) gap: usize,
}

/// In percent of the whole processor, more than an app takes while a person only looks at it.
pub(crate) const WORKED: Rule = Rule {
    on: 20.0,
    off: 10.0,
    gap: 3,
};
/// In percent of the whole processor or of the graphics.
pub(crate) const HALF_BUSY: Rule = Rule {
    on: 50.0,
    off: 25.0,
    gap: 3,
};
/// In megabytes a second.
pub(crate) const DISK_BUSY: Rule = Rule {
    on: 120.0,
    off: 60.0,
    gap: 2,
};
pub(crate) const NETWORK_BUSY: Rule = Rule {
    on: 3.0,
    off: 1.0,
    gap: 2,
};
pub(crate) const MEMORY_GREW: Rule = Rule {
    on: 4.0,
    off: 2.0,
    gap: 2,
};
/// Ends over the fastest speed any Mac's fans rest at, so a rest parts two of them.
pub(crate) const FANS_SPUN_UP: Rule = Rule {
    on: FANS_FAST_RPM,
    off: 2_400.0,
    gap: 4,
};
/// Of a verdict of macOS, which stands out from the first second it is not the calm one, so a bin
/// that holds one such second counts whole. Work in bouts lifts it again and again for as long as
/// it goes on, which is one thing to tell.
pub(crate) const PRESSED: Rule = Rule {
    on: 0.01,
    off: 0.01,
    gap: 10,
};
/// Of a line that is one while the Mac is quiet and zero while it is not.
pub(crate) const QUIET: Rule = Rule {
    on: 0.9,
    off: 0.6,
    gap: 1,
};
/// How far back the memory in use is compared with what it was.
const GROWTH_SECONDS: u64 = 300;

/// A range of this many bins or more has them this long, so one busy second in a minute of rest
/// does not stand out. A shorter range has shorter ones, but at least as long as the least.
const BINS: u64 = 30;
const BIN_SECONDS_MIN: u64 = 5;
const BIN_SECONDS_MAX: u64 = 60;

/// How far into its first and last bin a stretch reaches, as a part of what makes it stand out.
const EDGE_SHARE: f32 = 0.6;

/// The stretches of `range` in which `reads` stood out by `rule`, from the first reading that
/// did to the last. A bin that was mostly not read ends one, since nobody knows what went on.
pub(crate) fn stretches(reads: &[LineStretch], range: &Range<u64>, rule: Rule) -> Vec<Range<u64>> {
    let bins = Bins::of(reads, range);
    let gap = bins.gap(rule);
    let mut found = Vec::new();
    let mut open: Option<Range<usize>> = None;
    for (index, mean) in bins.means.iter().enumerate() {
        let quiet = open.as_ref().map_or(0, |bins| index - bins.end);
        if mean.is_none() || quiet > gap {
            found.extend(open.take());
        }
        let Some(mean) = mean else {
            continue;
        };
        match &mut open {
            None if *mean >= rule.on => open = Some(index..index + 1),
            Some(bins) if *mean >= rule.off => bins.end = index + 1,
            _ => {}
        }
    }
    found.extend(open);

    let found = found.into_iter().map(|of| {
        let first = bins.seconds(of.start).start.max(range.start);
        let last = bins.seconds(of.end - 1).end.min(range.end);
        stretches_trimmed(reads, first..last, rule)
    });
    found.collect()
}

/// `seconds` from the first of `reads` that comes near standing out to the last that still does.
fn stretches_trimmed(reads: &[LineStretch], seconds: Range<u64>, rule: Rule) -> Range<u64> {
    let reads = within(reads, &seconds);
    let first = reads.iter().find(|read| read.value >= rule.on * EDGE_SHARE);
    let mut newest_first = reads.iter().rev();
    let last = newest_first.find(|read| read.value >= rule.off * EDGE_SHARE);
    let start = first.map_or(seconds.start, |read| read.seconds.start);
    let end = last.map_or(seconds.end, |read| read.seconds.end);
    let start = start.max(seconds.start);
    start..end.min(seconds.end).max(start + 1)
}

/// The mean of a line over each of the equal bins its range falls in. They stand where they would
/// for any range, so a stretch keeps its words while the range follows the newest second.
struct Bins {
    /// How long each is.
    length: u64,
    /// The place of the first among all there are.
    first: u64,
    /// None for one that was mostly not read.
    means: Vec<Option<f32>>,
}

impl Bins {
    fn of(reads: &[LineStretch], range: &Range<u64>) -> Self {
        assert!(range.start < range.end);
        let asked = (range.end - range.start) / BINS;
        let asked = asked.clamp(BIN_SECONDS_MIN, BIN_SECONDS_MAX);
        // A long range is read in spans, and a bin shorter than one would hold none.
        let read = reads
            .iter()
            .map(|read| read.seconds.end - read.seconds.start);
        let length = read.max().unwrap_or(1).max(asked);
        let first = range.start / length;
        let count = (range.end - 1) / length - first + 1;
        let Some(count) = count.to_usize() else {
            unreachable!("a range shorter than the recording has bins that fit in memory");
        };

        let mut sums = vec![(0.0_f32, 0_u64); count];
        for read in reads {
            let place = (read.seconds.start / length).checked_sub(first);
            let place = place.and_then(|place| place.to_usize());
            let Some((sum, covered)) = place.and_then(|place| sums.get_mut(place)) else {
                continue;
            };
            *sum += read.value * seconds_f32(read.recorded);
            *covered += read.recorded;
        }
        let means = sums
            .into_iter()
            .map(|(sum, covered)| (covered * 2 >= length).then(|| sum / seconds_f32(covered)));
        Self {
            length,
            first,
            means: means.collect(),
        }
    }

    /// How many bins `rule` lets pass, fewer where one is longer than a minute.
    fn gap(&self, rule: Rule) -> usize {
        let shorter = self.length.div_ceil(BIN_SECONDS_MAX).to_usize();
        rule.gap / shorter.unwrap_or(usize::MAX)
    }

    fn seconds(&self, index: usize) -> Range<u64> {
        let Some(index) = index.to_u64() else {
            unreachable!("a bin's place fits in 64 bits");
        };
        let start = (self.first + index) * self.length;
        start..start + self.length
    }
}

/// Each time what `reads` give grew by enough to tell over wall seconds `range`, from the last
/// reading as low as where it began to the first as high as where it ended.
pub(crate) fn rises(reads: &[LineStretch], range: &Range<u64>) -> Vec<(LineStretch, LineStretch)> {
    let mut rises = Vec::new();
    let mut told = range.start;
    for seconds in stretches(&grown(reads, range), range, MEMORY_GREW) {
        // The last reading of the rise before it is the first this one may have begun from.
        let from = seconds.start.saturating_sub(GROWTH_SECONDS).max(told);
        told = seconds.end - 1;
        let rise = rise(within(reads, &(from..seconds.end)));
        let rise = rise.filter(|(low, high)| high.value - low.value >= MEMORY_GREW.on);
        rises.extend(rise.map(|(low, high)| (low.clone(), high.clone())));
    }
    rises
}

/// How far each of `reads` stands over the lowest of the minutes before it.
fn grown(reads: &[LineStretch], range: &Range<u64>) -> Vec<LineStretch> {
    let mut grown = Vec::with_capacity(reads.len());
    // The readings that may still be the lowest of the minutes before a later one, lowest first,
    // so each is looked at twice however many readings those minutes hold.
    let mut lows = std::collections::VecDeque::<&LineStretch>::new();
    for read in within(reads, range) {
        while lows.back().is_some_and(|low| low.value >= read.value) {
            lows.pop_back();
        }
        lows.push_back(read);
        // One reading before this one stays, where each covers more than the minutes compared.
        while lows.len() > 2 && lows[0].seconds.end + GROWTH_SECONDS <= read.seconds.start {
            lows.pop_front();
        }
        grown.push(LineStretch {
            value: read.value - lows[0].value,
            ..read.clone()
        });
    }
    grown
}

/// Two lines read at the same seconds, added up. A second only one was read in counts for neither.
pub(crate) fn summed(left: &[LineStretch], right: &[LineStretch]) -> Vec<LineStretch> {
    let mut others = right.iter().peekable();
    let summed = left.iter().filter_map(|read| {
        while others
            .next_if(|other| other.seconds.start < read.seconds.start)
            .is_some()
        {}
        let other = others.next_if(|other| other.seconds == read.seconds)?;
        Some(LineStretch {
            seconds: read.seconds.clone(),
            recorded: read.recorded.min(other.recorded),
            value: read.value + other.value,
        })
    });
    summed.collect()
}

/// Those of `reads` that reach into `seconds`.
pub(crate) fn within<'a>(reads: &'a [LineStretch], seconds: &Range<u64>) -> &'a [LineStretch] {
    &reads[places(reads, seconds)]
}

/// The places of those of `reads` that reach into `seconds`.
pub(crate) fn places(reads: &[LineStretch], seconds: &Range<u64>) -> Range<usize> {
    let from = reads.partition_point(|read| read.seconds.end <= seconds.start);
    let to = reads.partition_point(|read| read.seconds.start < seconds.end);
    from..to
}

/// How many of `seconds` the reading `read`, which reaches into them, covers.
pub(crate) fn covered(read: &LineStretch, seconds: &Range<u64>) -> u64 {
    read.seconds.end.min(seconds.end) - read.seconds.start.max(seconds.start)
}

pub(crate) fn mean(reads: &[LineStretch], seconds: &Range<u64>) -> Option<f32> {
    let (mut sum, mut read_seconds) = (0.0, 0);
    for read in within(reads, seconds) {
        let read_of_it = covered(read, seconds).min(read.recorded);
        sum += read.value * seconds_f32(read_of_it);
        read_seconds += read_of_it;
    }
    (read_seconds > 0).then(|| sum / seconds_f32(read_seconds))
}

/// The highest of `reads` over `seconds`, the first of several as high.
pub(crate) fn highest(reads: &[LineStretch], seconds: &Range<u64>) -> Option<LineStretch> {
    let reads = within(reads, seconds).iter().rev();
    reads
        .max_by(|left, right| left.value.total_cmp(&right.value))
        .cloned()
}

/// The most `reads` rose, from the last reading as low as where it began to the first as high as
/// where it ended.
fn rise(reads: &[LineStretch]) -> Option<(&LineStretch, &LineStretch)> {
    let mut low = reads.first()?;
    let mut most = (low, low);
    for read in reads {
        if read.value <= low.value {
            low = read;
        }
        if read.value - low.value > most.1.value - most.0.value {
            most = (low, read);
        }
    }
    Some(most)
}
