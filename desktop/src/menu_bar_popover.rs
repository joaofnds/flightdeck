//! What a click on the menu bar's graph opens: the processor's last five minutes, the Apps behind
//! them, and a line for each other part of the Mac. This file reads it and words it. It draws
//! nothing.
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use gpui::{Pixels, Size, px, size};
use recording_files::read::ReadingName;

use crate::chart_axes::clock;
use crate::charts;
use crate::charts::facts::line_mean;
use crate::data::Panel;
use crate::live_board_format::{ChartFormat, Format};
use crate::live_graphs::{self, Dashboard, Graphs};
use crate::live_minutes::{Asked, MinutesRead, MinutesReader};
use crate::live_projection::StackRoom;
use crate::live_projection::files_projection::AppColors;
use crate::live_projection::files_projection::board_charts::FILL_ALONE;
use crate::live_simple::lasted;
use crate::menu_bar_graph;

pub(crate) const PLOT: Size<Pixels> = size(px(300.0), px(76.0));
pub(crate) const PLOT_SMALL: Size<Pixels> = size(px(106.0), px(18.0));
/// How many Apps it names.
pub(crate) const APPS: usize = 5;
/// How many other parts of the Mac it has a line for.
pub(crate) const ROWS: usize = 5;
/// The graphs of two of them.
const TEMPERATURE: &str = "popover-temperature";
const FANS: &str = "popover-fans";
const SPAN_SECONDS: u64 = 300;
/// How many seconds a mean may miss and still be that of all the minutes, which it then rounds to.
const MISSED_SECONDS_MAX: u64 = 30;
/// How old the newest reading may be for the popover to call it that of now. The recorder writes
/// one a second, and an older one stands for a Mac that nobody read since.
pub(crate) const NOW_SECONDS: u64 = 5;

/// The graphs it reads: the processor's, and below it one for each row.
static GRAPHS: LazyLock<Graphs> = LazyLock::new(|| {
    let rows = Dashboard::described(include_str!("menu_bar_popover.json"));
    let rows = rows.unwrap_or_else(|error| unreachable!("the rows are described wrong: {error}"));
    let processor = live_graphs::shipped()
        .graphs
        .only(menu_bar_graph::PROCESSOR_BY_APP);
    processor.with(&rows.graphs)
});

/// What the popover shows of one read.
pub(crate) struct PopoverRead {
    pub processor: Rc<Panel>,
    /// What all of the Mac did of the processor at each reading of `processor.reached()`, which its
    /// layers leave out.
    whole: Vec<Option<f32>>,
    pub rows: Vec<Rc<Panel>>,
    /// The minutes read, whose panels are those above.
    pub minutes: MinutesRead,
}

