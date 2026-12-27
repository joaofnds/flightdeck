//! What happened: the stretches of the range where something stood out, who did it where the
//! recording says who, and the long quiet ones. This file finds them in the lines the graphs draw
//! and says each in words. It draws nothing.
use std::ops::Range;

use num_traits::ToPrimitive;

use crate::charts::facts::{LineStretch, seconds_f32, share};
use crate::charts::states::{FANS_FAST_RPM, StateRow};
use crate::live_board_format::Format;

/// A stretch that stood out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Happening {
    pub(crate) seconds: Range<u64>,
    pub(crate) title: String,
    /// What is said of it, the most telling first, so a narrow module leaves out the last.
    pub(crate) details: Vec<String>,
}

impl Happening {
    pub(crate) fn detail(&self) -> String {
        self.details.join(", ")
    }
}

/// What one line of a graph read over the range, each reading over the seconds it alone covers.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Line {
    pub(crate) name: String,
    pub(crate) reads: Vec<LineStretch>,
}

/// The lines things stand out in. One without a reading has none to stand out.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Lines {
    /// In cores, that of each App the graph draws apart.
    pub(crate) processor_apps: Vec<Line>,
    pub(crate) processor: Line,
    /// In megabytes a second.
    pub(crate) disk_apps: Vec<Line>,
    pub(crate) disk: Line,
    pub(crate) received: Line,
    pub(crate) sent: Line,
    /// In gigabytes.
    pub(crate) memory_apps: Vec<Line>,
    pub(crate) memory: Line,
    /// Whose memory that is where it is one App's or process's, none where it is the whole Mac's.
    pub(crate) memory_of: Option<String>,
    /// What the Mac has installed, none before a file says it.
    pub(crate) memory_all: Option<f32>,
    /// In revolutions a minute.
    pub(crate) fans: Line,
    /// The processor's, in degrees.
    pub(crate) heat: Line,
    /// The place of macOS's verdict among the states of its row, zero while nothing is wrong.
    pub(crate) memory_pressure: Line,
    pub(crate) heat_pressure: Line,
}

/// From where a line stands out until it no longer does. It goes on through `gap` bins under
/// `off`, or as many minutes where bins are longer, so work that pauses for breath is told once.
#[derive(Clone, Copy)]
struct Rule {
    on: f32,
    off: f32,
    gap: usize,
}

/// More than an app takes while a person only looks at it.
const WORKED: Rule = Rule {
    on: 4.0,
    off: 2.0,
    gap: 3,
};
const DISK_BUSY: Rule = Rule {
    on: 120.0,
    off: 60.0,
    gap: 2,
};
const NETWORK_BUSY: Rule = Rule {
    on: 3.0,
    off: 1.0,
    gap: 2,
};
const MEMORY_GREW: Rule = Rule {
    on: 4.0,
    off: 2.0,
    gap: 2,
};
/// Ends over the fastest speed any Mac's fans rest at, so a rest parts two of them.
const FANS_SPUN_UP: Rule = Rule {
    on: FANS_FAST_RPM,
    off: 2_400.0,
    gap: 4,
};
/// Of a verdict of macOS, which stands out from the first second it is not the calm one, so a bin
/// that holds one such second counts whole. Work in bouts lifts it again and again for as long as
/// it goes on, which is one thing to tell.
const PRESSED: Rule = Rule {
    on: 0.01,
    off: 0.01,
    gap: 10,
};
/// Of a line that is one while the Mac is quiet and zero while it is not.
const QUIET: Rule = Rule {
    on: 0.9,
    off: 0.6,
    gap: 1,
};
/// The cores under which the Mac counts as quiet.
const QUIET_CORES: f32 = 0.8;
/// The shortest quiet worth telling, since every Mac rests between two pieces of work.
const QUIET_SECONDS_MIN: u64 = 40 * 60;
/// How far back the memory in use is compared with what it was.
const GROWTH_SECONDS: u64 = 300;

