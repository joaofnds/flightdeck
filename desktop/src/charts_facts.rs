//! What a line's readings come to over the time its chart shows, in the spans the chart draws, so
//! words beside a chart say what it shows.
use gpui::Pixels;
use num_traits::ToPrimitive;

use super::condense::{Condensed, Stretch, highest_of};
use super::rest::rest_mean;
use super::{ClockedReadings, Panel, panel_clock, span_mean_f32, span_seconds_f64};

/// What one line of a chart comes to over the chart's window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LineFacts {
    /// The mean of its readings, each counted for the seconds of it that the recording holds, none
    /// where the window holds none.
    pub(crate) mean: Option<f32>,
    /// The highest point the chart draws whole, none where it draws none.
    pub(crate) highest: Option<Highest>,
    /// The seconds the recording holds a reading of.
    pub(crate) seconds_read: u64,
}

/// A line's highest point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Highest {
    pub(crate) value: f32,
    /// The seconds the point is the mean of, which where it draws a stretch are the stretch's.
    pub(crate) seconds: u64,
    /// The second it was read in, or where it is a mean, the end of its seconds, where it stands.
    pub(crate) second: u64,
    /// How long the line stays there, which `highest_level` counts past the point itself.
    pub(crate) level_seconds: u64,
}

impl Highest {
    fn over(seconds: std::ops::Range<u64>, value: f32) -> Self {
        let std::ops::Range { start, end } = seconds;
        assert!(start < end);
        Self {
            value,
            seconds: end - start,
            second: if end - start == 1 { start } else { end },
            level_seconds: end - start,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Mean {
    sum: f64,
    seconds: f64,
}

impl Mean {
    fn add(&mut self, value: f32, seconds: u64) {
        let seconds = span_seconds_f64(seconds);
        self.sum += f64::from(value) * seconds;
        self.seconds += seconds;
    }

    fn value(self) -> Option<f32> {
        (self.seconds > 0.0).then(|| span_mean_f32(self.sum / self.seconds))
    }
}

/// What line `line` of `panel` comes to on a plot `width` wide. A line drawn below zero to stand
/// apart from another reads above it, and only the battery's power is ever less than nothing.
pub(crate) fn line_facts(panel: &Panel, line: usize, width: Pixels) -> LineFacts {
    let highest = match condensed(panel, line, width) {
        Some(stretches) => highest_stretch(&stretches),
        None => highest_point(&line_points(panel, line, width)),
    };
    LineFacts {
        mean: line_mean(panel, line),
        highest,
        seconds_read: line_readings(panel, line)
            .map(|reading| reading.recorded)
            .sum(),
    }
}

/// The stretch each point of line `line` of `panel` draws on a plot `width` wide, none where each
/// draws all its seconds.
fn condensed(panel: &Panel, line: usize, width: Pixels) -> Option<Vec<Stretch>> {
    let view = 0..panel.lines.get(line)?.values.len();
    let condensed = Condensed::of(panel, view, width)?;
    Some(condensed.stretches(line))
}

fn highest_stretch(stretches: &[Stretch]) -> Option<Highest> {
    let highest = stretches
        .iter()
        .reduce(|high, next| if next.value > high.value { next } else { high })?;
    Some(Highest::over(highest.seconds.clone(), highest.value))
}

/// The first of the highest among `points` that the window holds whole.
fn highest_point(points: &[Point]) -> Option<Highest> {
    let whole = points.iter().filter(|point| point.whole);
    let values = whole.filter_map(|point| Some((point, point.mean.value()?)));
    let (point, value) = values.reduce(|high, next| if next.1 > high.1 { next } else { high })?;
    Some(Highest::over(point.seconds.clone(), value))
}

/// `highest`, the highest point that line `line` of `panel` draws on a plot `width` wide, with the
/// points on either side of it that read as it does, for which `reads` gives the words. The line
/// then stands halfway between the first and the last of them. A point drawn at one second or one
/// stretch of its own stays alone, since the line leaves it on either side.
pub(crate) fn highest_level(
    (panel, line): (&Panel, usize),
    width: Pixels,
    highest: Highest,
    reads: impl Fn(f32) -> String,
) -> Highest {
    if highest.seconds == 1 || condensed(panel, line, width).is_some() {
        return highest;
    }

    let points = line_stretches(panel, line, width);
    let said = reads(highest.value);
    let mut levels = points.chunk_by(|point, next| {
        point.seconds.end == next.seconds.start
            && (reads(point.value) == said) == (reads(next.value) == said)
    });
    let level = levels.find(|level| {
        level
            .iter()
            .any(|point| point.seconds.end == highest.second)
    });
    let Some([first, .., last]) = level else {
        return highest;
    };
    Highest {
        second: u64::midpoint(first.seconds.end, last.seconds.end),
        level_seconds: last.seconds.end - first.seconds.start,
        ..highest
    }
}

/// The mean of what line `line` of `panel` read, each reading counted for the seconds of it that
/// the recording holds.
pub(crate) fn line_mean(panel: &Panel, line: usize) -> Option<f32> {
    rest_mean((panel, line), |line| line_mean_own(panel, line))
}

fn line_mean_own(panel: &Panel, line: usize) -> Option<f32> {
    let mut mean = Mean::default();
    for reading in line_readings(panel, line) {
        if let Some(used) = reading.used() {
            mean.add(used, reading.recorded);
        }
    }
    mean.value()
}

/// A stretch of time over which a line has one value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LineStretch {
    pub(crate) seconds: std::ops::Range<u64>,
    /// How many of `seconds` the recording holds, of which `value` is the mean.
    pub(crate) recorded: u64,
    pub(crate) value: f32,
}

impl LineStretch {
    /// One that the recording holds every second of.
    pub(crate) fn whole(seconds: std::ops::Range<u64>, value: f32) -> Self {
        Self {
            recorded: seconds.end - seconds.start,
            seconds,
            value,
        }
    }
}

/// Every reading of line `line` of `panel` in the chart's window, each over the seconds of it that
/// it alone covers, the oldest first.
pub(crate) fn line_reads(panel: &Panel, line: usize) -> Vec<LineStretch> {
    let reads = line_readings(panel, line).filter_map(|reading| {
        Some(LineStretch {
            seconds: reading.first..reading.first + reading.seconds,
            recorded: reading.recorded,
            value: reading.value?,
        })
    });
    reads.collect()
}

/// The highest second in each reading `line_reads` gives, where the recording kept it beside a mean
/// of several, or that reading itself. Nothing for a line of which it kept none.
pub(crate) fn line_highs(panel: &Panel, line: usize) -> Vec<LineStretch> {
    let kept = panel.lines.get(line);
    let Some(own) = kept.filter(|line| line.extremes.is_some()) else {
        return Vec::new();
    };
    let window = panel_clock(panel).map_or(0..0, |clock| {
        clock.window.first..clock.window.first + clock.window.span
    });
    let highs = line_readings(panel, line).filter_map(|reading| {
        let own_value = reading.value?;
        let covered = reading.first..reading.first + reading.seconds;
        let (value, high) = highest_of(own, reading.index, (own_value, &covered));
        let (seconds, value) = if covered.contains(&high.start) {
            (high, value)
        } else if window.contains(&high.start) {
            // Two runs read that second, and the reading before this one covers it.
            (covered, value)
        } else {
            // The window cuts the reading's seconds, and the highest is among those it leaves out.
            (covered, own_value)
        };
        Some(LineStretch::whole(seconds, value))
    });
    highs.collect()
}

/// What line `line` of `panel` read over each span a plot `width` wide has room for, as a point of
/// it draws them. A span with a missed second gives a stretch each side of it, and one the window
/// cuts gives none.
pub(super) fn line_stretches(panel: &Panel, line: usize, width: Pixels) -> Vec<LineStretch> {
    if let Some(stretches) = condensed(panel, line, width) {
        let stretches = stretches.into_iter();
        let whole = stretches.map(|stretch| LineStretch::whole(stretch.covered, stretch.value));
        return whole.collect();
    }

    let points = line_points(panel, line, width).into_iter();
    let stretches =
        points.filter_map(|point| Some(LineStretch::whole(point.seconds, point.mean.value()?)));
    stretches.collect()
}

/// One point a line draws at the mean of its readings.
struct Point {
    /// The span of the clock it stands for, none for a reading that covers more than one.
    span: Option<u64>,
    /// The seconds of the window it covers.
    seconds: std::ops::Range<u64>,
    mean: Mean,
    /// Whether the window holds all it covers, which a reading longer than a span can pass.
    whole: bool,
}

/// The points line `line` of `panel` draws on a plot `width` wide where each is the mean of all its
/// readings. A missed second parts a span's point in two, and a span the window cuts has none.
fn line_points(panel: &Panel, line: usize, width: Pixels) -> Vec<Point> {
    let Some(clock) = panel_clock(panel) else {
        return Vec::new();
    };

    let window = clock.window.first..clock.window.first + clock.window.span;
    let holds =
        |seconds: &std::ops::Range<u64>| window.start <= seconds.start && seconds.end <= window.end;
    let span_seconds = clock.span_seconds(width);
    let mut points: Vec<Point> = Vec::new();
    for reading in line_readings(panel, line) {
        let Some(value) = reading.value else {
            continue;
        };
        let span = clock.span_index(reading.second, span_seconds);
        let whole = holds(&span.map_or_else(
            || clock.covered(reading.second),
            |span| span * span_seconds..(span + 1) * span_seconds,
        ));
        if span.is_some() && !whole {
            continue;
        }

        let seconds = reading.first..reading.first + reading.seconds;
        match points.last_mut() {
            Some(point)
                if span.is_some() && point.span == span && point.seconds.end == seconds.start =>
            {
                point.seconds.end = seconds.end;
                point.mean.add(value, reading.seconds);
            }
            _ => {
                let mut mean = Mean::default();
                mean.add(value, reading.seconds);
                points.push(Point {
                    span,
                    seconds,
                    mean,
                    whole,
                });
            }
        }
    }
    points
}

/// One reading of a line, over the seconds of the window that it alone covers.
struct LineReading {
    /// Its place among the line's values.
    index: usize,
    /// The second it was taken in.
    second: u64,
    /// The first of the seconds it covers.
    first: u64,
    seconds: u64,
    /// How many of those seconds the recording holds.
    recorded: u64,
    /// None where the line was read idle, which has no value, and where the process it draws alone
    /// was not running or gave it nothing.
    value: Option<f32>,
    /// Whether that process was not running or gave it nothing.
    absent: bool,
}

impl LineReading {
    /// What the reading adds to a mean of the window. A process counts as having used nothing where
    /// it was not running or gave no reading, as the table's means over the range count it.
    fn used(&self) -> Option<f32> {
        self.value.or(self.absent.then_some(0.0))
    }
}

/// What line `line` of `panel` read over the chart's window, nothing where a process that ran gave
/// it no reading at all.
fn line_readings(panel: &Panel, line: usize) -> impl Iterator<Item = LineReading> {
    let read = panel_clock(panel).and_then(|clock| {
        let readings = ClockedReadings {
            clock,
            positions: panel.positions.as_deref()?,
            places: panel.places.as_deref(),
        };
        Some((
            readings,
            panel.lines.get(line).filter(|line| !line.unread())?,
        ))
    });
    read.into_iter().flat_map(|(readings, line)| {
        let window = readings.clock.window;
        let window = window.first..window.first + window.span;
        let mut read_to = window.start;
        let recorded = panel.recorded.as_deref();
        let values = line.values.iter().enumerate();
        values.filter_map(move |(index, value)| {
            let (second, covered) = readings.at(index)?;
            // Runs whose clocks overlap read a second twice, and it counts once.
            let start = covered.start.max(read_to);
            let end = covered.end.min(window.end);
            let absent = line.absent_at(index) || line.unread.binary_search(&index).is_ok();
            let read = value.is_some() || absent || line.idle_at(index);
            if start >= end || !window.contains(&second) || !read {
                return None;
            }
            read_to = end;
            let seconds = end - start;
            Some(LineReading {
                index,
                second,
                first: start,
                seconds,
                // Two runs can both hold a second.
                recorded: recorded.map_or(seconds, |recorded| recorded[index].min(seconds)),
                value: *value,
                absent,
            })
        })
    })
}

/// `part` of `whole`, from 0 to 1. The two are read a moment apart, so a part can pass its whole.
pub(crate) fn share(part: f32, whole: f32) -> f32 {
    if whole > 0.0 {
        (part / whole).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// `seconds` as a float, for a rate summed over them.
pub(crate) fn seconds_f32(seconds: u64) -> f32 {
    seconds.to_f32().unwrap_or(f32::MAX)
}

#[cfg(test)]
#[path = "charts_facts_tests.rs"]
mod tests;
