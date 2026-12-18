//! Compare two readings without moving the chart's original pin.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use gpui::Context;
use recording_files::read::incident::comparison::{Change, compare};

use super::{Interval, LiveDashboard};
use crate::live_hover::Target;

#[path = "live_change_machine.rs"]
mod machine;
#[path = "live_change_rankings.rs"]
mod rankings;
#[path = "live_changes_view.rs"]
mod view;

#[derive(Default)]
pub(super) struct State {
    page: Page,
    pub(super) restore_focus: bool,
    // Keep the worker slot until cancellation is acknowledged. A burst of clicks
    // must not start a separate decoder for every pair.
    running: bool,
    pending: Option<(PathBuf, [Target; 2])>,
}

#[derive(Default)]
enum Page {
    #[default]
    Closed,
    Picking,
    Loading(Arc<()>),
    Failed(String),
    Showing(Box<Report>, Tab),
}

struct Report {
    first: u64,
    last: u64,
    machine: Vec<machine::Row>,
    apps: [Vec<machine::Row>; 3],
    processes: [Vec<machine::Row>; 3],
    partial: bool,
    events: [Vec<Change>; 2],
    same_run: bool,
    events_incomplete: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Cpu,
    Memory,
    Writes,
    Events,
}

impl Tab {
    const ALL: [Self; 4] = [Self::Cpu, Self::Memory, Self::Writes, Self::Events];

    fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Memory => "Memory",
            Self::Writes => "Disk writes",
            Self::Events => "Events",
        }
    }

    fn measure(self) -> Option<usize> {
        match self {
            Self::Cpu => Some(0),
            Self::Memory => Some(1),
            Self::Writes => Some(2),
            Self::Events => None,
        }
    }
}

impl State {
    pub(super) fn showing(&self) -> bool {
        matches!(
            self.page,
            Page::Loading(_) | Page::Showing(..) | Page::Failed(_)
        )
    }

    pub(super) fn close(&mut self) -> bool {
        self.pending = None;
        let open = !matches!(std::mem::take(&mut self.page), Page::Closed);
        self.restore_focus |= open;
        open
    }
}

impl LiveDashboard {
    /// Freeze Live at mouse-down. Keep the hover available for a click on an exact tick.
    pub(crate) fn begin_interval(&mut self, chart: &str, second: u64, cx: &mut Context<Self>) {
        if self.request.second.is_some() || self.interval.is_some() {
            return;
        }

        let preview = self.preview.take();
        self.hold_second(cx);
        self.preview = preview;
        if self.request.second.is_some() {
            self.interval = Some(Interval {
                chart: chart.to_owned(),
                from: second,
                to: second,
                resume: true,
            });
        }
    }

    pub(crate) fn select_interval(
        &mut self,
        chart: &str,
        from: u64,
        to: u64,
        cx: &mut Context<Self>,
    ) {
        self.discard_preview();
        self.changes.close();
        if let Some(interval) = &mut self.interval {
            interval.from = from;
            interval.to = to;
            if interval.chart != chart {
                chart.clone_into(&mut interval.chart);
            }
        } else {
            let resume = self.request.second.is_none();
            self.hold_second(cx);
            self.interval = Some(Interval {
                chart: chart.to_owned(),
                from,
                to,
                resume,
            });
        }
        cx.notify();
    }

    /// Shift with an arrow extends the moving end from the chart's current reading.
    pub(crate) fn extend_interval(&mut self, chart: &str, step: i64, cx: &mut Context<Self>) {
        if self.drag.is_some() || !self.can_compare_chart(chart) {
            return;
        }
        let (from, to) = match &self.interval {
            Some(interval) if interval.chart == chart => (interval.from, interval.to),
            _ => {
                let Some(second) = self.request.second.or_else(|| self.files_newest_second())
                else {
                    return;
                };
                (second, second)
            }
        };
        let Some(next) = to.checked_add_signed(step) else {
            return;
        };
        if !self
            .view_window()
            .is_some_and(|window| window.contains(next))
        {
            return;
        }
        if next == from {
            self.clear_interval(cx);
        } else {
            self.select_interval(chart, from, next, cx);
        }
    }

    pub(crate) fn clear_interval(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(interval) = self.interval.take() else {
            return false;
        };

        if interval.resume {
            self.pause(cx);
        }

        cx.notify();
        true
    }

