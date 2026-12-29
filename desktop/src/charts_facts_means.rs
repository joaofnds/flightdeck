//! The means of a page's charts, which a page reads again on every frame.
use std::rc::{Rc, Weak};

use crate::charts::facts::line_mean;
use crate::data::Panel;

/// The mean of every line of the charts a page shows, worked out once for each chart.
#[derive(Default)]
pub(crate) struct LineMeans {
    charts: Vec<Means>,
}

struct Means {
    /// The chart the means are of. While this names it, no other chart takes its place in memory
    /// and nothing changes it, since a change moves it.
    panel: Weak<Panel>,
    lines: Vec<Option<f32>>,
}

impl LineMeans {
    /// The mean of line `line` of `panel`, none where it has no such line or nothing was read.
    pub(crate) fn mean(&mut self, panel: &Rc<Panel>, line: usize) -> Option<f32> {
        if let Some(means) = self.of(panel) {
            return means.lines.get(line).copied().flatten();
        }

        self.charts.retain(|means| means.panel.strong_count() > 0);
        let lines = 0..panel.lines.len();
        self.charts.push(Means {
            panel: Rc::downgrade(panel),
            lines: lines.map(|line| line_mean(panel, line)).collect(),
        });
        self.of(panel)?.lines.get(line).copied().flatten()
    }

    fn of(&self, panel: &Rc<Panel>) -> Option<&Means> {
        let mut charts = self.charts.iter();
        charts.find(|means| means.panel.as_ptr() == Rc::as_ptr(panel))
    }
}

#[cfg(test)]
#[path = "charts_facts_means_tests.rs"]
mod tests;
