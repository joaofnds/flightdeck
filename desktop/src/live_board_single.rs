//! The App a dashboard singles out: every graph by App draws it alone in its color, over the others
//! in gray, so it can be followed from graph to graph. A press on its name anywhere begins it, and
//! the strip says so and ends it, where nothing it adds moves the modules.
use gpui::{Context, IntoElement, Stateful, div, prelude::*, px, rgb};
use recording_files::read::By;

use super::LiveDashboard;
use crate::charts;
use crate::live_board::ink;
use crate::live_projection::{AppKeyed, app_name};

const NOTE_WIDTH_MAX: f32 = 220.0;
const NOTE_HEIGHT: f32 = 26.0;
const NOTE_GAP: f32 = 7.0;
const SWATCH: f32 = 8.0;

impl LiveDashboard {
    /// The App the dashboard shown singles out. The Simple page has none, since its sentence is
    /// about the whole Mac.
    pub(crate) fn board_singled(&self) -> Option<&AppKeyed> {
        let singles = self.board_shown() && !self.simple_shown();
        self.board.singled.as_ref().filter(|_| singles)
    }

    /// Singles `app` out, or lets it go where it is the one that is.
    pub(crate) fn board_single_out(&mut self, app: &AppKeyed, cx: &mut Context<Self>) {
        assert!(!self.simple_shown());
        if self.board.singled.as_ref() == Some(app) {
            self.board.singled = None;
        } else {
            self.board.singled = Some(app.clone());
        }
        self.submit();
        cx.notify();
    }

    /// Lets go of the App singled out. Whether there was one.
    pub(crate) fn board_single_end(&mut self, cx: &mut Context<Self>) -> bool {
        if self.board_singled().is_none() {
            return false;
        }
        self.board.singled = None;
        self.submit();
        cx.notify();
        true
    }

    /// The App of the layer `layer` of the graph `graph`, counted from the lowest, none for a layer
    /// of several and in a graph that splits none.
    pub(crate) fn board_app_at(&self, graph: &str, layer: usize) -> Option<&AppKeyed> {
        let split = self.board.dashboard.graphs.split(graph);
        split.filter(|split| split.by == By::App)?;
        self.files_app_colors()?.board_app_at(graph, layer)
    }

    /// Whether the graph `graph` draws the App singled out, which a read brings a moment after the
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
        let key = app.map(|(kind, key)| super::page_app_key(*kind, key));
        key.map_or(serde_json::Value::Null, |key| {
            crate::control::page::app_key_word(&key).into()
        })
    }

    /// What says which App the graphs color, and ends that.
    pub(super) fn board_single_note(&self, cx: &Context<Self>) -> Option<Stateful<gpui::Div>> {
        let app = self.board_singled()?;
        let name = app_name(app.0, &app.1);
        let colors = self.files_app_colors();
        let color = colors.and_then(|colors| colors.board_color(app));
        let color = color.map_or(ink::OTHER_APPS, charts::color);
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

    /// Has a press on `named`, which names the App `app`, single it out. One without an App and one
    /// on a page that singles none out stays as it is.
    pub(crate) fn board_single_press(
        &self,
        named: gpui::Div,
        (id, app): (String, Option<AppKeyed>),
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
            .rounded(px(4.0))
            .hover(|style| style.bg(rgb(ink::SELECTED)))
            .on_click(cx.listener(move |page, _, _, cx| page.board_single_out(&app, cx)))
            .into_any_element()
    }
}
