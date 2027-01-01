//! What the harness reads of the plots: where each stands, what it shows and what draws it.
use std::time::Instant;

use gpui::{Bounds, Pixels};
use serde_json::{Value, json};

use super::time::seconds_f64;
use super::{Chart, Edge, Edging, Plots, Surface};

impl Plots {
    pub(crate) fn report(&self, now: Instant) -> Value {
        let charts = self.charts.borrow();
        let drawn = charts.iter().filter(|(_, chart)| chart.plots);
        let charts: serde_json::Map<String, Value> = drawn
            .filter_map(|(key, chart)| Some((key.clone(), self.chart_report(key, chart)?)))
            .collect();
        json!({
            "edges": self.edges.iter().map(|(point, edge)| {
                (point.to_string(), edge.report(now))
            }).collect::<serde_json::Map<String, Value>>(),
            "surface": match self.surface.get() {
                Surface::Window => "window",
                Surface::Both => "both",
                Surface::Layers => "layers",
            },
            "versions": self.versions.get(),
            "drawings": self.drawings.get(),
            "held": self.held(),
            "charts": charts,
        })
    }

    fn chart_report(&self, key: &str, chart: &Chart) -> Option<Value> {
        let plotted = chart.plotted.as_ref()?;
        let content = &plotted.content;
        let on_screen = self.on_screen(key);
        Some(json!({
            "point_seconds": self.points.get(key),
            "limits": content.scale.map(|scale| [scale.minimum, scale.maximum]),
            "drawn": [content.strip.first, content.strip.end],
            "pixels_per_second": plotted.measure.pixels_per_second,
            "redrawn_seconds": plotted.redrawn,
            "built": plotted.built,
            "on_screen": on_screen,
            "times": content.labels.iter().map(|(_, label)| label).collect::<Vec<_>>(),
        }))
    }

    /// The second at the right edge of the plot of chart `key` as the screen shows it now, or as
    /// the window drew it last where it draws the chart itself.
    pub(crate) fn on_screen(&self, key: &str) -> Option<f64> {
        let charts = self.charts.borrow();
        let plotted = charts.get(key)?.plotted.as_ref()?;
        let measure = plotted.measure;
        let left = if self.surface.get().window_draws() {
            measure.left(self.edge(key)?.right(self.now))
        } else {
            let studio = self.studio.as_ref()?.borrow();
            let across = studio.stage.as_ref()?.stands(key)? * f64::from(self.scale);
            plotted.content.strip.origin() - across
        };
        Some((left + measure.width) / measure.pixels_per_second)
    }

    /// The charts with a curve and the part of their plots in view, by their keys.
    pub(crate) fn curved(&self) -> Vec<(String, Bounds<Pixels>)> {
        let charts = self.charts.borrow();
        let drawn = charts.iter().filter(|(_, chart)| chart.plots);
        let curved = drawn.filter_map(|(key, chart)| {
            let plotted = chart.plotted.as_ref()?;
            let place = &chart.placed;
            let seen = place.plot.get().intersect(&place.mask.get());
            (plotted.content.curves() && !seen.is_empty()).then(|| (key.clone(), seen))
        });
        curved.collect()
    }

    /// Where each chart stands on the screen at `now`, by its key.
    pub(crate) fn standing(&self, now: Instant) -> Vec<(String, Standing)> {
        let charts = self.charts.borrow();
        let standing = charts.iter().filter(|(_, chart)| chart.plots);
        let standing = standing.filter_map(|(key, chart)| {
            let plotted = chart.plotted.as_ref()?;
            let right = self.on_screen(key)?;
            let edge = self.edge(key)?;
            let strip = plotted.content.strip;
            let left = right - seconds_f64(edge.window.span);
            // The picture reaches past the seconds it was drawn for by a pixel.
            let pixel = 1.0 / plotted.measure.pixels_per_second;
            let covered =
                seconds_f64(strip.first) - pixel <= left && right <= seconds_f64(strip.end) + pixel;
            let standing = Standing {
                right,
                due: edge.right(now),
                pixels_per_second: plotted.measure.pixels_per_second,
                spare: match edge.course {
                    Edging::Moves(course) => course.asked().end - edge.right(now),
                    Edging::Stands(_) | Edging::Steps(_) => f64::INFINITY,
                },
                bare: !covered,
                redrawn: plotted.redrawn,
            };
            Some((key.clone(), standing))
        });
        standing.collect()
    }
}

/// Where a chart stands on the screen.
pub(crate) struct Standing {
    /// The wall second at the right edge of its plot, and the one the clock has there.
    pub right: f64,
    pub due: f64,
    pub pixels_per_second: f64,
    /// How many seconds it can go on for before its right end shows none of the readings it waits
    /// for. Below zero it shows that many without them.
    pub spare: f64,
    /// Whether a part of its plot shows no picture.
    pub bare: bool,
    /// How many seconds in view changed how they look so far.
    pub redrawn: usize,
}

impl Edge {
    fn report(&self, now: Instant) -> Value {
        let moves = match self.course {
            Edging::Moves(course) => Some(course),
            Edging::Stands(_) | Edging::Steps(_) => None,
        };
        json!({
            "right": self.right(now),
            "span": self.window.span,
            "glides": moves.is_some(),
            "trail_seconds": moves.map(|course| course.asked().trail_seconds),
            "end": moves.map(|course| course.asked().end),
            "first": moves.map(|course| course.asked().first),
            "left": self.right(now) - seconds_f64(self.window.span),
            "steps": self.way.steps.len(),
        })
    }
}