/// A range of this many bins or more has them this long, so one busy second in a minute of rest
/// does not stand out. A shorter range has shorter ones, but at least as long as the least.
const BINS: u64 = 30;
const BIN_SECONDS_MIN: u64 = 5;
const BIN_SECONDS_MAX: u64 = 60;

/// The longest reading said to be a highest.
const HIGHEST_SECONDS_MAX: u64 = 10;

/// How far into its first and last bin a stretch reaches, as a part of what makes it stand out.
const EDGE_SHARE: f32 = 0.6;
/// The part of what the whole Mac did from which one App is said to have done it.
const LED_SHARE_MIN: f32 = 0.5;

/// What stood out in `lines` over wall seconds `range`, the newest first.
pub(crate) fn happened(lines: &Lines, range: &Range<u64>) -> Vec<Happening> {
    let mut happenings = Vec::new();
    for app in &lines.processor_apps {
        let stretches = stretches(&app.reads, range, WORKED);
        happenings.extend(stretches.into_iter().map(|seconds| Happening {
            title: format!("{} worked hard", app.name),
            details: usual_and_most(&app.reads, &seconds, Format::Cores),
            seconds,
        }));
    }
    for seconds in stretches(&lines.disk.reads, range, DISK_BUSY) {
        happenings.push(disk_busy(lines, seconds));
    }
    let moved = summed(&lines.received.reads, &lines.sent.reads);
    for seconds in stretches(&moved, range, NETWORK_BUSY) {
        happenings.push(network_busy(lines, &moved, seconds));
    }
    let mut told = range.start;
    for seconds in stretches(&grown(&lines.memory.reads, range), range, MEMORY_GREW) {
        // The last reading of the rise before it is the first this one may have begun from.
        let from = seconds.start.saturating_sub(GROWTH_SECONDS).max(told);
        told = seconds.end - 1;
        happenings.extend(memory_grew(lines, &(from..seconds.end)));
    }
    for seconds in stretches(&lines.fans.reads, range, FANS_SPUN_UP) {
        happenings.push(fans_spun_up(lines, seconds));
    }
    for seconds in stretches(&lines.memory_pressure.reads, range, PRESSED) {
        happenings.extend(memory_pressed(lines, seconds));
    }
    for seconds in stretches(&lines.heat_pressure.reads, range, PRESSED) {
        happenings.extend(heat_pressed(lines, seconds));
    }
    happenings.extend(quiet(&lines.processor.reads, range));
    happenings.sort_by_key(|happening| std::cmp::Reverse(happening.seconds.start));
    happenings
}

fn disk_busy(lines: &Lines, seconds: Range<u64>) -> Happening {
    let whole = mean(&lines.disk.reads, &seconds).unwrap_or(0.0);
    let ahead = ahead(&lines.disk_apps, &seconds);
    let rates = usual_and_most(&lines.disk.reads, &seconds, Format::Rate);
    match ahead {
        Some((app, moved)) if share(moved, whole) >= LED_SHARE_MIN => Happening {
            seconds,
            title: format!("{} kept the disk busy", app.name),
            details: rates,
        },
        _ => {
            let ahead = ahead.map(|ahead| ahead_said(ahead, Format::Rate));
            Happening {
                seconds,
                title: "The disk was busy".into(),
                details: rates.into_iter().chain(ahead).collect(),
            }
        }
    }
}

/// The App of `apps` that did the most over `seconds`, and how much on average, none where none
/// did anything.
fn ahead<'a>(apps: &'a [Line], seconds: &Range<u64>) -> Option<(&'a Line, f32)> {
    let did = apps
        .iter()
        .filter_map(|app| Some((app, mean(&app.reads, seconds)?)));
    let most = did.max_by(|(_, left), (_, right)| left.total_cmp(right));
    most.filter(|(_, most)| *most > 0.0)
}

