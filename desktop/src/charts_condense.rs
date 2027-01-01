//! Which of its seconds a point of a line draws, where its seconds outnumber the plot's points.
use std::ops::Range;

use gpui::Pixels;
use num_traits::ToPrimitive;

use super::{
    ClockedReadings, Panel, ReadingClock, TICK_SECONDS, panel_clock, span_mean_f32,
    span_seconds_f64, stacked,
};
use crate::data::Line;

/// What each point of every chart says of the seconds it stands for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Condense {
    /// Their mean.
    #[default]
    Average,
    /// The mean of the busiest stretch among them, so a burst that lasted keeps its height and one
    /// second alone does not count.
    BusiestStretch,
    /// The highest reading among them, or over a long range the mean of their busiest minute.
    HighestSecond,
}

impl Condense {
    pub(crate) const ALL: [Self; 3] = [Self::Average, Self::BusiestStretch, Self::HighestSecond];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Average => "Average",
            Self::BusiestStretch => "Busiest stretch",
            Self::HighestSecond => "Highest second",
        }
    }

    /// What it is for, in the list the user picks it from.
    pub(crate) const fn meaning(self) -> &'static str {
        match self {
            Self::Average => "How much went on. Short bursts shrink.",
            Self::BusiestStretch => "The highest level that lasted.",
            Self::HighestSecond => "Every burst at full height. Past 3 hours, the busiest minute.",
        }
    }

    /// The word the preferences keep it as and a command names it by.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Average => "average",
            Self::BusiestStretch => "busiest",
            Self::HighestSecond => "highest",
        }
    }

    pub(crate) fn of_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|way| way.word() == word)
    }

    /// The fewest readings of a point it needs to tell them apart.
    pub(crate) const fn readings_min(self) -> u64 {
        match self {
            Self::Average => 1,
            Self::BusiestStretch | Self::HighestSecond => 3,
        }
    }

    /// How many seconds a layer of a stack draws the mean of at each point. A layer under the
    /// highest second of the whole is the mean of the reading that holds it.
    pub(crate) fn layer_seconds(self, lengths: Lengths) -> u64 {
        match self.stretch_seconds(lengths) {
            Some(stretch) => stretch.max(lengths.reading).min(lengths.point),
            None => lengths.point,
        }
    }

    /// How long the stretch is that a point draws. None where the point draws all its seconds, as
    /// it does where it has too few to hold stretches.
    fn stretch_seconds(self, lengths: Lengths) -> Option<u64> {
        let Lengths {
            range,
            point,
            reading,
        } = lengths;
        assert!(range > 0);
        assert!(point > 0);
        assert!(reading > 0);
        let stretch = match self {
            Self::Average => point,
            // One second of a point of many minutes is nearly always at the top, so a line of
            // highest seconds would run along the top of its graph all through a busy day.
            Self::BusiestStretch | Self::HighestSecond if range > LONG_RANGE_SECONDS => {
                reading.max(LONG_STRETCH_SECONDS)
            }
            Self::HighestSecond => TICK_SECONDS,
            Self::BusiestStretch if reading > TICK_SECONDS => reading,
            // A stretch of one second would be a blip, and the mean of so short a point lasted.
            Self::BusiestStretch if point < STRETCHES * STRETCH_SECONDS_MIN => point,
            Self::BusiestStretch => {
                assert!(point.is_multiple_of(STRETCHES));
                point / STRETCHES
            }
        };
        (stretch < point).then_some(stretch)
    }
}

/// How many seconds a chart's range, each point it draws and each reading the point is picked from
/// stand for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lengths {
    pub(crate) range: u64,
    pub(crate) point: u64,
    pub(crate) reading: u64,
}

/// The longest range whose points draw their highest second. It is one length for every graph of a
/// page, whatever its width, so that they all draw the same.
const LONG_RANGE_SECONDS: u64 = 3 * 3_600;
/// The least seconds that a point of a longer range draws.
const LONG_STRETCH_SECONDS: u64 = 60;
/// How many stretches a point is cut into where the recording has each of its seconds.
const STRETCHES: u64 = 5;
const STRETCH_SECONDS_MIN: u64 = 2;

