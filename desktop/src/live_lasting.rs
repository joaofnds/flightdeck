//! What is still going: an App that has kept a core busy, or kept taking memory, for hours and has
//! not stopped. What happened tells of stretches with an end, in which such an App looks no
//! different from one at work. This file finds and words them. It draws nothing.
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;

use crate::chart_axes::since_text;
use crate::charts::facts::LineStretch;
use crate::live_board_format::Format;
use crate::live_projection::{AppKeyed, app_name};
use crate::live_week::{DAY, Did, HOUR, MINUTE, Week};

/// The least recorded minutes something lasts, which is longer than most work a person waits for.
const LASTING_MINUTES_MIN: usize = 6 * 60;

/// The cores from which an App keeps one busy.
const CORES_BUSY: f32 = 0.8;
/// The cores from which it keeps more than one busy.
const CORES_SEVERAL: f32 = 1.5;
/// The longest pause in which it still does, and in which a missing reading of memory is taken for
/// the one before it.
const PAUSE_MINUTES_MAX: usize = 5;
/// The minutes at rest after which it no longer does.
const ENDED_MINUTES: usize = 1;
/// How far the newest minute recorded may lie behind the newest there is.
const LATE_SECONDS_MAX: u64 = 5 * MINUTE;
/// One minute in this many may be a pause.
const PAUSE_SHARE: usize = 20;

/// The part of the memory installed, and the gigabytes, an App has to take for it to matter. An
/// eighth of a small Mac is what a browser takes over a day.
const GROWTH_SHARE: f32 = 1.0 / 8.0;
const GROWTH_GIGABYTES: f32 = 4.0;
/// How far memory may fall back and still be growing, in gigabytes and as a part of what it is.
const FALL_GIGABYTES: f32 = 1.0;
const FALL_SHARE: f32 = 0.1;
/// The parts of the growth between which its pace is taken, to date its beginning by. Under the
/// first it cannot be told from a level that moves a little.
const PACE_SHARES: [f32; 2] = [0.1, 0.3];
/// How near the first minute read a climb begins of which nobody saw the beginning.
const UNSEEN_MINUTES_MAX: usize = 30;
/// The part of the growth each quarter of the time adds at least. One jump leaves a quarter
/// without.
const QUARTER_SHARE: f32 = 0.08;
/// The newest part of the time, one minute in this many, which adds at least this share of the
/// growth. A climb that is over adds nothing to it.
const NEWEST_MINUTES: usize = 10;
const NEWEST_SHARE: f32 = 0.025;
const QUARTERS: usize = 4;

/// The most readings of its graph.
const GRAPH_SPANS: u64 = 95;
/// The days from which a time is told in days.
const DAYS_FROM: u64 = 3;

/// What an App keeps doing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Keeps {
    /// So many cores busy, which is this part of the whole processor in percent.
    Busy { cores: f32, percent: f32 },
    /// Taking memory, of which it now has so many gigabytes.
    Taking { gigabytes: f32 },
}

/// Something that is still going.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Lasting {
    pub(crate) app: AppKeyed,
    pub(crate) keeps: Keeps,
    /// From the first minute of it to the newest.
    pub(crate) seconds: Range<u64>,
    /// The time of it somebody recorded, which leaves out what the Mac slept.
    pub(crate) recorded_seconds: u64,
    /// Whether it was going before the first minute anybody read it in.
    pub(crate) began_before: bool,
    /// What it read over equal parts of those seconds, none where nobody recorded.
    pub(crate) graph: Vec<Option<f32>>,
}

/// A program whose memory keeps growing and is more than what all others hold together.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Outgrowing {
    pub(crate) lasting: Lasting,
    gigabytes: f32,
    /// What all other programs hold.
    others_gigabytes: f32,
}

/// What is still going at the end of `week`, the memory first and the most of each before the
/// less.
pub(crate) fn still_going(week: &Week) -> Vec<Lasting> {
    let mut going = Vec::new();
    if let Some(installed) = week.newest(|hour| &hour.memory_all) {
        let growth_min = (installed * GROWTH_SHARE).max(GROWTH_GIGABYTES);
        week.each_app(Did::Memory, growth_min, |app, reads| {
            let Some((start, began_before)) = growing(reads, growth_min) else {
                return;
            };
            let gigabytes = reads.last().map_or(0.0, |last| last.value);
            let keeps = Keeps::Taking { gigabytes };
            going.push(Lasting::of(app, keeps, &reads[start..], began_before));
        });
    }
    if let Some(cores) = week.newest(|hour| &hour.cores) {
        let busy_min = CORES_BUSY * 100.0 / cores;
        week.each_app(Did::Processor, busy_min, |app, reads| {
            let Some(start) = busy(reads, busy_min) else {
                return;
            };
            let busy: Vec<f32> = reads[start..].iter().map(|read| read.value).collect();
            let percent = mean(&busy);
            let keeps = Keeps::Busy {
                cores: percent * cores / 100.0,
                percent,
            };
            going.push(Lasting::of(app, keeps, &reads[start..], start == 0));
        });
    }
    // A recorder that stopped leaves the newest minute hours behind.
    let newest = week.seconds().end.saturating_sub(LATE_SECONDS_MAX);
    going.retain(|lasting| lasting.seconds.end >= newest);
    going.sort_by(|left, right| right.order().total_cmp(&left.order()));
    going
}

