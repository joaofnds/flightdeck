//! The Settings page: how long the recording keeps its readings, how much of the disk they take,
//! what this run recorded, how often the window's numbers change, what the menu bar shows, and
//! which Flightdeck this is.
use gpui::{App, Context, IntoElement, SharedString, Stateful, div, prelude::*, px, rgb};

use crate::live_board::{PAGE_PADDING, ink};
use crate::live_board_format::grouped;
use crate::live_controls::{Ground, Lit, surface};
use crate::live_dashboard::LiveDashboard;
use crate::live_happened::length_text;
use crate::live_source_mode::SourceMode;

/// The widest a section of the page is drawn, so its sentences stay short enough to read and each
/// row's value stays near its name.
const SECTION_WIDTH: f32 = 640.0;
/// How far a section's text stands from its edge.
const SECTION_PADDING: f32 = 16.0;

#[derive(Default)]
pub struct Settings {
    pub open: bool,
    #[cfg(feature = "process-history")]
    pub(crate) history: crate::live_settings_history::Permissions,
    pub(crate) retention: crate::live_settings_retention::RetentionChoice,
    pub(crate) space: crate::live_settings_space::SpaceUsed,
    /// The reading of the menu bar whose look the page shows, none while all are closed.
    pub(crate) menu_bar_opened: Option<crate::menu_bar_choice::Reading>,
}

impl LiveDashboard {
    /// Opens app settings without sending a resource request to the reader.
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.native.cancel_open();
        self.leave_processes();
        self.settings.open = true;
        self.open_settings_retention(cx);
        self.open_settings_space(cx);
        #[cfg(feature = "process-history")]
        self.open_settings_history(cx);
        self.native.close_time_menu();
        self.chart_inspector = None;
        self.drag = None;
        cx.notify();
    }

    /// Leads back to the page Settings stands over, as its tab does.
    pub(crate) fn leave_settings(&mut self, cx: &mut Context<Self>) {
        assert!(self.settings.open);
        let route = self.request.route.clone();
        self.navigate(&route, cx);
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
            .child(
                div()
                    .w_full()
                    .max_w(px(SECTION_WIDTH))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .child(settings_heading())
                    .child(self.settings_view_recording(cx))
                    .child(self.settings_view_updates(cx))
                    .child(self.settings_view_menu_bar(cx))
                    .child(settings_view_about()),
            )
    }

    fn settings_view_recording(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let deleted = self.settings_cleanup(cx);
        let space = settings_value(self.settings.space.said());

        let section = settings_section("Recording");
        #[cfg(feature = "process-history")]
        let section = section.children(self.settings_view_history(cx));
        section
            .child(self.settings_view_retention(cx))
            .child(settings_row("space", "Space used", deleted).child(space))
            .children(self.settings_progress(cx).map(|report| {
                let [recorded, lost] = settings_progress_text(report);
                settings_row(
                    "recording-progress",
                    "Recorded since Flightdeck started",
                    Some(lost),
                )
                .child(settings_value(recorded))
            }))
    }

    /// What this run recorded, where the window shows the recording it writes. A recording the
    /// user opened has no part in it.
    pub(crate) fn settings_progress<'a>(
        &self,
        cx: &'a App,
    ) -> Option<&'a collector::files::told::Progress> {
        if self.source() == SourceMode::Live {
            crate::live_launch::collector_progress(cx)
        } else {
            None
        }
    }

    /// What the last cleanup deleted from the recording this run writes, where the window shows
    /// that recording.
    pub(crate) fn settings_cleanup(&self, cx: &App) -> Option<String> {
        if self.source() == SourceMode::Live {
            crate::live_launch::collector_cleanup(cx)
                .and_then(crate::live_settings_retention::settings_retention_cleanup_text)
        } else {
            None
        }
    }
}