/// The part of a point's seconds that the point draws.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stretch {
    /// The places of its readings among the panel's.
    readings: Range<usize>,
    pub(crate) seconds: Range<u64>,
    /// All the seconds the point stands for.
    pub(crate) covered: Range<u64>,
    pub(crate) value: f32,
}

/// How long the stretch is that each point of `panel` draws on a plot `width` wide, none where a
/// point draws all its seconds.
pub(crate) fn stretch_seconds(panel: &Panel, width: Pixels) -> Option<u64> {
    let clock = panel_clock(panel)?;
    let lengths = lengths_of(&clock, width);
    let stretch = panel.board.condense.stretch_seconds(lengths)?;
    let kept = panel.lines.iter().any(|line| line.extremes.is_some());
    if stretch == TICK_SECONDS && !kept {
        // The recording kept only the mean of these seconds, and each reading is one.
        return (lengths.reading < lengths.point).then_some(lengths.reading);
    }
    Some(stretch)
}

/// The lengths of a chart on `clock` whose plot is `width` wide.
fn lengths_of(clock: &ReadingClock, width: Pixels) -> Lengths {
    Lengths {
        range: clock.window.span,
        point: clock.span_seconds(width),
        reading: clock.stride(clock.window.first),
    }
}

/// Whether the whole a stack adds up to draws the highest second of each of its points while the
/// layers draw the mean of more, so that its line stands apart from them on a plot `width` wide.
pub(crate) fn whole_apart(panel: &Panel, width: Pixels) -> bool {
    let Some(clock) = panel_clock(panel) else {
        return false;
    };
    let whole = panel.lines.last();
    panel.stack == Some(true)
        && whole.is_some_and(|whole| !stacked(panel, whole))
        && clock.stride(clock.window.first) > TICK_SECONDS
        && stretch_seconds(panel, width) == Some(TICK_SECONDS)
}

/// What the points of a chart draw. The lines of a stack share their stretches, those of the whole
/// they add up to, since a layer stands on the ones below it at the same seconds.
pub(super) struct Condensed<'a> {
    panel: &'a Panel,
    clocked: ClockedReadings<'a>,
    /// The places of the readings in view.
    view: Range<usize>,
    span: u64,
    stretch: u64,
    /// The stretches of a stack.
    shared: Option<Vec<Stretch>>,
}

impl<'a> Condensed<'a> {
    /// What the readings `view` of `panel` draw on a plot `width` wide, none where each point is
    /// the mean of all of its own.
    pub(super) fn of(panel: &'a Panel, view: Range<usize>, width: Pixels) -> Option<Self> {
        let clock = panel_clock(panel)?;
        let lengths = lengths_of(&clock, width);
        let stretch = panel.board.condense.stretch_seconds(lengths)?;
        let clocked = ClockedReadings {
            clock,
            positions: panel.positions.as_deref()?,
            places: panel.places.as_deref(),
        };
        let mut condensed = Self {
            panel,
            clocked,
            view,
            span: lengths.point,
            stretch,
            shared: None,
        };
        if panel.stack == Some(true) {
            let whole = whole_of(panel)?;
            condensed.shared = Some(condensed.stretches_of(&whole));
        }
        Some(condensed)
    }

    /// The stretch each point of line `line` draws, in time order, at that line's own height. A
    /// span the window cuts gives none, since what it holds changes as the window slides.
    pub(super) fn stretches(&self, line: usize) -> Vec<Stretch> {
        let own = &self.panel.lines[line];
        let Some(shared) = &self.shared else {
            return self.stretches_of(own);
        };

        let at_own_height = |stretch: &Stretch| {
            let value = if stacked(self.panel, own) {
                self.mean(own, stretch.readings.clone())?
            } else {
                let index = stretch.readings.start;
                own.values.get(index).copied().flatten()?;
                stretch.value
            };
            Some(Stretch {
                value,
                ..stretch.clone()
            })
        };
        shared.iter().filter_map(at_own_height).collect()
    }

