//! Level stretches that part where the reading changed, so a line says when something began, when
//! it ended and how high it stood.
//!
//! The clock is cut into blocks of a few points, and each block is fitted by itself once the
//! window holds it whole, so its steps hold still until the window cuts it again. A fit over the
//! whole window moved steps far from the newest second in a fifth or more of the updates. Each
//! point of a block the window cuts draws its mean, at the oldest end of the plot and at the
//! newest. The steps drawn before are not carried out over the oldest end as points are, since the
//! rows of cores, a hover and the layers of a stack would each have to carry the same ones.
use super::{Candidate, Condense, Condensed, Stretch, whole_of};
use crate::charts::{
    CurveReading, TICK_SECONDS, idle_breaks_line, span_mean_f32, span_seconds_f64, stacked,
};
use crate::data::Line;
use num_traits::ToPrimitive;

/// How many points of a chart a block is long. Twice as many followed the readings little better
/// and redrew twice as much of the plot when a block ended.
const BLOCK_POINTS: u64 = 6;
/// The most steps each unbroken side of a block parts into, two for every three points, so a chart
/// of steps is calmer than one of averages.
const BLOCK_STEPS_MAX: usize = 4;
/// What one more step costs, as a multiple of the noise and the logarithm of the count.
const STEP_COST: f64 = 3.0;
/// The median distance from the middle of a normal distribution, in standard deviations.
const NORMAL_MEDIAN: f64 = 0.674_5;

