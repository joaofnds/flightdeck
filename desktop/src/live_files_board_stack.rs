//! One graph of a board that stacks those who share a process reading: Apps, programs or processes.
//! It ends at the whole Mac's own reading where its description names one, and what none of them
//! accounts for then draws as a layer of its own.
use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::lines::Line;
use recording_files::read::{By, Evidence, OwnerProcess, Points};
use recording_files::summary::measure;

use super::super::super::super::{LineReach, Observations, Reading, Specification, reading};
use super::super::super::board_charts::{
    graph_specification, mac_line, memory_limits, plot, plot_alone,
};
use super::super::super::cpu_count;
use super::super::{AppKeyed, OwnerObservations, Owners, OwnersDrawn, app_name, owner_line_name};
use super::{BoardAsked, BoardColors};
use crate::charts::board::{BoardPlot, Limit};
use crate::data;
use crate::live_graphs::{Graph, Split};

/// The key of the layer the whole Mac's reading leaves once every owner is taken from it.
pub(in super::super) const NO_OWNER_KEY: &str = "no_owner";
/// The reading a process has none of once it exits.
const MEMORY_KEY: &str = "footprint_bytes";
const OTHERS_COLOR: &str = "#6d7380";
const NO_OWNER_COLOR: &str = "#454a55";
const TOTAL_COLOR: &str = "#e9edf3";
const WHOLE_MAC: &str = "Whole Mac";
/// What the whole Mac's reading leaves once every App is taken from it.
pub const NO_APP: &str = "No app";
/// The opacity of the area under the line of one App or process alone.
const FILL_ALONE: f32 = 0.24;

/// What a stack calls its layers but those of single owners, and its top line where it ends at
/// what everyone read.
struct StackNames {
    others: &'static str,
    none: &'static str,
    everyone: &'static str,
}

impl StackNames {
    const fn of(by: By) -> Self {
        match by {
            By::App => Self {
                others: "Other apps",
                none: NO_APP,
                everyone: "All apps",
            },
            By::Executable => Self {
                others: "Other programs",
                none: "No program",
                everyone: "All programs",
            },
            By::Process => Self {
                others: "Other processes",
                none: "No process",
                everyone: "All processes",
            },
        }
    }
}

/// What a graph calls the owner of key `key` of kind `kind`. Processes of one program differ by
/// their pids, as other tools name them.
#[must_use]
pub fn owner_name(kind: KeyKind, key: &[u8]) -> String {
    let Some(process) = OwnerProcess::of(kind, key) else {
        return app_name(kind, key);
    };
    let program = app_name(KeyKind::Executable, process.executable_name);
    format!("{program} {}", process.pid)
}

/// The graph `graph` of `points`, without a reading where no read took it for the page. It draws
/// those of `apps` where it asks nothing for itself, and still looks one second up among every App,
/// as the page asks each second.
pub(super) fn board_stack(
    (graph, split): (&Graph, &Split),
    (points, apps, visible): (&Points, &Owners, bool),
    asked: &BoardAsked,
    colors: &BoardColors,
) -> Result<OwnersDrawn, ReadError> {
    let keys = colors.orders.get(&graph.id).map_or(&[][..], Vec::as_slice);
    let owners = match asked.of((graph, split)) {
        Some((_, question)) => Owners::Asked(question.clone()),
        None => Owners::Apps,
    };
    let source = match &owners {
        Owners::Apps if split.question().is_none() => apps,
        Owners::Apps | Owners::Asked(_) => &owners,
    };
    let read = match source {
        Owners::Asked(question) => points.asks(question),
        Owners::Apps => {
            split.question().is_none() && points.app_measures().contains(&split.measure)
        }
    };
    let series = if read && visible {
        vec![(split.measure, source.points(points, split.measure, keys)?)]
    } else {
        Vec::new()
    };
    let stacked = stack_plot(split, points);
    let specification = match (colors.singled(), keys) {
        (Some(singled), [drawn]) if singled == drawn => Specification {
            unit: split.units.format.unit(),
            fill: FILL_ALONE,
            board: BoardPlot {
                all: stacked.all,
                installed: stacked.installed,
                ..plot_alone(split.units)
            },
            ..graph_specification(graph, vec![stack_line_alone((graph, split), drawn, colors)])
        },
        _ => Specification {
            unit: split.units.format.unit(),
            stack: true,
            fill: 1.0,
            board: stacked,
            ..graph_specification(graph, stack_lines((graph, split), keys, colors))
        },
    };
    Ok(OwnersDrawn {
        owners,
        keys: keys.to_vec(),
        points: series,
        specification,
    })
}

