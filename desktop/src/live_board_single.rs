//! The App or the process a dashboard singles out: every graph by App draws it alone in its color,
//! over the others in gray, so it can be followed from graph to graph. A press on its name anywhere
//! begins it, and the strip says so and ends it, where nothing it adds moves the modules.
use std::sync::Arc;

use gpui::{Context, IntoElement, Stateful, Window, div, prelude::*, px, rgb};
use recording_files::apps::KeyKind;
use recording_files::read::By;

use super::{LiveDashboard, Wanted};
use crate::charts;
use crate::live_board::ink;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_graphs::Graphs;
use crate::live_projection::{AppKeyed, owner_name};

const NOTE_WIDTH_MAX: f32 = 220.0;
const NOTE_HEIGHT: f32 = 26.0;
const NOTE_GAP: f32 = 7.0;
const SWATCH: f32 = 8.0;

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

    /// Whether the graph `graph` draws what is singled out, which a read brings a moment after the
    /// press.
    pub(crate) fn board_singles(&self, graph: &str) -> bool {
        let colors = self.files_app_colors();
        colors.is_some_and(|colors| {
            let singled = colors.board_singled();
            singled.is_some() && self.board_app_at(graph, 0) == singled
        })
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

    /// What says which App or process the graphs color, and ends that.
    pub(super) fn board_single_note(&self, cx: &Context<Self>) -> Option<Stateful<gpui::Div>> {
        let app = self.board_singled()?;
        let name = owner_name(app.0, &app.1);
        let color = self.board_singled_color();
        let color = color.map_or(ink::OTHER_APPS, |(_, color)| color);
        let note = div()
            .id("board-single-end")
            .debug_selector(|| "board-single-end".into())
            .role(gpui::Role::Button)
            .aria_label(format!("Only {name} in color. Show every App"))
            .flex_shrink_0()
            .max_w(px(NOTE_WIDTH_MAX))
            .h(px(NOTE_HEIGHT))
            .ml(px(12.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(NOTE_GAP))
            .rounded(px(6.0))
            .bg(rgb(ink::SELECTED))
            .hover(|style| style.bg(rgb(ink::EDGE)))
            .focusable()
            .tab_stop(true)
            .focus(charts::focus_ring)
            .text_size(px(12.0))
            .text_color(rgb(ink::TEXT))
            .on_click(cx.listener(|page, _, _, cx| {
                page.board_single_end(cx);
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(SWATCH))
                    .rounded(px(2.0))
                    .bg(rgb(color)),
            )
            .child(div().min_w_0().truncate().child(format!("Only {name}")))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(15.0))
                    .text_color(rgb(ink::LABEL))
                    .child("×"),
            );
        Some(note)
    }

    /// What opens the card of the process singled out, none where none is.
    pub(super) fn board_single_details_button(
        &self,
        cx: &Context<Self>,
    ) -> Option<Stateful<gpui::Div>> {
        let singled = self.board_singled()?;
        Wanted::of(singled)?;
        let name = owner_name(singled.0, &singled.1);
        let button = div()
            .id("board-single-details")
            .debug_selector(|| "board-single-details".into())
            .role(gpui::Role::Button)
            .aria_label(format!("Details of {name}"))
            .flex_shrink_0()
            .h(px(NOTE_HEIGHT))
            .ml(px(4.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .hover(|style| style.bg(rgb(ink::SELECTED)))
            .focusable()
            .tab_stop(true)
            .focus(charts::focus_ring)
            .text_size(px(12.0))
            .text_color(rgb(ink::VALUE))
            .on_click(cx.listener(|page, _, window, cx| {
                page.board_single_details(window, cx);
            }))
            .child("Details");
        Some(button)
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
    /// on a page that singles none out stays as it is.
    pub(crate) fn board_single_press(
        &self,
        named: gpui::Div,
        (id, name, app): (String, &str, Option<AppKeyed>),
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let singles = !self.simple_shown() && self.edit().is_none();
        let Some(app) = app.filter(|_| singles) else {
            return named.into_any_element();
        };
        // The table's rows do the same from the keyboard, so these stay out of its way.
        named
            .id(gpui::SharedString::from(id))
            .role(gpui::Role::Button)
            .aria_label(format!("Only {name} in color"))
            .rounded(px(4.0))
            .hover(|style| style.bg(rgb(ink::SELECTED)))
            .on_click(cx.listener(move |page, _, _, cx| page.board_single_out(&app, cx)))
            .into_any_element()
    }
}