    /// The readings in view that line `line` draws, each as its top and base out of `values`, and
    /// which of them count toward its points. The line of the whole stands at the highest second a
    /// reading holds, which is above the reading where that is a mean.
    pub(super) fn drawn(
        &self,
        line: usize,
        values: &[Option<(f32, f32)>],
    ) -> (Vec<Option<(f32, f32)>>, Vec<bool>) {
        assert_eq!(values.len(), self.view.len());
        let stretches = self.stretches(line);
        let mut values = values.to_vec();
        let own = &self.panel.lines[line];
        if self.draws_seconds() && !stacked(self.panel, own) {
            let sign = if own.negative == Some(true) {
                -1.0
            } else {
                1.0
            };
            for stretch in &stretches {
                values[stretch.readings.start - self.view.start] =
                    Some((sign * stretch.value, 0.0));
            }
        }
        (values, self.counted(&stretches))
    }

    /// Which of the readings in view count toward the points of a stack, none on another chart.
    pub(super) fn counted_shared(&self) -> Option<Vec<bool>> {
        self.shared.as_ref().map(|shared| self.counted(shared))
    }

    /// Whether each point draws one second, which the recording may keep beside a mean of several.
    fn draws_seconds(&self) -> bool {
        self.stretch == TICK_SECONDS
    }

    fn counted(&self, stretches: &[Stretch]) -> Vec<bool> {
        let mut counted = vec![false; self.view.len()];
        for Stretch { readings, .. } in stretches {
            counted[readings.start - self.view.start..readings.end - self.view.start].fill(true);
        }
        counted
    }

    fn mean(&self, line: &Line, readings: Range<usize>) -> Option<f32> {
        let mut mean = (0.0, 0.0);
        for index in readings {
            let value = line.values.get(index).copied().flatten();
            let Some((value, (_, covered))) = value.zip(self.clocked.at(index)) else {
                continue;
            };
            let weight = span_seconds_f64(covered.end - covered.start);
            mean = (mean.0 + weight * f64::from(value), mean.1 + weight);
        }
        (mean.1 > 0.0).then(|| span_mean_f32(mean.0 / mean.1))
    }

    /// The stretch of `line` each point draws, in time order. A missed second parts a point, as it
    /// parts the line, and each side then draws a stretch of its own.
    fn stretches_of(&self, line: &Line) -> Vec<Stretch> {
        let candidates = self.candidates(line);
        let points = candidates.chunk_by(|left, right| left.point == right.point);
        points.map(|point| self.highest(point)).collect()
    }

    fn candidates(&self, line: &Line) -> Vec<Candidate> {
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut side = 0;
        let mut previous: Option<(u64, Option<u64>)> = None;
        let mut missed = false;
        for index in self.view.clone() {
            let value = line.values.get(index).copied().flatten();
            let Some((second, covered)) = self.clocked.at(index) else {
                continue;
            };
            if value.is_none() && !line.idle_at(index) {
                // It breaks the line even where another run read the same second.
                missed |= self.clocked.clock.stride(second) == TICK_SECONDS;
                continue;
            }
            let segments = self.panel.segments.as_ref();
            let segment = segments.and_then(|segments| segments.get(index).copied());
            let parted = |(end, last)| missed || covered.start > end || last != segment;
            if previous.is_some_and(parted) {
                side += 1;
            }
            missed = false;
            previous = Some((covered.end, segment));
            let clock = self.clocked.clock;
            let cut = clock
                .span_index(second, self.span)
                .is_some_and(|index| clock.window_cuts(index, self.span));
            if let Some(value) = value.filter(|_| !cut) {
                let candidate = self.candidate(line, (index, side), (value, covered));
                match candidates.last_mut() {
                    Some(last) if last.joins(&candidate) => last.add(&candidate),
                    _ => candidates.push(candidate),
                }
            }
        }
        candidates
    }

    /// The stretch of one reading, which the ones beside it may join.
    fn candidate(
        &self,
        line: &Line,
        (index, side): (usize, usize),
        (value, covered): (f32, Range<u64>),
    ) -> Candidate {
        let highest = self.draws_seconds();
        let (value, seconds) = if highest {
            highest_of(line, index, (value, &covered))
        } else {
            (value, covered.clone())
        };
        let weight = span_seconds_f64(covered.end - covered.start);
        Candidate {
            // Each floors, to the span and the stretch of the clock the reading begins in.
            point: (covered.start / self.span, side),
            place: (!highest).then_some(covered.start / self.stretch),
            scant: !highest && line.scant.binary_search(&index).is_ok(),
            readings: index..index + 1,
            seconds,
            covered,
            sum: weight * f64::from(value),
            weight,
        }
    }