fn ahead_said((app, did): (&Line, f32), format: Format) -> String {
    format!("with {} ahead at {}", app.name, format.reading(Some(did)))
}

fn network_busy(lines: &Lines, moved: &[LineStretch], seconds: Range<u64>) -> Happening {
    let received = mean(&lines.received.reads, &seconds).unwrap_or(0.0);
    let sent = mean(&lines.sent.reads, &seconds).unwrap_or(0.0);
    let title = if received >= sent {
        "A large download"
    } else {
        "A large upload"
    };
    let mut details = usual_and_most(moved, &seconds, Format::Rate);
    details.push("app not recorded".into());
    Happening {
        seconds,
        title: title.into(),
        details,
    }
}

/// The most the memory in use rose over `seconds`, none where that is too little to tell.
fn memory_grew(lines: &Lines, seconds: &Range<u64>) -> Option<Happening> {
    let (low, high) = rise(within(&lines.memory.reads, seconds))?;
    let growth = high.value - low.value;
    if growth < MEMORY_GREW.on {
        return None;
    }
    let seconds = low.seconds.start..high.seconds.end;

    let grew = |app: &Line| {
        let at = |wanted: &LineStretch| mean(&app.reads, &wanted.seconds);
        Some(at(high)? - at(low)?)
    };
    let apps = lines.memory_apps.iter();
    let apps = apps.filter_map(|app| Some((app, grew(app)?)));
    let leader = apps.max_by(|(_, left), (_, right)| left.total_cmp(right));
    let leader = leader.filter(|(_, grew)| share(*grew, growth) >= LED_SHARE_MIN);
    let leader = leader.filter(|_| lines.memory_of.is_none());

    let reached = match lines.memory_all {
        Some(all) => format!(
            "Reached {} of {}",
            Format::Gigabytes.short(Some(high.value)),
            Format::Gigabytes.limit(all)
        ),
        None => format!("Reached {}", Format::Gigabytes.reading(Some(high.value))),
    };
    let whose = leader.map(|(app, grew)| {
        let grew = Format::Gigabytes.reading(Some(grew));
        format!("with {} up by {grew}", app.name)
    });
    let memory = match &lines.memory_of {
        Some(name) => format!("{name}'s memory"),
        None => "Memory".into(),
    };
    let growth = Format::Gigabytes.reading(Some(growth));
    Some(Happening {
        seconds,
        title: format!("{memory} grew by {growth}"),
        details: std::iter::once(reached).chain(whose).collect(),
    })
}

/// Names the App that was ahead and does not blame it, since fans follow the heat of everything.
fn fans_spun_up(lines: &Lines, seconds: Range<u64>) -> Happening {
    let speed = most_or_usual(&lines.fans.reads, &seconds, |speed| {
        Format::Fans.reading(Some(speed))
    });
    let ahead = ahead(&lines.processor_apps, &seconds);
    // One App looked at alone is ahead of no other.
    let ahead = ahead.filter(|_| lines.memory_of.is_none());
    let ahead = ahead.map(|ahead| ahead_said(ahead, Format::Cores));
    Happening {
        title: "The fans spun up".into(),
        details: sentence([speed, ahead, hottest(lines, &seconds)]),
        seconds,
    }
}

/// What macOS thought of the memory over `seconds`, none where it had no complaint.
fn memory_pressed(lines: &Lines, seconds: Range<u64>) -> Option<Happening> {
    let verdict = StateRow::MemoryPressure;
    let word = worst(&lines.memory_pressure.reads, &seconds, verdict)?;
    let used = most_or_usual(&lines.memory.reads, &seconds, |used| {
        match lines.memory_all {
            Some(all) => format!(
                "{} of {} in use",
                Format::Gigabytes.short(Some(used)),
                Format::Gigabytes.limit(all)
            ),
            None => format!("{} in use", Format::Gigabytes.reading(Some(used))),
        }
    });
    // What one App had in use says nothing of the pressure on all of them.
    let used = used.filter(|_| lines.memory_of.is_none());
    let pressed = pressed_for(&lines.memory_pressure.reads, &seconds);
    Some(Happening {
        title: format!("Memory pressure rose to {word}"),
        details: sentence([pressed, used]),
        seconds,
    })
}

