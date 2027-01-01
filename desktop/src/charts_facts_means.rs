//! The means of a page's charts and what their lines come to, which a page reads again on every
//! frame.
use std::rc::{Rc, Weak};

use gpui::Pixels;

use crate::charts::facts::{LineFacts, highest_level, line_facts, line_mean};
use crate::data::Panel;
use crate::live_board_format::Format;

/// The mean of every line of the charts a page shows and what each comes to on its plot, worked
/// out once for each chart.
#[derive(Default)]
pub(crate) struct LineMeans {
    charts: Vec<Means>,
}

struct Means {
    /// The chart the means are of. While this names it, no other chart takes its place in memory
    /// and nothing changes it, since a change moves it.
    panel: Weak<Panel>,
    lines: Option<Vec<Option<f32>>>,
    /// What each line comes to on a plot this wide, the last width asked for.
    facts: Option<(Pixels, Vec<LineFacts>)>,
}

impl LineMeans {
    /// The mean of line `line` of `panel`, none where it has no such line or nothing was read.
    pub(crate) fn mean(&mut self, panel: &Rc<Panel>, line: usize) -> Option<f32> {
        let means = self.of(panel).lines.get_or_insert_with(|| {
            let lines = 0..panel.lines.len();
            lines.map(|line| line_mean(panel, line)).collect()
        });
        means.get(line).copied().flatten()
    }

    /// What line `line` of `panel` comes to on a plot `width` wide, as `line_facts` works it out,
    /// that of a line that read nothing where it has no such line. Where the words tell of the
    /// chart, `format` is the one they read its lines in, always the same for one chart, and the
    /// highest point lasts as long as the line reads the same in it.
    pub(crate) fn facts(
        &mut self,
        (panel, line): (&Rc<Panel>, usize),
        width: Pixels,
        format: Option<Format>,
    ) -> LineFacts {
        let kept = &mut self.of(panel).facts;
        if kept.as_ref().is_none_or(|(kept, _)| *kept != width) {
            let lines = 0..panel.lines.len();
            let facts = lines.map(|line| {
                let facts = line_facts(panel, line, width);
                let highest = facts.highest.zip(format).map(|(highest, format)| {
                    let reads = |value| format.reading(Some(value));
                    highest_level((panel, line), width, highest, reads)
                });
                LineFacts {
                    highest: highest.or(facts.highest),
                    ..facts
                }
            });
            *kept = Some((width, facts.collect()));
        }
        let facts = kept.as_ref().and_then(|(_, facts)| facts.get(line));
        facts.copied().unwrap_or_default()
    }

    fn of(&mut self, panel: &Rc<Panel>) -> &mut Means {
        let mut charts = self.charts.iter();
        let held = charts.position(|means| means.panel.as_ptr() == Rc::as_ptr(panel));
        let held = held.unwrap_or_else(|| {
            self.charts.retain(|means| means.panel.strong_count() > 0);
            self.charts.push(Means {
                panel: Rc::downgrade(panel),
                lines: None,
                facts: None,
            });
            self.charts.len() - 1
        });
        &mut self.charts[held]
    }
}

#[cfg(test)]
#[path = "charts_facts_means_tests.rs"]
mod tests;