/// The first of `going`, what is still going in `week`, where it holds more memory than all other
/// programs, none where they hold more.
pub(crate) fn outgrowing(week: &Week, going: &[Lasting]) -> Option<Outgrowing> {
    let lasting = going.first()?;
    let Keeps::Taking { gigabytes } = lasting.keeps else {
        return None;
    };
    let others_gigabytes = week.newest(|hour| &hour.memory_held)? - gigabytes;
    let outgrown = others_gigabytes > 0.0 && gigabytes > others_gigabytes;
    outgrown.then(|| Outgrowing {
        lasting: lasting.clone(),
        gigabytes,
        others_gigabytes,
    })
}

/// The first of `reads` from which on an App did at least `busy_min` with no more than short
/// pauses, none where that is not for hours or it is over.
fn busy(reads: &[LineStretch], busy_min: f32) -> Option<usize> {
    let mut start = reads.len();
    let mut pause = 0;
    let mut paused = 0;
    for (index, read) in reads.iter().enumerate().rev() {
        if read.value < busy_min {
            pause += 1;
            paused += 1;
            // One that ended looks like a pause without an end.
            let ended = start == reads.len() && pause > ENDED_MINUTES;
            if ended || pause > PAUSE_MINUTES_MAX {
                break;
            }
            continue;
        }
        pause = 0;
        if paused * PAUSE_SHARE <= reads.len() - index {
            start = index;
        }
    }
    lasts(reads, start).then_some(start)
}

/// The first of `reads` from which on an App took at least `growth_min` more gigabytes, a part of
/// them in each quarter of the time and in the newest of it, and whether it was growing before
/// anybody read it. None where that is not for hours.
fn growing(reads: &[LineStretch], growth_min: f32) -> Option<(usize, bool)> {
    let held = held(reads);
    let now = *held.last()?;
    let fall_max = (now * FALL_SHARE).max(FALL_GIGABYTES);
    if reads.last()?.value < now - fall_max {
        return None;
    }
    let mut least = now;
    let mut first = held.len();
    for (index, value) in held.iter().enumerate().rev() {
        if *value == 0.0 || *value > least + fall_max {
            break;
        }
        least = least.min(*value);
        first = index;
    }
    let growth = now - least;
    if growth < growth_min {
        return None;
    }

    let [slow, fast] = PACE_SHARES.map(|share| {
        let reached = least + growth * share;
        let index = held.iter().rposition(|value| *value <= reached);
        index.unwrap_or(first).max(first)
    });
    // At the pace it went from the first share to the second, it took half as long to reach the
    // first. That rounds down.
    let mut start = slow.saturating_sub((fast - slow) / 2).max(first);
    // An App first read with little memory started then.
    let seen = first > 0 && held[first] < FALL_GIGABYTES;
    let began_before = !seen && start - first <= UNSEEN_MINUTES_MAX;
    if began_before {
        start = first;
    }
    let grew = lasts(reads, start) && grew_throughout(&held[start..], growth);
    grew.then_some((start, began_before))
}

/// Whether `held` took a part of `growth` in each quarter of its time, and in the newest of it.
fn grew_throughout(held: &[f32], growth: f32) -> bool {
    let quarters = held.chunks(held.len().div_ceil(QUARTERS));
    let means: Vec<f32> = quarters.map(mean).collect();
    assert_eq!(means.len(), QUARTERS);
    let grows = |pair: &[f32]| pair[1] - pair[0] >= growth * QUARTER_SHARE;
    // Rounds up, so there is always a newest part.
    let newest = held.len().div_ceil(NEWEST_MINUTES);
    let added = held[held.len() - 1] - held[held.len() - newest];
    means.windows(2).all(grows) && added >= growth * NEWEST_SHARE
}

/// What an App held in each of `reads`, that of the minutes before where it read less for no longer
/// than a pause. After the recorder starts again, macOS's own programs have no memory for a moment,
/// which would otherwise look like all of it given back.
fn held(reads: &[LineStretch]) -> Vec<f32> {
    let indexes = 0..reads.len();
    let held = indexes.map(|index| {
        let before = &reads[index.saturating_sub(PAUSE_MINUTES_MAX)..=index];
        before.iter().map(|read| read.value).fold(0.0, f32::max)
    });
    held.collect()
}

/// Whether what began at `start` of `reads` went on for hours.
fn lasts(reads: &[LineStretch], start: usize) -> bool {
    assert!(start <= reads.len());
    reads.len() - start >= LASTING_MINUTES_MIN
}

fn mean(values: &[f32]) -> f32 {
    values.iter().sum::<f32>() / number(values.len())
}

impl Lasting {
    /// What `app` keeps doing over `during`.
    fn of(app: &AppKeyed, keeps: Keeps, during: &[LineStretch], began_before: bool) -> Self {
        assert!(!during.is_empty());
        let seconds = during[0].seconds.start..during[during.len() - 1].seconds.end;
        Self {
            app: app.clone(),
            keeps,
            graph: graph(during, &seconds),
            seconds,
            recorded_seconds: during.iter().map(|_| MINUTE).sum(),
            began_before,
        }
    }

