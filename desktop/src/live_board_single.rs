//! The App or the process a dashboard singles out: every graph by App draws it alone in its color
//! and to its own scale, so it can be followed from graph to graph however little it does beside
//! the rest of the Mac. A press on its name anywhere begins it, and one on its name in the key of
//! each of those graphs ends it, so that nothing on the page moves.
use std::sync::Arc;

use gpui::{Context, IntoElement, Window, prelude::*, px};
use recording_files::apps::KeyKind;
use recording_files::read::By;

use super::{LiveDashboard, Wanted};
use crate::charts;
use crate::live_controls::{Ground, Lit};
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_graphs::Graphs;
use crate::live_projection::AppKeyed;
use crate::live_purpose::view::Explained;

/// How far the ground of a pressable name reaches past what it names, to each side.
pub(crate) const PRESS_OUTSET: f32 = 4.0;

impl LiveDashboard {
    /// The App or the process the dashboard shown singles out. The Simple page has none, since its
    /// sentence is about the whole Mac.
    pub(crate) fn board_singled(&self) -> Option<&AppKeyed> {
        let singles = self.board_shown() && !self.simple_shown();
        self.board.singled.as_ref().filter(|_| singles)
    }

    /// The App the dashboard shown singles out, none where it singles out a process.
    pub(crate) fn board_singled_app(&self) -> Option<&AppKeyed> {
        self.board_singled()
            .filter(|(kind, _)| *kind != KeyKind::Process)
    }

    /// What the dashboard shown singles out and the color it has there, none before a read of it.
    pub(crate) fn board_singled_color(&self) -> Option<(&AppKeyed, u32)> {
        let singled = self.board_singled()?;
        let color = self.files_app_colors()?.board_color(singled)?;
        Some((singled, charts::color(color)))
    }

    /// The graphs the dashboard shown draws. While it singles a process out, they split the Mac's
    /// processes where they split its Apps otherwise.
    pub(crate) fn board_graphs(&self) -> &Arc<Graphs> {
        let singled = self.board_singled();
        if singled.is_some_and(|(kind, _)| *kind == KeyKind::Process) {
            &self.board.dashboard.graphs_by_process
        } else {
            &self.board.dashboard.graphs
        }
    }

    /// Whether the graph `id` draws what the dashboard singles out alone, as soon as it is read.
    pub(crate) fn board_singles(&self, id: &str) -> bool {
        let split = self.board_graphs().split(id);
        split.is_some_and(|split| split.by != By::Executable)
    }

    /// Singles `app` out, an App or a process, or lets it go where it is the one that is.
    pub(crate) fn board_single_out(&mut self, app: &AppKeyed, cx: &mut Context<Self>) {
        assert!(!self.simple_shown());
        if self.board.singled.as_ref() == Some(app) {
            self.board.singled = None;
            self.submit();
            cx.notify();
        } else {
            self.board_single(app.clone(), cx);
        }
    }

    /// Singles `owner` out, an App or a process, on the page shown or on the one of everything
    /// where that page singles none out.
    pub(crate) fn board_single(&mut self, owner: AppKeyed, cx: &mut Context<Self>) {
        if self.simple_shown() {
            self.navigate(EVERYTHING_ROUTE, cx);
        }
        self.board.singled = Some(owner);
        self.submit();
        cx.notify();
    }

    /// Lets go of what is singled out. Whether anything was.
    pub(crate) fn board_single_end(&mut self, cx: &mut Context<Self>) -> bool {
        if self.board_singled().is_none() {
            return false;
        }
        self.board.singled = None;
        self.submit();
        cx.notify();
        true
    }

    /// The App or the process of the layer `layer` of the graph `graph`, counted from the lowest,
    /// none for a layer of several and in a graph that splits neither.
    pub(crate) fn board_app_at(&self, graph: &str, layer: usize) -> Option<&AppKeyed> {
        let split = self.board_graphs().split(graph);
        split.filter(|split| split.by != By::Executable)?;
        self.files_app_colors()?.board_app_at(graph, layer)
    }

    #[cfg(feature = "automation")]
    pub(crate) fn board_singled_report(&self) -> serde_json::Value {
        let app = self.board_singled();
        app.map(|app| match Wanted::of(app) {
            Some(process) => process.word(),
            None => crate::control::page::app_key_word(app),
        })
        .into()
    }

    /// Opens the card of the process singled out. Whether one is.
    pub(crate) fn board_single_details(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(process) = self.board_singled().and_then(Wanted::of) else {
            return false;
        };
        self.find_every_process(Some(process), window, cx);
        true
    }

    /// Has a press on `named`, which names the App `app`, single it out. One without an App and one
    /// on a page that singles none out stays as it is. What it names stands where it stood, since
    /// only its ground reaches past it, so `named` takes its width from where it is placed.
    pub(crate) fn board_single_press(
        &self,
        named: gpui::Div,
        (id, name, app): (String, &str, Option<AppKeyed>),
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(app) = app else {
            return named.into_any_element();
        };
        let named = named
            .id(gpui::SharedString::from(id))
            .explained(&app, cx.weak_entity());
        if self.simple_shown() || self.edit().is_some() {
            return named.into_any_element();
        }
        // The table's rows do the same from the keyboard, so these stay out of its way.
        named
            .role(gpui::Role::Button)
            .aria_label(format!("Only {name} in the graphs"))
            .mx(px(-PRESS_OUTSET))
            .px(px(PRESS_OUTSET))
            .rounded(px(4.0))
            .lit(Ground::Module)
            .on_click(cx.listener(move |page, _, _, cx| page.board_single_out(&app, cx)))
            .into_any_element()
    }
}