impl Condensed<'_> {
    /// The steps and the points of `line` in time order, a list for each side of a break.
    pub(super) fn step_runs(&self, line: &Line) -> Vec<Vec<Stretch>> {
        let candidates = self.candidates(line);
        let unbroken = |left: &Candidate, right: &Candidate| {
            let (end, next) = (left.covered.end, right.covered.start);
            left.point.1 == right.point.1 && !idle_breaks_line(end, next, self.span)
        };
        let runs = candidates.chunk_by(unbroken).map(|run| {
            let blocks = run.chunk_by(|left, right| self.block(left) == self.block(right));
            blocks.flat_map(|block| self.steps_of(block)).collect()
        });
        runs.collect()
    }

    /// The block of the clock `candidate` begins in.
    fn block(&self, candidate: &Candidate) -> u64 {
        candidate.covered.start / self.block_seconds() // floors to the block
    }

    fn block_seconds(&self) -> u64 {
        self.span * BLOCK_POINTS
    }

    /// Whether the window holds all of the block that `second` lies in.
    fn holds_block(&self, second: u64) -> bool {
        let first = second / self.block_seconds() * self.block_seconds(); // floors to the block
        let clock = self.clocked.clock;
        let end = clock.window.first + clock.window.span;
        // The newest reading of many seconds may still wait for some of them, so a block ends once
        // a reading follows it.
        let ended = if clock.stride(second) > TICK_SECONDS {
            end - 1
        } else {
            end
        };
        first >= clock.window.first && first + self.block_seconds() <= ended
    }

    /// What the candidates of one side of a block draw.
    fn steps_of(&self, block: &[Candidate]) -> Vec<Stretch> {
        if !self.holds_block(block[0].covered.start) {
            let points = block.chunk_by(|left, right| left.point.0 == right.point.0);
            return points.map(joined).collect();
        }

        let pieces: Vec<Piece> = block.iter().map(Piece::of).collect();
        let mut starts = step_starts(&pieces);
        starts.push(block.len());
        let steps = starts.windows(2);
        steps.map(|step| joined(&block[step[0]..step[1]])).collect()
    }

    /// How high line `line` stands over `stretch`, none where it read nothing in it. A layer of a
    /// stack that ran for part of a step gives its work spread over the whole step, as the lines
    /// over and under it do, so the layers add up.
    pub(super) fn step_height(&self, line: &Line, stretch: &Stretch) -> Option<f32> {
        if !stacked(self.panel, line) {
            return self.mean(line, stretch.readings.clone());
        }

        let (mut sum, mut seconds, mut read) = (0.0, 0.0, false);
        for index in stretch.readings.clone() {
            let value = |line: &Line| line.values.get(index).copied().flatten();
            let mut layers = self.panel.lines.iter();
            let Some((_, covered)) = self.clocked.at(index) else {
                continue;
            };
            if !layers.any(|layer| stacked(self.panel, layer) && value(layer).is_some()) {
                continue;
            }
            let weight = span_seconds_f64(covered.end - covered.start);
            seconds += weight;
            if let Some(value) = value(line) {
                sum += weight * f64::from(value);
                read = true;
            }
        }
        read.then(|| span_mean_f32(sum / seconds))
    }

    /// Whether the whole of a stack and any of its layers have the reading `index`. A step holds
    /// readings of one kind alone, so neither draws a level over seconds only the other read.
    pub(super) fn step_read(&self, index: usize) -> (bool, bool) {
        if self.panel.board.condense != Condense::Steps || self.panel.stack != Some(true) {
            return (true, true);
        }
        let mut read = (false, false);
        for line in &self.panel.lines {
            let value = line.values.get(index).copied().flatten();
            if stacked(self.panel, line) {
                read.1 |= value.is_some();
            } else {
                read.0 |= value.is_some();
            }
        }
        read
    }

    /// The unbroken curves each line of the panel draws, none where the chart draws no steps.
    pub(crate) fn step_curves(&self) -> Option<Vec<Vec<Vec<CurveReading>>>> {
        if self.panel.board.condense != Condense::Steps {
            return None;
        }
        // Where the next layer stands at each step the stack shares.
        let count = self.shared.iter().flatten().flatten().count();
        let mut bases = vec![0.0; count];
        let lines = self.panel.lines.iter();
        let curves = lines.map(|line| match &self.shared {
            Some(shared) => self.step_line(line, shared, &mut bases),
            None => self.step_line(line, &self.step_runs(line), &mut []),
        });
        Some(curves.collect())
    }

    fn step_line(
        &self,
        line: &Line,
        runs: &[Vec<Stretch>],
        bases: &mut [f32],
    ) -> Vec<Vec<CurveReading>> {
        let layered = stacked(self.panel, line);
        let sign = if line.negative == Some(true) {
            -1.0
        } else {
            1.0
        };
        let mut curves = vec![Vec::new()];
        let mut place = 0;
        for run in runs {
            curves.push(Vec::new());
            for stretch in run {
                let base = bases.get_mut(place).filter(|_| layered);
                place += 1;
                let Some(value) = self.step_height(line, stretch) else {
                    curves.push(Vec::new());
                    continue;
                };
                let bottom = base.as_ref().map_or(0.0, |base| **base);
                let top = bottom + sign * value;
                if let Some(base) = base {
                    *base = top;
                }
                if let Some(curve) = curves.last_mut() {
                    self.step_drawn(stretch, (top, bottom), curve);
                }
            }
        }
        curves.retain(|curve| !curve.is_empty());
        curves
    }

    /// Adds the two ends of a step to `curve`, or the one point of a mean.
    fn step_drawn(
        &self,
        stretch: &Stretch,
        (top, bottom): (f32, f32),
        curve: &mut Vec<CurveReading>,
    ) {
        let second = |index| self.clocked.at(index).map(|(second, _)| second);
        let (first, last) = (stretch.readings.start, stretch.readings.end - 1);
        if self.holds_block(stretch.covered.start) {
            let opening = second(first).map(|second| CurveReading::opening(second, top, bottom));
            curve.extend(opening);
        }
        curve.extend(second(last).map(|second| CurveReading::at(second, top, bottom)));
    }

    /// The steps the lines of a stack share, those of the whole they add up to.
    pub(super) fn step_runs_shared(&self) -> Option<Vec<Vec<Stretch>>> {
        Some(self.step_runs(&whole_of(self.panel)?))
    }
}

/// All of `candidates` as one stretch at their mean.
fn joined(candidates: &[Candidate]) -> Stretch {
    let (Some(first), Some(last)) = (candidates.first(), candidates.last()) else {
        unreachable!("a chunk holds a candidate");
    };
    let sum: f64 = candidates.iter().map(|one| one.sum).sum();
    let weight: f64 = candidates.iter().map(|one| one.weight).sum();
    let covered = first.covered.start..last.covered.end;
    Stretch {
        readings: first.readings.start..last.readings.end,
        seconds: covered.clone(),
        covered,
        value: span_mean_f32(sum / weight),
    }
}

