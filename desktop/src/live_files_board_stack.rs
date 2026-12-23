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
use super::super::super::board_charts::{graph_specification, mac_line, memory_limits, plot};
use super::super::super::cpu_count;
use super::super::{
    AppKeyed, OwnerObservations, Owners, OwnersDrawn, app_display_name, app_name, owner_line_name,
};
use super::{BoardAsked, BoardColors};
use crate::charts::board::{BoardPlot, Limit};
use crate::live_graphs::{Graph, Split};

/// The key of the layer the whole Mac's reading leaves once every owner is taken from it.
pub(in super::super) const NO_OWNER_KEY: &str = "no_owner";
const OTHERS_COLOR: &str = "#6d7380";
const NO_OWNER_COLOR: &str = "#454a55";
const TOTAL_COLOR: &str = "#e9edf3";
const WHOLE_MAC: &str = "Whole Mac";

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
                none: "No app",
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
fn owner_name(by: By, (kind, key): (KeyKind, &[u8])) -> String {
    if by == By::App {
        return app_name(kind, key);
    }
    let Some(process) = OwnerProcess::of(kind, key) else {
        return app_display_name(kind, key);
    };
    let program = app_display_name(KeyKind::Executable, process.executable_name);
    format!("{program} {}", process.pid)
}

/// The graph `graph` of `points`, without a reading where no read took it for the page.
pub(super) fn board_stack(
    (graph, split): (&Graph, &Split),
    (points, visible): (&Points, bool),
    asked: &BoardAsked,
    colors: &BoardColors,
) -> Result<OwnersDrawn, ReadError> {
    let keys = colors.orders.get(&graph.id).map_or(&[][..], Vec::as_slice);
    let owners = match asked.of((graph, split)) {
        Some((_, question)) => Owners::Asked(question.clone()),
        None => Owners::Apps,
    };
    let read = match &owners {
        Owners::Asked(question) => points.asks(question),
        Owners::Apps => {
            split.question().is_none() && points.app_measures().contains(&split.measure)
        }
    };
    let series = if read && visible {
        vec![(split.measure, owners.points(points, split.measure, keys)?)]
    } else {
        Vec::new()
    };
    let specification = Specification {
        unit: split.units.format.unit(),
        stack: true,
        fill: 1.0,
        board: stack_plot(split, points),
        ..graph_specification(graph, stack_lines((graph, split), keys, colors))
    };
    Ok(OwnersDrawn {
        owners,
        keys: keys.to_vec(),
        points: series,
        specification,
    })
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
        let name = owner_name(split.by, (*kind, owner));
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
/// ends.
fn stack_plot(split: &Split, points: &Points) -> BoardPlot {
    let limits = match split.whole.as_ref().map(|whole| whole.line) {
        Some(Line::CpuBusySum) => {
            let newest = points.count().checked_sub(1);
            let cores = newest.and_then(|newest| cpu_count(points, newest));
            cores.map_or_else(Vec::new, core_limits)
        }
        Some(Line::MemoryUsed) => {
            let installed = points.facts().and_then(|facts| facts.memory_bytes);
            installed.map_or_else(Vec::new, memory_limits)
        }
        _ => return plot(split.units),
    };
    BoardPlot {
        all: limits.last().map(|limit| limit.top),
        limits,
        ..plot(split.units)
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

/// The points of a stack and of the line it ends at.
pub(in super::super) struct StackObservations<'drawn> {
    owners: OwnerObservations<'drawn>,
    points: Vec<StackPoint>,
    /// Whether it ends at what everyone it splits read, rather than at the whole Mac's reading.
    everyone: bool,
}

/// What the top line of a stack reads where its layers add up to more than the whole Mac's
/// reading.
#[derive(Clone, Copy)]
pub(in super::super) enum Passed {
    /// The layers' sum. Both measure the same thing, by counters read a moment apart.
    ByCounters,
    /// The Mac's reading. macOS charges a process for memory it compressed or moved to swap, and
    /// the Mac's reading counts what is in RAM, which the layers' sum would put past what the Mac
    /// has.
    ByCharges,
}

impl Passed {
    /// How the layers can pass the line `total` a stack ends at.
    pub(in super::super) fn of(total: &Reading) -> Self {
        match total.file_line(&total.key) {
            Line::MemoryUsed => Self::ByCharges,
            _ => Self::ByCounters,
        }
    }
}

/// The sum of the layers at one point or in one tick, and what the stack ends at, in the chart's
/// unit.
#[derive(Clone, Copy)]
pub(in super::super) struct StackPoint {
    pub(in super::super) owners: Option<f32>,
    pub(in super::super) total: Option<f32>,
    pub(in super::super) passed: Passed,
}

impl StackPoint {
    pub(in super::super) fn whole(self) -> Option<f32> {
        let total = self.total?;
        Some(match (self.passed, self.owners) {
            (Passed::ByCounters, Some(owners)) => total.max(owners),
            (Passed::ByCounters, None) | (Passed::ByCharges, _) => total,
        })
    }

    pub(in super::super) fn no_owner(self) -> Option<f32> {
        Some((self.total? - self.owners?).max(0.0))
    }
}

impl<'drawn> StackObservations<'drawn> {
    pub(in super::super) fn of(
        owners: OwnerObservations<'drawn>,
        lines: &[Reading],
    ) -> Result<Self, String> {
        let Some((total, layers)) = lines.split_last() else {
            unreachable!("a stack draws the line it ends at");
        };
        let everyone = layers.iter().any(|layer| layer.key == total.key);
        let passed = if everyone {
            Passed::ByCounters
        } else {
            Passed::of(total)
        };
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
                passed,
            });
        }
        Ok(Self {
            owners,
            points,
            everyone,
        })
    }

    pub(in super::super) fn owners(&self) -> &OwnerObservations<'drawn> {
        &self.owners
    }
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
            return Ok((point.whole().map(|whole| whole * reading.divisor), evidence));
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
