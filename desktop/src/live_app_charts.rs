//! The rows of the charts by App: the chart of each rate the Apps spent, of their resident
//! memory, and the Overview's cards of them, each beside its ranking of Apps.

use std::rc::Rc;

use gpui::{AnyElement, Context, IntoElement, div, prelude::*, px};

use crate::data::Panel;
use crate::live_chart_view::AbsentChart;
use crate::live_dashboard::LiveDashboard;
use crate::live_rankings::view::RESIDENT_RANKING_INDEX;

/// The chart of resident memory by App.
pub const RESIDENT_PANEL_ID: &str = "live-memory-app-resident";
pub const RESIDENT_TITLE: &str = "Resident memory by app";

/// The number of the Overview's App histories. The prototype's Network and GPU histories are
/// left out, since Flightdeck records neither per app.
pub(crate) const OVERVIEW_APP_HISTORY_SLOTS: usize = 4;

/// A rate the Apps spent that a chart by App draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Cpu,
    Power,
    Disk,
}

impl Metric {
    /// The index of this measure among the rankings of Apps.
    pub const fn ranking_index(self) -> usize {
        match self {
            Self::Cpu => 0,
            Self::Power => 2,
            Self::Disk => 3,
        }
    }

    pub fn panel_id(self) -> &'static str {
        match self {
            Self::Cpu => "live-cpu-apps",
            Self::Power => "live-power-apps",
            Self::Disk => "live-disk-apps",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Cpu => "CPU by app",
            Self::Power => "Process power by app",
            Self::Disk => "Disk I/O by app",
        }
    }

    pub fn from_panel(id: &str) -> Option<Self> {
        match id {
            "live-cpu-apps" => Some(Self::Cpu),
            "live-power-apps" => Some(Self::Power),
            "live-disk-apps" => Some(Self::Disk),
            _ => None,
        }
    }
}

/// The prototype's history in place `slot` of its order, as the panel that draws it and the
/// title it carries.
pub(crate) fn overview_app_history_slot(slot: usize) -> (&'static str, &'static str) {
    match slot {
        0 => (Metric::Cpu.panel_id(), Metric::Cpu.title()),
        1 => (RESIDENT_PANEL_ID, "Memory by app"),
        2 => (Metric::Disk.panel_id(), "Disk by app"),
        3 => (Metric::Power.panel_id(), "Energy by app"),
        _ => unreachable!("Overview App history has four fixed resource slots"),
    }
}

/// What stands for the chart by App of a rate where the page has none to draw.
pub(crate) const ATTRIBUTION_UNAVAILABLE: &str = "App rate history unavailable at this observation";
/// What stands for the chart of resident memory by App where the page has none to draw.
pub(crate) const RESIDENT_UNAVAILABLE: &str =
    "Resident App history unavailable at this observation";
/// What stands for one of the Overview's charts by App where the page has none to draw.
pub(crate) const HISTORY_UNAVAILABLE: &str = "App history unavailable at this observation";

impl LiveDashboard {
    /// The row of the chart by App of `metric`, `panel` where the page draws it, beside the
    /// ranking of Apps by that measure.
    pub(crate) fn app_attribution(
        &self,
        metric: Metric,
        panel: Option<&Rc<Panel>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chart = if let Some(panel) = panel {
            self.live_chart(panel, cx).into_any_element()
        } else {
            let chart = AbsentChart {
                id: metric.panel_id(),
                title: metric.title(),
            };
            crate::live_chart_view::absent_chart(&chart, ATTRIBUTION_UNAVAILABLE.to_owned())
                .debug_selector(|| format!("attribution-unavailable:{}", metric.panel_id()))
                .into_any_element()
        };

        div()
            .debug_selector(|| format!("attribution-row:{}", metric.panel_id()))
            .flex()
            .gap(px(8.0))
            .when(self.reading_chart_columns() == 1, gpui::Styled::flex_col)
            .child(attribution_chart(self, chart))
            .child(
                div()
                    .debug_selector(|| format!("attribution-ranking:{}", metric.panel_id()))
                    .flex()
                    .flex_basis(px(0.0))
                    .flex_grow(1.0)
                    .min_w_0()
                    .child(self.app_rankings(&[metric.ranking_index()], cx)),
            )
            .into_any_element()
    }

    /// The row of the chart of resident memory by App, `panel` where the page draws it, beside
    /// the ranking of Apps by resident memory.
    pub(crate) fn memory_attribution(
        &self,
        panel: Option<&Rc<Panel>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chart = if let Some(panel) = panel {
            self.live_chart(panel, cx).into_any_element()
        } else {
            let chart = AbsentChart {
                id: RESIDENT_PANEL_ID,
                title: RESIDENT_TITLE,
            };
            crate::live_chart_view::absent_chart(&chart, RESIDENT_UNAVAILABLE.to_owned())
                .debug_selector(|| "memory-attribution-unavailable".into())
                .into_any_element()
        };

        div()
            .flex()
            .gap(px(8.0))
            .when(self.reading_chart_columns() == 1, gpui::Styled::flex_col)
            .child(attribution_chart(self, chart))
            .child(
                div()
                    .debug_selector(|| "memory-attribution-ranking".into())
                    .flex()
                    .flex_basis(px(0.0))
                    .flex_grow(1.0)
                    .min_w_0()
                    .child(self.app_rankings(&[RESIDENT_RANKING_INDEX], cx)),
            )
            .into_any_element()
    }

    /// A row of the Overview's cards of the charts by App in places `slots` of their order.
    pub(crate) fn overview_app_histories(
        &self,
        slots: &[usize],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        assert!(!slots.is_empty());
        assert!(slots.len() <= 2);
        let mut cards = div()
            .debug_selector(|| "overview-app-history-cards".into())
            .flex()
            .gap(px(8.0));
        for slot in slots {
            let (id, title) = overview_app_history_slot(*slot);
            cards = cards.child(
                div()
                    .debug_selector(move || format!("overview-app-history:{id}"))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .child(self.overview_app_histories_card(id, title, cx)),
            );
        }

        cards.into_any_element()
    }

    /// The chart by App `id` among those the Overview draws, where the page has it.
    pub(crate) fn overview_app_histories_panel(&self, id: &str) -> Option<&Rc<Panel>> {
        self.panels.iter().take(24).find(|panel| panel.id == id)
    }

    fn overview_app_histories_card(
        &self,
        id: &'static str,
        title: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(panel) = self.overview_app_histories_panel(id) {
            return self.live_chart(panel, cx).into_any_element();
        }

        let reading = HISTORY_UNAVAILABLE.to_owned();
        crate::live_chart_view::absent_chart(&AbsentChart { id, title }, reading)
            .debug_selector(move || format!("overview-app-history-unavailable:{id}"))
            .into_any_element()
    }
}

/// The chart of an attribution row, twice as wide as its ranking beside it.
fn attribution_chart(dashboard: &LiveDashboard, chart: AnyElement) -> gpui::Div {
    div()
        .flex()
        .flex_basis(px(0.0))
        .flex_grow(if dashboard.reading_chart_columns() == 1 {
            1.0
        } else {
            2.0
        })
        .min_w_0()
        .child(chart)
}