/// The line of `owner`, which a graph draws without the others so that its own scale shows what it
/// did, however little that is of what the whole Mac did.
fn stack_line_alone(
    (graph, split): (&Graph, &Split),
    owner: &AppKeyed,
    colors: &BoardColors,
) -> Reading {
    let (kind, key) = owner;
    let Some(color) = colors.color_in((graph, split), (*kind, key)) else {
        unreachable!("the one singled out holds a color");
    };
    Reading {
        channel: Some(0),
        ..reading(
            measure(split.measure).name,
            owner_name(*kind, key),
            color,
            split.units.divisor,
        )
    }
}

/// The lines of a stack from its lowest layer up, and last the line it ends at.
fn stack_lines(
    (graph, split): (&Graph, &Split),
    keys: &[AppKeyed],
    colors: &BoardColors,
) -> Vec<Reading> {
    let called = StackNames::of(split.by);
    let key = measure(split.measure).name;
    let divisor = split.units.divisor;
    let mut names = [called.others, called.none, called.everyone, WHOLE_MAC]
        .map(str::to_owned)
        .to_vec();
    let mut lines = Vec::with_capacity(keys.len() + names.len());
    for (index, (kind, owner)) in keys.iter().enumerate() {
        let name = owner_name(*kind, owner);
        let name = owner_line_name(name, names.len(), |name| {
            names.iter().any(|taken| taken == name)
        });
        let Some(color) = colors.color_in((graph, split), (*kind, owner)) else {
            unreachable!("every owner drawn holds a color");
        };
        names.push(name.clone());
        lines.push(Reading {
            channel: Some(index),
            ..reading(key, name, color, divisor)
        });
    }
    lines.push(reading(key, called.others, OTHERS_COLOR, divisor));
    let total = match &split.whole {
        Some(whole) => {
            lines.push(reading(NO_OWNER_KEY, called.none, NO_OWNER_COLOR, 1.0));
            mac_line(whole, WHOLE_MAC, TOTAL_COLOR)
        }
        None => reading(key, called.everyone, TOTAL_COLOR, divisor),
    };
    lines.push(Reading {
        stack: Some(false),
        ..total
    });
    lines
}

/// The Mac that recorded `points` sets where a graph of all its processor work or its memory
/// ends. No App can use more than every core, but macOS may charge the Apps for more memory than
/// the Mac has, so only the processor's graph never ends past that.
fn stack_plot(split: &Split, points: &Points) -> BoardPlot {
    let plot = plot(split.units);
    match split.whole.as_ref().map(|whole| whole.line) {
        Some(Line::CpuBusySum) => {
            let newest = points.count().checked_sub(1);
            let cores = newest.and_then(|newest| cpu_count(points, newest));
            let limits = cores.map_or_else(Vec::new, core_limits);
            BoardPlot {
                all: limits.last().copied(),
                installed: limits.last().map(|all| all.top),
                limits,
                ..plot
            }
        }
        Some(Line::MemoryUsed) => {
            let installed = points.facts().and_then(|facts| facts.memory_bytes);
            let limits = installed.map_or_else(Vec::new, memory_limits);
            BoardPlot {
                installed: limits.last().map(|all| all.top),
                limits,
                ..plot
            }
        }
        _ => plot,
    }
}

/// Where a processor chart may end: a few cores, or every one of the Mac's.
fn core_limits(cores: u64) -> Vec<Limit> {
    let Some(all) = cores.to_f32().filter(|cores| *cores > 0.0) else {
        return Vec::new();
    };
    let parts = [3_u8, 4, 2]
        .into_iter()
        .find(|parts| cores.is_multiple_of(u64::from(*parts)))
        .unwrap_or(1);
    let mut limits: Vec<Limit> = [(3.0, 1.0), (6.0, 2.0), (12.0, 4.0), (24.0, 8.0)]
        .into_iter()
        .map(|(top, step)| Limit::of(top, step))
        .filter(|limit| limit.top < all)
        .collect();
    limits.push(Limit::of(all, all / f32::from(parts)));
    limits
}

/// The points of a stack and of the line it ends at, or of the one owner a graph draws alone.
pub(in super::super) struct StackObservations<'drawn> {
    owners: OwnerObservations<'drawn>,
    points: Vec<StackPoint>,
    /// Whether it ends at what everyone it splits read, rather than at the whole Mac's reading.
    everyone: bool,
    /// Whether it draws one process alone, which has a start and an end. An App comes and goes, so
    /// a second it did not run in reads as nothing used.
    process_alone: bool,
}