/// The mean of a few readings, which no step parts.
#[derive(Clone, Copy)]
struct Piece {
    value: f64,
    weight: f64,
}

impl Piece {
    fn of(candidate: &Candidate) -> Self {
        Self {
            value: candidate.sum / candidate.weight,
            weight: candidate.weight,
        }
    }
}

/// Where the steps of `pieces` start, the first at zero: the parting into at most
/// `BLOCK_STEPS_MAX` level stretches that has the least squared error and what its steps cost. Its
/// work grows with the square of the pieces, which are dozens at most.
fn step_starts(pieces: &[Piece]) -> Vec<usize> {
    assert!(!pieces.is_empty());
    let count = pieces.len();
    let errors = Errors::of(pieces);
    let step_cost = STEP_COST * noise(pieces) * count.to_f64().unwrap_or(f64::MAX).ln();
    let whole = errors.of_step(0, count);
    // A gain this small is rounding, as between readings that are all alike.
    let rounding = whole * 1e-9 + f64::MIN_POSITIVE;

    let mut least: Vec<f64> = (0..=count).map(|end| errors.of_step(0, end)).collect();
    let mut cuts: Vec<Vec<usize>> = Vec::new();
    let mut best = (whole, 0);
    for steps in 2..=BLOCK_STEPS_MAX.min(count) {
        let mut next = vec![f64::INFINITY; count + 1];
        let mut cut_at = vec![0; count + 1];
        for end in steps..=count {
            let before = least.iter().enumerate().take(end).skip(steps - 1);
            let parted = before.map(|(cut, error)| (error + errors.of_step(cut, end), cut));
            if let Some(parted) = parted.min_by(|left, right| left.0.total_cmp(&right.0)) {
                (next[end], cut_at[end]) = parted;
            }
        }
        cuts.push(cut_at);
        least = next;
        let cost = least[count] + step_cost * (steps - 1).to_f64().unwrap_or(f64::MAX);
        if cost + rounding < best.0 {
            best = (cost, cuts.len());
        }
    }

    let mut starts = vec![0; best.1 + 1];
    let mut end = count;
    for (place, cut_at) in cuts[..best.1].iter().enumerate().rev() {
        end = cut_at[end];
        starts[place + 1] = end;
    }
    starts
}

/// How much the readings vary beside each other, as a variance: from the median change between
/// neighbours, which the few changes where a step belongs hardly move.
fn noise(pieces: &[Piece]) -> f64 {
    let neighbours = pieces.windows(2);
    let mut changes: Vec<f64> = neighbours
        .map(|pair| (pair[1].value - pair[0].value).abs())
        .collect();
    changes.sort_by(f64::total_cmp);
    let Some(median) = changes.get(changes.len() / 2) else {
        return 0.0;
    };
    // The change between two readings varies by twice what each does.
    let weight = pieces.iter().map(|piece| piece.weight).fold(0.0, f64::max);
    weight * (median / NORMAL_MEDIAN).powi(2) / 2.0
}

/// The squared error of any stretch of pieces drawn at its mean, from running sums.
struct Errors {
    /// The weight, the sum and the sum of squares of the pieces before each place.
    sums: Vec<(f64, f64, f64)>,
}

impl Errors {
    fn of(pieces: &[Piece]) -> Self {
        // Measured from the first piece, since the squares of large readings lose the small
        // differences between them.
        let origin = pieces[0].value;
        let mut sum = (0.0, 0.0, 0.0);
        let mut sums = vec![sum];
        for piece in pieces {
            let value = piece.value - origin;
            sum.0 += piece.weight;
            sum.1 += piece.weight * value;
            sum.2 += piece.weight * value * value;
            sums.push(sum);
        }
        Self { sums }
    }

    fn of_step(&self, start: usize, end: usize) -> f64 {
        let (from, to) = (self.sums[start], self.sums[end]);
        let weight = to.0 - from.0;
        if weight <= 0.0 {
            return 0.0;
        }
        let sum = to.1 - from.1;
        (to.2 - from.2 - sum * sum / weight).max(0.0)
    }
}

#[cfg(test)]
#[path = "charts_steps_tests.rs"]
mod tests;