/// What it says in words.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub(crate) struct Said {
    pub processor: String,
    /// What the readings of the Apps are of.
    pub over: String,
    /// The Apps that used the most, the most first.
    pub apps: Vec<AppSaid>,
    pub rows: Vec<RowSaid>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub(crate) struct AppSaid {
    pub name: String,
    pub color: String,
    pub reading: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub(crate) struct RowSaid {
    pub name: String,
    pub reading: String,
}

pub(crate) fn reader(recording: PathBuf, colors: AppColors) -> MinutesReader {
    let asked = Asked {
        graphs: GRAPHS.clone(),
        span_seconds: SPAN_SECONDS,
        point_seconds: charts::plot_span_seconds(SPAN_SECONDS, PLOT_SMALL.width, 1),
        room: StackRoom::WINDOW,
        every_seconds: 1,
    };
    MinutesReader::new(recording, colors, asked)
}

/// The readings of the line over the stack of `panel`, which is of all of the Mac.
fn whole_values(panel: &Panel) -> Vec<Option<f32>> {
    let mut lines = panel.lines.iter();
    let whole = lines.find(|line| line.stack == Some(false));
    whole.map_or_else(Vec::new, |line| line.values.to_vec())
}

/// Has `panel` draw its lines as one, their sum, where there is room for no more.
pub(crate) fn add_lines_up(panel: &mut Panel) {
    if let Some(reached) = panel.reach.as_mut().map(Arc::make_mut) {
        add_lines_up_of(reached);
    }
    add_lines_up_of(panel);
}

/// Leaves the row of the fans out where the minutes have a temperature and no fan, since the same
/// part of the Mac gives both and some Macs have no fan.
fn leave_out_no_fans(rows: &mut Vec<Rc<Panel>>) {
    let read = |row: &Panel| {
        let mut values = row.reached().lines.iter().flat_map(|line| &*line.values);
        values.any(Option::is_some)
    };
    if rows.iter().any(|row| row.id == TEMPERATURE && read(row)) {
        rows.retain(|row| row.id != FANS || read(row));
    }
}

fn add_lines_up_of(panel: &mut Panel) {
    // The last is the one to read first, whose color a line alone has.
    let Some(mut sum) = panel.lines.pop() else {
        return;
    };
    for other in &panel.lines {
        assert_eq!(other.values.len(), sum.values.len());
        // A sum with a part missing is not known.
        let parts = sum.values.iter().zip(&other.values);
        sum.values = parts.map(|(sum, part)| Some((*sum)? + (*part)?)).collect();
        // Each line was highest in a second of its own.
        sum.extremes = None;
    }
    panel.lines = vec![sum].into();
    panel.fill = Some(FILL_ALONE);
}

impl Said {
    /// What it says before it has any reading, with `reading` in the place of each.
    pub(crate) fn unread(reading: &str) -> Self {
        let rows = GRAPHS.iter().skip(1).map(|graph| RowSaid {
            name: graph.title.clone(),
            reading: reading.to_owned(),
        });
        Self {
            processor: reading.to_owned(),
            over: String::new(),
            apps: Vec::new(),
            rows: rows.collect(),
        }
    }
}

impl PopoverRead {
    /// What the popover shows of `minutes`, none where no reading counts the Mac's cores.
    pub(crate) fn of(mut minutes: MinutesRead) -> Option<Self> {
        let mut panels = std::mem::take(&mut minutes.panels).into_iter();
        let Some(mut processor) = panels.next() else {
            unreachable!("the popover reads the processor");
        };
        let whole = whole_values(processor.reached());
        if !menu_bar_graph::fit_cores(&mut processor) {
            return None;
        }

        let rows = panels.map(|mut panel| {
            add_lines_up(&mut panel);
            Rc::new(panel)
        });
        let mut rows: Vec<_> = rows.collect();
        assert_eq!(rows.len(), ROWS);
        leave_out_no_fans(&mut rows);
        Some(Self {
            processor: Rc::new(processor),
            whole,
            rows,
            minutes,
        })
    }

    /// What it says while the wall clock reads second `now`: of wall second `pointed`, or where the
    /// user points at none, of the newest one read.
    pub(crate) fn said(&self, pointed: Option<u64>, now: u64) -> Said {
        let newest = self.newest().wall_second;
        let second = pointed.unwrap_or(newest);
        let when = if pointed.is_none() && now.saturating_sub(newest) <= NOW_SECONDS {
            "Now".into()
        } else {
            clock(second, true)
        };
        let whole = index_at(&self.processor, second);
        let whole = whole.and_then(|index| self.whole.get(index).copied().flatten());
        let rows = self.rows.iter().map(|row| RowSaid {
            name: row.title.clone(),
            reading: whole_said(row, value_at(row, 0, second)),
        });
        Said {
            processor: match whole {
                Some(_) => format!("{when}, {}", whole_said(&self.processor, whole)),
                None => format!("{when}, no reading"),
            },
            over: match pointed {
                Some(_) => when,
                None => self.over(),
            },
            apps: self.apps_said(pointed),
            rows: rows.collect(),
        }
    }

    /// What a mean over the minutes shown is of, nothing before its first rate.
    fn over(&self) -> String {
        let panel = self.processor.reached();
        let read = self.whole.iter().enumerate();
        let read = read.filter_map(|(index, value)| value.and(panel.second_at(index)));
        average_of(read, self.newest().wall_second)
    }

    pub(crate) fn newest(&self) -> ReadingName {
        self.minutes.newest
    }

    /// The Apps that used the most in wall second `pointed`, or over all the minutes shown.
    fn apps_said(&self, pointed: Option<u64>) -> Vec<AppSaid> {
        let panel = &self.processor;
        let used = |line: usize| match pointed {
            Some(second) => value_at(panel, line, second),
            None => line_mean(panel, line),
        };
        let lines = panel.lines.iter().enumerate();
        let apps = lines.filter(|(_, line)| line.legend_id.is_some());
        let apps = apps.filter_map(|(index, line)| Some((used(index)?, line)));
        let mut apps: Vec<_> = apps.filter(|(used, _)| *used > 0.0).collect();
        apps.sort_by(|(left, _), (right, _)| right.total_cmp(left));
        apps.truncate(APPS);
        apps.into_iter()
            .map(|(used, line)| AppSaid {
                name: line.name.clone(),
                color: line.color.clone(),
                reading: Format::Percent.reading(Some(used)),
            })
            .collect()
    }
}

/// What the mean of the readings of wall seconds `read`, which run oldest first, is of in minutes
/// that end with second `newest`: less than all of them where the recording began among them or
/// left some out, and nothing where none was read.
fn average_of(read: impl Iterator<Item = u64>, newest: u64) -> String {
    let begins = (newest + 1).saturating_sub(SPAN_SECONDS);
    let mut read = read.filter(|second| *second >= begins).peekable();
    let Some(first) = read.peek().copied() else {
        return String::new();
    };
    let count = read.map(|_| 1).sum::<u64>();
    if SPAN_SECONDS.saturating_sub(count) <= MISSED_SECONDS_MAX {
        return format!("Average of {} minutes", SPAN_SECONDS / 60);
    }
    let late = first - begins > MISSED_SECONDS_MAX;
    let missed_since = (newest + 1 - first).saturating_sub(count);
    if late && missed_since <= MISSED_SECONDS_MAX {
        return format!("Average since {}", clock(first, true));
    }
    format!("Average of {}", lasted(count))
}

/// Which reading of `panel.reached()` was taken in wall second `second`, the last where a recorder
/// that started again read the second once more.
fn index_at(panel: &Panel, second: u64) -> Option<usize> {
    let panel = panel.reached();
    let count = panel.positions.as_ref().map_or(0, Vec::len);
    (0..count)
        .rev()
        .find(|index| panel.second_at(*index) == Some(second))
}

fn value_at(panel: &Panel, line: usize, second: u64) -> Option<f32> {
    let index = index_at(panel, second)?;
    *panel.reached().lines.get(line)?.values.get(index)?
}

/// `value` as the window gives the reading of the whole Mac over the graph of `panel`.
fn whole_said(panel: &Panel, value: Option<f32>) -> String {
    let Some(graph) = GRAPHS.graph(&panel.id) else {
        unreachable!("the popover shows no graph {}", panel.id);
    };
    let format = ChartFormat {
        format: graph.format(),
        alone: false,
    };
    format.whole(value, panel.board.installed)
}

#[cfg(test)]
#[path = "menu_bar_popover_tests.rs"]
mod tests;
