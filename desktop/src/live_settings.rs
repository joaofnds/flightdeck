//! The Settings page: how long the recording keeps its readings, and how the live recording goes.
use gpui::{Context, IntoElement, div, prelude::*, px, rgb};

use crate::live_board::{PAGE_PADDING, ink};
use crate::live_controls::surface;
use crate::live_dashboard::LiveDashboard;

/// The widest a section of the page is drawn, so its sentences stay short enough to read.
const SECTION_WIDTH: f32 = 720.0;

#[derive(Default)]
pub struct Settings {
    pub open: bool,
    pub(crate) retention: crate::live_settings_retention::RetentionChoice,
}

impl LiveDashboard {
    /// Opens app settings without sending a resource request to the reader.
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.native.cancel_open();
        self.leave_processes();
        self.settings.open = true;
        self.open_settings_retention(cx);
        self.native.close_time_menu();
        self.chart_inspector = None;
        self.drag = None;
        cx.notify();
    }

    pub fn settings_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("settings-page")
            .debug_selector(|| "settings-page".into())
            .accessibility_id("flightdeck.settings")
            .role(gpui::Role::Group)
            .aria_label("Settings")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(PAGE_PADDING))
            .gap(px(8.0))
            .child(settings_heading())
            .when(self.native_notice_shown(cx), |page| {
                page.child(self.native_notice(cx))
            })
            .child(self.settings_view_retention(cx))
            .children(crate::live_launch::collector_progress(cx).map(settings_view_progress))
    }
}

fn settings_heading() -> impl IntoElement {
    div()
        .id("settings-heading")
        .role(gpui::Role::Heading)
        .aria_level(1)
        .px(px(4.0))
        .py(px(6.0))
        .text_size(px(15.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child("Settings")
}

/// A section of the page under its `title`, with a dashboard module's surface.
pub(crate) fn settings_section(title: &'static str) -> gpui::Div {
    surface()
        .w_full()
        .max_w(px(SECTION_WIDTH))
        .flex()
        .flex_col()
        .p(px(16.0))
        .gap(px(12.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
}

fn settings_view_progress(report: &collector::files::told::Progress) -> impl IntoElement + use<> {
    let [positions, losses] = settings_progress_text(report);

    settings_section("Live recording this run")
        .id("recording-progress")
        .debug_selector(|| "recording-progress".into())
        .accessibility_id("flightdeck.recording-progress")
        .role(gpui::Role::Group)
        .aria_label(format!("Live recording this run. {positions} {losses}"))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .child(
                    div()
                        .debug_selector(|| positions.clone())
                        .text_color(rgb(ink::VALUE))
                        .child(positions),
                )
                .child(
                    div()
                        .debug_selector(|| losses.clone())
                        .text_color(rgb(ink::LABEL))
                        .child(losses),
                ),
        )
}

/// What Settings says of the live recording of this run: the tick each stage last reached, then
/// what waits and what was lost.
pub(crate) fn settings_progress_text(report: &collector::files::told::Progress) -> [String; 2] {
    let tick = |position: u64| match position {
        0 => "none".to_owned(),
        number => number.to_string(),
    };
    let positions = format!(
        "Latest tick sampled {}, appended {}, durable {}, sealed {}.",
        tick(report.sampled),
        tick(report.appended),
        tick(report.durable),
        tick(report.sealed),
    );
    let losses = format!(
        "Oldest pending write or seal {} ms. Lost ticks {}. Lost values {}.",
        report.backlog_ns.div_ceil(1_000_000),
        report.lost_ticks,
        report.lost_values,
    );

    [positions, losses]
}