    /// The highest of a point's candidates, the first of equals. One cut short by missed seconds
    /// gives way to a whole one, since the fewer seconds it has the more a blip counts.
    fn highest(&self, point: &[Candidate]) -> Stretch {
        let whole = |candidate: &Candidate| {
            !candidate.scant && candidate.weight >= span_seconds_f64(self.stretch)
        };
        let any_whole = point.iter().any(whole);
        let eligible = point.iter().filter(|one| !any_whole || whole(one));
        let stretches = eligible.map(Candidate::stretch);
        let highest =
            stretches.reduce(|high, next| if next.value > high.value { next } else { high });
        let (Some(highest), Some(first), Some(last)) = (highest, point.first(), point.last())
        else {
            unreachable!("a point has a reading");
        };
        Stretch {
            covered: first.covered.start..last.covered.end,
            ..highest
        }
    }
}

/// The line whose stretches a stack draws: the whole its layers stand under, or where that has no
/// reading what the layers add up to.
fn whole_of(panel: &Panel) -> Option<Line> {
    let (layers, whole): (Vec<&Line>, Vec<&Line>) =
        panel.lines.iter().partition(|line| stacked(panel, line));
    let whole = whole.first().copied();
    let mut leader = whole.or(layers.first().copied())?.clone();
    let layers = if whole.is_some() {
        &layers[..]
    } else {
        &layers[1..]
    };
    for (index, value) in leader.values.iter_mut().enumerate() {
        if whole.is_some() && value.is_some() {
            continue;
        }
        let read = layers
            .iter()
            .filter_map(|layer| layer.values.get(index).copied().flatten());
        *value = read.fold(*value, |sum, read| Some(sum.unwrap_or(0.0) + read));
    }
    if whole.is_none() {
        leader.extremes = None;
    }
    Some(leader)
}

/// A stretch that a point may draw.
struct Candidate {
    /// The point's span of the clock and, where a missed second parts it, which of its sides.
    point: (u64, usize),
    /// Which stretch of the clock it is, none for a reading that is one alone.
    place: Option<u64>,
    /// Whether it is a reading of many seconds that missed most of them.
    scant: bool,
    readings: Range<usize>,
    seconds: Range<u64>,
    covered: Range<u64>,
    sum: f64,
    weight: f64,
}

impl Candidate {
    fn joins(&self, next: &Self) -> bool {
        self.point == next.point && self.place.is_some() && self.place == next.place
    }

    fn add(&mut self, next: &Self) {
        self.readings.end = next.readings.end;
        self.seconds.end = self.seconds.end.max(next.seconds.end);
        self.covered.end = self.covered.end.max(next.covered.end);
        self.sum += next.sum;
        self.weight += next.weight;
    }

    fn stretch(&self) -> Stretch {
        Stretch {
            readings: self.readings.clone(),
            seconds: self.seconds.clone(),
            covered: self.covered.clone(),
            value: span_mean_f32(self.sum / self.weight),
        }
    }
}

/// The highest that `line` read within its reading `index`, and when: what the recording kept of
/// a mean of many seconds, or else the reading itself.
pub(super) fn highest_of(
    line: &Line,
    index: usize,
    (value, covered): (f32, &Range<u64>),
) -> (f32, Range<u64>) {
    let kept = line.extremes.as_ref();
    let kept = kept.and_then(|extremes| extremes.at(index));
    match kept.and_then(|kept| Some((kept.high.to_f32()?, kept.peak.wall_second))) {
        Some((high, second)) => (high, second..second + TICK_SECONDS),
        None => (value, covered.clone()),
    }
}

/// What the point of line `line` that stands for `second` draws on a plot `width` wide, none where
/// it draws all its seconds or the window cuts it.
pub(crate) fn stretch_at(
    (panel, line): (&Panel, usize),
    width: Pixels,
    second: u64,
) -> Option<Stretch> {
    let count = panel.positions.as_ref()?.len();
    let condensed = Condensed::of(panel, 0..count, width)?;
    let mut stretches = condensed.stretches(line).into_iter();
    stretches.find(|stretch| stretch.covered.contains(&second))
}

#[cfg(test)]
#[path = "charts_condense_tests.rs"]
mod tests;