/// What macOS thought of the heat over `seconds`, none where it had no complaint.
fn heat_pressed(lines: &Lines, seconds: Range<u64>) -> Option<Happening> {
    let verdict = StateRow::HeatPressure;
    let word = worst(&lines.heat_pressure.reads, &seconds, verdict)?;
    let pressed = pressed_for(&lines.heat_pressure.reads, &seconds);
    Some(Happening {
        title: format!("Heat pressure rose to {word}"),
        details: sentence([pressed, hottest(lines, &seconds)]),
        seconds,
    })
}

/// The word of the worst state `reads` put the row `verdict` in over `seconds`.
fn worst(reads: &[LineStretch], seconds: &Range<u64>, verdict: StateRow) -> Option<String> {
    let worst = highest(reads, seconds).filter(|worst| worst.value > 0.0)?;
    let (word, _) = verdict.shown(Some(worst.value))?;
    Some(word.to_lowercase())
}

fn hottest(lines: &Lines, seconds: &Range<u64>) -> Option<String> {
    let heat = most_or_usual(&lines.heat.reads, seconds, |heat| {
        Format::Degrees.reading(Some(heat))
    })?;
    Some(format!("processor {heat}"))
}

/// The highest of `reads` over `seconds` as `said` words it, or their mean where each of them is
/// one already.
fn most_or_usual(
    reads: &[LineStretch],
    seconds: &Range<u64>,
    said: impl Fn(f32) -> String,
) -> Option<String> {
    let highest = highest(reads, seconds)?;
    if is_short(&highest) {
        return Some(format!("up to {}", said(highest.value)));
    }
    let usual = mean(reads, seconds)?;
    Some(format!("{} on average", said(usual)))
}

/// Whether `read` covers too little to hide how high the line went.
fn is_short(read: &LineStretch) -> bool {
    read.seconds.end - read.seconds.start <= HIGHEST_SECONDS_MAX
}

/// How long a verdict of macOS that `reads` give stood over the calm one within `seconds`. A read
/// of minutes gives the worst of them and not for how long, so it says nothing of that.
fn pressed_for(reads: &[LineStretch], seconds: &Range<u64>) -> Option<String> {
    if !within(reads, seconds).iter().all(is_short) {
        return None;
    }
    let pressed = part_of(reads, seconds)?;
    Some(format!("for {pressed} of it"))
}

/// How long `reads` stood over zero within `seconds`, none where that was nearly all of them.
fn part_of(reads: &[LineStretch], seconds: &Range<u64>) -> Option<String> {
    let over = within(reads, seconds).iter();
    let over = over.filter(|read| read.value > 0.0);
    let over: u64 = over.map(|read| covered(read, seconds)).sum();
    let all = seconds.end - seconds.start;
    (share(seconds_f32(over), seconds_f32(all)) < 0.95).then(|| length_text(over))
}

fn sentence<const PARTS: usize>(said: [Option<String>; PARTS]) -> Vec<String> {
    let mut said: Vec<_> = said.into_iter().flatten().collect();
    if let Some(first) = said.first_mut() {
        *first = crate::live_simple::capitalized(first);
    }
    said
}

fn quiet(processor: &[LineStretch], range: &Range<u64>) -> Vec<Happening> {
    let rested = processor.iter().map(|read| LineStretch {
        value: if read.value < QUIET_CORES { 1.0 } else { 0.0 },
        seconds: read.seconds.clone(),
    });
    let rested: Vec<_> = rested.collect();
    let stretches = stretches(&rested, range, QUIET).into_iter();
    let stretches = stretches.filter(|seconds| seconds.end - seconds.start >= QUIET_SECONDS_MIN);
    let quiet = stretches.map(|seconds| {
        let used = mean(processor, &seconds);
        Happening {
            seconds,
            title: "Quiet".into(),
            details: vec![format!("{} on average", Format::Cores.reading(used))],
        }
    });
    quiet.collect()
}