/// The sum of the layers at one point or in one tick, and what the stack's top line reads, in the
/// chart's unit. The layers can pass the whole Mac's reading, since a recorder that stalls between
/// reading the Mac and its processes counts their work in the wrong second, and macOS charges a
/// process for memory that is not in RAM.
#[derive(Clone, Copy)]
pub(in super::super) struct StackPoint {
    pub(in super::super) owners: Option<f32>,
    pub(in super::super) total: Option<f32>,
}

impl StackPoint {
    pub(in super::super) fn no_owner(self) -> Option<f32> {
        Some((self.total? - self.owners?).max(0.0))
    }
}

impl<'drawn> StackObservations<'drawn> {
    pub(in super::super) fn of(
        owners: OwnerObservations<'drawn>,
        lines: &[Reading],
        process_alone: bool,
    ) -> Result<Self, String> {
        let Some((total, layers)) = lines.split_last() else {
            unreachable!("a stack draws the line it ends at, and an owner alone its own");
        };
        let everyone = layers.iter().any(|layer| layer.key == total.key);
        let mut points = Vec::with_capacity(owners.count());
        for index in 0..owners.count() {
            let mut sum = owners.holds(index).then_some(0.0);
            for layer in layers.iter().filter(|layer| layer.key != NO_OWNER_KEY) {
                let value = owners.value(layer, index)?.0.unwrap_or(0.0) / layer.divisor;
                sum = sum.map(|sum| sum + value);
            }
            let read = owners.value(total, index)?.0;
            let read = read.map(|value| value / total.divisor);
            points.push(StackPoint {
                owners: sum,
                // Where nobody the graph asks about ran, everyone together used nothing.
                total: read.or(sum.filter(|_| everyone)),
            });
        }
        Ok(Self {
            owners,
            points,
            everyone,
            process_alone,
        })
    }

    /// The points whose tick read the Mac and not the process drawn alone.
    pub(in super::super) fn absent(&self, line: &data::Line) -> Vec<usize> {
        if !self.process_alone {
            return Vec::new();
        }
        let lost = |index| line.loss(index).is_some();
        let mut absent = absent_points(&line.values, lost);
        absent.retain(|index| self.points[*index].owners.is_some());
        absent
    }

    pub(in super::super) fn owners(&self) -> &OwnerObservations<'drawn> {
        &self.owners
    }
}

/// The points of `values`, what a process read, at which it was not running. A tick that `lost` a
/// process does not say which, so it may have lost this one, but only between two that read it.
fn absent_points(values: &[Option<f32>], lost: impl Fn(usize) -> bool) -> Vec<usize> {
    let start = values.iter().position(Option::is_some);
    let end = values.iter().rposition(Option::is_some);
    let ran = start.zip(end).map(|(start, end)| start..=end);
    let absent = |index: &usize| {
        let outside = ran.as_ref().is_some_and(|ran| !ran.contains(index));
        values[*index].is_none() && (outside || !lost(*index))
    };
    (0..values.len()).filter(absent).collect()
}

impl Observations for StackObservations<'_> {
    fn count(&self) -> usize {
        self.owners.count()
    }

    fn wall_ns(&self, index: usize) -> Result<u64, String> {
        self.owners.wall_ns(index)
    }

    fn value(&self, reading: &Reading, index: usize) -> Result<(Option<f32>, Evidence), String> {
        let point = self.points[index];
        if reading.key == NO_OWNER_KEY {
            return Ok((point.no_owner(), Evidence::default()));
        }

        let (value, evidence) = self.owners.value(reading, index)?;
        if reading.stack == Some(false) {
            return Ok((point.total.map(|total| total * reading.divisor), evidence));
        }
        if self.process_alone {
            // macOS answers for the memory of an exited process with none, whatever it held.
            let exited = reading.key == MEMORY_KEY && value == Some(0.0);
            return Ok((value.filter(|_| !exited), evidence));
        }
        // One that was not running used nothing, which the second's own reading shows.
        Ok((value.or_else(|| point.owners.map(|_| 0.0)), evidence))
    }

    fn reach(&self, reading: &Reading, index: usize) -> Result<Option<LineReach>, String> {
        if reading.stack == Some(false) && !self.everyone {
            self.owners.drawn.reach(reading, index)
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
#[path = "live_files_board_stack_tests.rs"]
mod tests;