    pub(crate) fn interval_breakdown(&mut self, cx: &mut Context<Self>) {
        let Some(interval) = &self.interval else {
            return;
        };
        let Some(panel) = self.panels.iter().find(|panel| panel.id == interval.chart) else {
            return;
        };
        let [Some(first), Some(last)] = interval.ends().map(|second| {
            let index = crate::live_chart_view::interval::sample_index(panel, second)?;
            Some(Target::of_name(panel.places.as_ref()?[index]))
        }) else {
            return;
        };

        self.compare_points([first, last], cx);
    }

    pub(crate) fn close_comparison(&mut self) {
        self.interval = None;
        self.changes.close();
    }

    #[cfg(feature = "automation")]
    pub(crate) fn showing_comparison(&self) -> bool {
        self.changes.showing()
    }

    fn comparison_available(&self) -> bool {
        self.request.second.is_some()
            && self.files_shown_recording().is_some()
            && self.request.route != "computer"
            && !self.settings.open
            && !self.inspecting_processes()
    }

    fn pick_comparison(&mut self, cx: &mut Context<Self>) {
        self.interval = None;
        self.native.close_time_menu();
        self.changes.restore_focus = true;
        self.changes.page = Page::Picking;
        cx.notify();
    }

    pub(super) fn compare_target(&mut self, target: &Target, cx: &mut Context<Self>) -> bool {
        if !matches!(self.changes.page, Page::Picking) || !self.comparison_available() {
            self.changes.close();
            return false;
        }
        let Some(second) = self.request.second else {
            return false;
        };
        let held = self.hold.as_ref().map_or_else(
            || Target::of_second(second),
            |hold| hold.reading.target.clone(),
        );
        self.compare_points([held, target.clone()], cx);
        true
    }

    fn compare_points(&mut self, mut points: [Target; 2], cx: &mut Context<Self>) {
        let Some(path) = self.files_shown_recording().map(Path::to_owned) else {
            return;
        };
        self.discard_preview();
        self.chart_inspector = None;
        cx.notify();
        points.sort_by_key(|point| point.second);
        self.changes.restore_focus = true;
        self.changes.page = Page::Loading(Arc::new(()));
        self.changes.pending = Some((path, points));
        self.start_comparison(cx);
    }

    fn start_comparison(&mut self, cx: &mut Context<Self>) {
        if self.changes.running {
            return;
        }
        let Page::Loading(owner) = &self.changes.page else {
            return;
        };
        let Some((path, points)) = self.changes.pending.take() else {
            return;
        };
        self.changes.running = true;
        let owner = Arc::downgrade(owner);
        let worker = cx
            .background_executor()
            .spawn(async move { read(&path, &points, &owner) });
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let Some(view) = this.upgrade() else {
                return;
            };
            view.update(cx, |page, cx| {
                page.changes.running = false;
                if page.changes.pending.is_some() {
                    page.start_comparison(cx);
                    return;
                }
                if !matches!(page.changes.page, Page::Loading(_)) {
                    return;
                }
                page.changes.page = match result {
                    Ok(report) => Page::Showing(Box::new(report), Tab::Cpu),
                    Err(message) => Page::Failed(message),
                };
                cx.notify();
            });
        })
        .detach();
    }
}

fn read(path: &Path, [before, after]: &[Target; 2], owner: &Weak<()>) -> Result<Report, String> {
    let first = before.second;
    let last = after.second;
    if !(1..3_600).contains(&(last - first)) {
        return Err("Pick two different seconds less than an hour apart.".into());
    }
    let pair = machine::read(
        path,
        (first, before.name()),
        (last, after.name()),
        owner.clone(),
    )?;
    let comparison = compare(path, pair.first.name(), pair.last.name(), || {
        owner.strong_count() == 0
    })
    .map_err(|_| "Could not verify both readings. Choose two other points.")?
    .ok_or("Comparison cancelled.")?;
    if pair.first != comparison.first || pair.last != comparison.last {
        return Err("The recording changed. Pick again.".into());
    }
    let ranked = rankings::rank(&comparison);
    Ok(Report {
        first,
        last,
        machine: pair.rows,
        apps: rows(ranked.apps),
        processes: rows(ranked.processes),
        partial: ranked.incomplete || pair.process_rows_incomplete,
        same_run: comparison.first.run == comparison.last.run,
        events: [comparison.starts, comparison.exits],
        events_incomplete: comparison.incomplete,
    })
}

fn rows(ranked: [Vec<rankings::Row>; 3]) -> [Vec<machine::Row>; 3] {
    let [cpu, memory, writes] = ranked;
    [(cpu, "%"), (memory, "GiB"), (writes, "MB/s")].map(|(group, unit)| {
        group
            .into_iter()
            .map(|row| machine::Row::new(&row.name, unit, Some(row.before), Some(row.after)))
            .collect()
    })
}