    pub(crate) fn title(&self) -> String {
        let name = app_name(self.app.0, &self.app.1);
        match self.keeps {
            Keeps::Taking { .. } => format!("{name} keeps taking memory"),
            Keeps::Busy { cores, .. } if cores < CORES_SEVERAL => {
                format!("{name} keeps a core busy")
            }
            Keeps::Busy { cores, .. } => format!("{name} keeps {cores:.0} cores busy"),
        }
    }

    pub(crate) fn detail(&self) -> String {
        let lasted = hours_text(self.recorded_seconds);
        match self.keeps {
            Keeps::Taking { gigabytes } => {
                let now = Format::Gigabytes.reading(Some(gigabytes));
                format!("{now} now, growing {}", self.since())
            }
            Keeps::Busy { percent, .. } => {
                let percent = Format::Percent.reading(Some(percent));
                let more = if self.began_before { "more than " } else { "" };
                format!("{percent} of the processor for {more}{lasted}")
            }
        }
    }

    /// Since when it goes on, or for how long where nobody saw it begin.
    pub(crate) fn since(&self) -> String {
        if self.began_before {
            let length = self.seconds.end - self.seconds.start;
            return format!("for more than {}", hours_text(length));
        }
        format!("since {}", since_text(self.seconds.start, self.seconds.end))
    }

    /// Where it stands among the others, the highest first.
    fn order(&self) -> f32 {
        match self.keeps {
            // A Mac has fewer cores than this, so every memory stands before them.
            Keeps::Taking { gigabytes } => 10_000.0 + gigabytes,
            Keeps::Busy { cores, .. } => cores,
        }
    }
}

impl Outgrowing {
    /// What the Simple page says over its graph of memory.
    pub(crate) fn headline(&self) -> String {
        let (kind, key) = &self.lasting.app;
        let name = app_name(*kind, key);
        format!("{name} has kept taking memory {}", self.lasting.since())
    }

    /// The sentences under it.
    pub(crate) fn sentences(&self) -> Vec<String> {
        const TIMES: [&str; 9] = [
            "twice",
            "three times",
            "four times",
            "five times",
            "six times",
            "seven times",
            "eight times",
            "nine times",
            "ten times",
        ];
        assert!(self.gigabytes > self.others_gigabytes);
        assert!(self.others_gigabytes > 0.0);
        // Rounds down, so it is never told as more than it is.
        let times = (self.gigabytes / self.others_gigabytes).to_usize();
        let times = times.unwrap_or(usize::MAX).min(TIMES.len() + 1);
        let beyond = match times.checked_sub(2).and_then(|index| TIMES.get(index)) {
            Some(times) => format!("over {times} what"),
            None => "more than".into(),
        };
        let held = Format::Gigabytes.reading(Some(self.gigabytes));
        let mut sentences = vec![format!(
            "It holds {held}, {beyond} all other programs hold together."
        )];
        sentences.extend(explained(&self.lasting.app).map(str::to_owned));
        sentences
    }
}

/// What a program of macOS is for, none of one this app does not know.
fn explained((kind, key): &AppKeyed) -> Option<&'static str> {
    if *kind != KeyKind::Executable {
        return None;
    }
    match key.as_slice() {
        b"WindowServer" => Some("It is the part of macOS that draws every window."),
        b"coreaudiod" => Some("It is the part of macOS that plays and records sound."),
        b"fseventsd" => Some("It is the part of macOS that tells programs when files change."),
        b"mds" | b"mds_stores" => Some("It is the part of macOS that keeps Spotlight's index."),
        _ => None,
    }
}

/// The means of `during` over equal parts of `seconds`, none of a part nobody recorded.
fn graph(during: &[LineStretch], seconds: &Range<u64>) -> Vec<Option<f32>> {
    // Rounds up, so the parts are never more than there are.
    let length = (seconds.end - seconds.start).div_ceil(GRAPH_SPANS);
    let mut sums = Vec::new();
    for read in during {
        let Some(place) = ((read.seconds.start - seconds.start) / length).to_usize() else {
            unreachable!("a graph has few parts");
        };
        sums.resize(sums.len().max(place + 1), (0.0, 0.0));
        let (sum, count) = &mut sums[place];
        *sum += read.value;
        *count += 1.0;
    }
    let means = sums.into_iter();
    let means = means.map(|(sum, count)| (count > 0.0).then_some(sum / count));
    means.collect()
}

/// A time of hours, or of days where it is of many. Rounds down.
fn hours_text(seconds: u64) -> String {
    if seconds < DAYS_FROM * DAY {
        format!("{} hours", seconds / HOUR)
    } else {
        format!("{} days", seconds / DAY)
    }
}

fn number(count: usize) -> f32 {
    count.to_f32().unwrap_or(f32::MAX)
}

#[cfg(test)]
#[path = "live_lasting_tests.rs"]
mod tests;
