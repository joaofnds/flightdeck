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
/// The longest pause in which it still does.
const PAUSE_MINUTES_MAX: usize = 5;
/// The minutes at rest after which it no longer does.
const ENDED_MINUTES: usize = 1;
/// One minute in this many may be a pause.
const PAUSE_SHARE: usize = 20;

/// The part of the memory installed, and the gigabytes, an App has to take for it to matter. An
/// eighth of a small Mac is what a browser takes over a day.
const GROWTH_SHARE: f32 = 1.0 / 8.0;
const GROWTH_GIGABYTES: f32 = 4.0;
/// The recorded minutes whose least memory is compared with that of as many before them. A climb
/// that rests for an hour or two goes on.
const STEP_MINUTES: usize = 3 * 60;
/// How many gigabytes more that has to be. A level moves by less.
const STEP_GIGABYTES: f32 = 0.1;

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
    /// Whether nobody read it before, so it may have begun earlier.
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
    let mut going = taking(week);
    going.extend(keeping_busy(week));
    going
}

/// The Apps that keep taking memory, the one that holds most first.
fn taking(week: &Week) -> Vec<Lasting> {
    let Some(installed) = week.newest(|hour| &hour.memory_all) else {
        return Vec::new();
    };
    let growth_min = (installed * GROWTH_SHARE).max(GROWTH_GIGABYTES);
    let mut taking = Vec::new();
    week.each_app(Did::Memory, growth_min, |app, reads| {
        let Some((start, began_before)) = growing(reads, growth_min) else {
            return;
        };
        let gigabytes = reads.last().map_or(0.0, |last| last.value);
        let keeps = Keeps::Taking { gigabytes };
        let lasting = Lasting::of(app, keeps, &reads[start..], began_before);
        taking.push((gigabytes, lasting));
    });
    most_first(taking)
}

/// The Apps that keep the processor busy, the one that takes most first.
fn keeping_busy(week: &Week) -> Vec<Lasting> {
    let Some(cores) = week.newest(|hour| &hour.cores) else {
        return Vec::new();
    };
    let busy_min = CORES_BUSY * 100.0 / cores;
    let mut keeping = Vec::new();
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
        let lasting = Lasting::of(app, keeps, &reads[start..], start == 0);
        keeping.push((percent, lasting));
    });
    most_first(keeping)
}

fn most_first(mut read: Vec<(f32, Lasting)>) -> Vec<Lasting> {
    read.sort_by(|(left, _), (right, _)| right.total_cmp(left));
    read.into_iter().map(|(_, lasting)| lasting).collect()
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

/// The first of `reads` from which on an App took at least `growth_min` more gigabytes, holding
/// more in each step of the time than in the one before, and whether nobody read it before that
/// step. None where that is not for hours or it is over.
fn growing(reads: &[LineStretch], growth_min: f32) -> Option<(usize, bool)> {
    let now = reads.last()?.value;
    let mut lowest = now;
    let mut start = reads.len();
    let mut before = reads;
    for step in reads.rchunks(STEP_MINUTES) {
        let Some((place, held)) = least(step) else {
            break;
        };
        if held + STEP_GIGABYTES > lowest {
            break;
        }
        before = &before[..before.len() - step.len()];
        start = before.len() + place;
        lowest = held;
    }

    let grew = now - lowest >= growth_min && lasts(reads, start);
    grew.then(|| (start, least(before).is_none()))
}

/// The least memory an App held in `reads` and the last place it held no more in, none where it was
/// not read. An App that runs holds some.
fn least(reads: &[LineStretch]) -> Option<(usize, f32)> {
    let held = reads.iter().map(|read| read.value).enumerate().rev();
    let held = held.filter(|(_, held)| *held > 0.0);
    held.min_by(|(_, left), (_, right)| left.total_cmp(right))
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
                let least = if self.began_before { "at least " } else { "" };
                format!("{percent} of the processor for {least}{lasted}")
            }
        }
    }

    /// Since when it goes on, or for how long where nobody saw it begin.
    pub(crate) fn since(&self) -> String {
        if self.began_before {
            let length = self.seconds.end - self.seconds.start;
            return format!("for at least {}", hours_text(length));
        }
        format!("since {}", since_text(self.seconds.start, self.seconds.end))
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