/// The mean and the highest reading of `reads` over `seconds`, in words. The highest says how long
/// it lasted, since the graph beside it draws the mean of longer spans and may not come near it.
/// One that is itself the mean of minutes hides how high the line went, so it is no highest.
fn usual_and_most(reads: &[LineStretch], seconds: &Range<u64>, format: Format) -> Vec<String> {
    let usual = format.reading(mean(reads, seconds));
    let mut said = vec![format!("{usual} on average")];
    let Some(most) = highest(reads, seconds).filter(is_short) else {
        return said;
    };
    let reached = format.reading(Some(most.value));
    if reached == usual {
        return said;
    }
    let lasted = match most.seconds.end - most.seconds.start {
        1 => "second".into(),
        several => format!("{several} seconds"),
    };
    said.push(format!("{reached} in its busiest {lasted}"));
    said
}

/// The stretches of `range` in which `reads` stood out by `rule`, from the first reading that
/// did to the last. A bin that was mostly not read ends one, since nobody knows what went on.
fn stretches(reads: &[LineStretch], range: &Range<u64>, rule: Rule) -> Vec<Range<u64>> {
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
            let seconds = read.seconds.end - read.seconds.start;
            *sum += read.value * seconds_f32(seconds);
            *covered += seconds;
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
            seconds: read.seconds.clone(),
            value: read.value - lows[0].value,
        });
    }
    grown
}

/// Two lines read at the same seconds, added up. A second only one was read in counts for neither.
fn summed(left: &[LineStretch], right: &[LineStretch]) -> Vec<LineStretch> {
    let mut others = right.iter().peekable();
    let summed = left.iter().filter_map(|read| {
        while others
            .next_if(|other| other.seconds.start < read.seconds.start)
            .is_some()
        {}
        let other = others.next_if(|other| other.seconds == read.seconds)?;
        Some(LineStretch {
            seconds: read.seconds.clone(),
            value: read.value + other.value,
        })
    });
    summed.collect()
}

/// Those of `reads` that reach into `seconds`.
fn within<'a>(reads: &'a [LineStretch], seconds: &Range<u64>) -> &'a [LineStretch] {
    let from = reads.partition_point(|read| read.seconds.end <= seconds.start);
    let to = reads.partition_point(|read| read.seconds.start < seconds.end);
    &reads[from..to]
}

/// How many of `seconds` the reading `read`, which reaches into them, covers.
fn covered(read: &LineStretch, seconds: &Range<u64>) -> u64 {
    read.seconds.end.min(seconds.end) - read.seconds.start.max(seconds.start)
}

fn mean(reads: &[LineStretch], seconds: &Range<u64>) -> Option<f32> {
    let (mut sum, mut read_seconds) = (0.0, 0);
    for read in within(reads, seconds) {
        let covered = covered(read, seconds);
        sum += read.value * seconds_f32(covered);
        read_seconds += covered;
    }
    (read_seconds > 0).then(|| sum / seconds_f32(read_seconds))
}

/// The highest of `reads` over `seconds`, the first of several as high.
fn highest(reads: &[LineStretch], seconds: &Range<u64>) -> Option<LineStretch> {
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

/// How long `seconds` are, as short as a narrow column needs it.
pub(crate) fn length_text(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds} s")
    } else if seconds < 90 * 60 {
        // Rounds to the nearest minute.
        format!("{} min", (seconds + 30) / 60)
    } else {
        format!("{:.1} h", seconds_f32(seconds) / 3600.0)
    }
}

#[cfg(test)]
#[path = "live_happened_tests.rs"]
mod tests;