fn settings_heading() -> impl IntoElement {
    div()
        .id("settings-heading")
        .role(gpui::Role::Heading)
        .aria_level(1)
        .pt(px(20.0))
        .text_size(px(20.0))
        .line_height(px(28.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child("Settings")
}

/// A section of the page, whose rows stand under its `title` on a dashboard module's surface.
pub(crate) fn settings_section(title: &'static str) -> gpui::Div {
    surface()
        .w_full()
        .mt(px(20.0))
        .flex()
        .flex_col()
        .px(px(SECTION_PADDING))
        .child(
            div()
                .pt(px(14.0))
                .pb(px(10.0))
                .text_size(px(13.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
}

/// A row of a section, which says what it is by its `name` and `description` and takes its value
/// or its controls beside them.
pub(crate) fn settings_row(
    id: &'static str,
    name: &'static str,
    description: Option<String>,
) -> Stateful<gpui::Div> {
    let heard = match &description {
        Some(description) => format!("{name}. {description}"),
        None => name.to_owned(),
    };

    div()
        .id(id)
        .debug_selector(|| id.into())
        .role(gpui::Role::Group)
        .aria_label(heard)
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(16.0))
        .py(px(12.0))
        .border_t_1()
        .border_color(rgb(ink::HAIRLINE))
        .child(
            div()
                .flex_grow_1()
                .flex_basis(px(240.0))
                .min_w(px(0.0))
                .max_w_full()
                .child(div().text_size(px(13.0)).child(name))
                .children(description.map(settings_row_description)),
        )
}

fn settings_row_description(description: String) -> impl IntoElement {
    let selector = description.clone();

    div()
        .debug_selector(move || selector)
        .mt(px(2.0))
        .text_size(px(12.0))
        .line_height(px(18.0))
        .text_color(rgb(ink::LABEL))
        .child(description)
}

/// The ground of a few controls of one setting.
pub(crate) fn settings_group() -> gpui::Div {
    div()
        .flex()
        .items_center()
        .p(px(2.0))
        .gap(px(2.0))
        .rounded(px(7.0))
        .bg(rgb(ink::RAISED))
}

/// A control of a `settings_group`, which a screen reader calls `label`.
pub(crate) fn settings_control(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
) -> Stateful<gpui::Div> {
    let id = id.into();
    let selector = id.to_string();

    div()
        .id(id)
        .debug_selector(move || selector)
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(crate::charts::focus_ring)
        .min_w(px(24.0))
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(rgb(ink::LABEL))
        .lit_words(Ground::Raised)
}

/// A control that stands for what is set now, where it is `picked`.
pub(crate) trait Picked: Sized {
    fn picked(self, picked: bool) -> Self;
}

impl Picked for Stateful<gpui::Div> {
    fn picked(self, picked: bool) -> Self {
        self.aria_selected(picked).when(picked, |control| {
            control.bg(rgb(ink::SELECTED)).text_color(rgb(ink::TEXT))
        })
    }
}

/// What a row reads, where nothing sets it.
pub(crate) fn settings_value(value: impl Into<SharedString>) -> impl IntoElement {
    let value = value.into();
    let selector = format!("settings-value:{value}");

    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(|| selector)
        .role(gpui::Role::Status)
        .aria_label(value.clone())
        .text_size(px(13.0))
        .text_color(rgb(ink::VALUE))
        .child(value)
}

fn settings_view_about() -> impl IntoElement {
    settings_section("About").child(
        settings_row(
            "version",
            "Flightdeck",
            Some("Everything it records stays on this Mac.".into()),
        )
        .child(settings_value(version())),
    )
}

/// The version this build was made at, which the bundle it ships in carries too.
pub(crate) fn version() -> &'static str {
    const BUNDLE: &str = include_str!("../Info.plist");
    const NAMED: &str = "<key>CFBundleShortVersionString</key><string>";
    let Some((_, after)) = BUNDLE.split_once(NAMED) else {
        unreachable!("desktop/Info.plist names the version");
    };
    let Some((version, _)) = after.split_once("</string>") else {
        unreachable!("desktop/Info.plist closes each string");
    };

    version
}

/// What Settings says of the live recording of this run: how long it recorded, then what of it
/// was lost.
pub(crate) fn settings_progress_text(report: &collector::files::told::Progress) -> [String; 2] {
    let counted = |count: u64, one: &str, several: &str| {
        (count > 0).then(|| {
            format!(
                "{} {}",
                grouped(count),
                if count == 1 { one } else { several }
            )
        })
    };
    let seconds = counted(report.lost_ticks, "second", "seconds");
    let readings = counted(report.lost_values, "reading", "readings");
    let lost = match (seconds, readings) {
        (None, None) => "Every second, with nothing lost.".to_owned(),
        (Some(lost), None) | (None, Some(lost)) => format!("{lost} lost."),
        (Some(seconds), Some(readings)) => format!("{seconds} and {readings} lost."),
    };

    [length_text(report.appended), lost]
}
