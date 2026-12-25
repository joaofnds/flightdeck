//! The Recording section of Settings, where the user sets the retention period. The recording holds
//! the period, so this page reads it from there and writes it back, and keeps no copy elsewhere.
//! Where the files draw the window's pages, their recording holds the period its process applies.
//! A recording the user opened is left as it was, so the page shows its period and changes none.

use std::io;
use std::path::Path;

use gpui::{Context, IntoElement, Stateful, div, prelude::*, px, rgb};
use recording_files::directory::Directory;
use recording_files::lifecycle::{Cleanup, root_open};
use recording_files::retention::RetentionPeriod;

use crate::charts::{self, ORANGE};
use crate::live_board::ink;
use crate::live_controls::{Ground, Lit, action};
use crate::live_dashboard::LiveDashboard;
use crate::live_settings::{settings_row, settings_value};
use crate::live_source_mode::SourceMode;

/// What the page shows of the period, and what a read or a save refused.
pub(crate) struct RetentionChoice {
    /// What the recording keeps.
    shown: Retention,
    /// A shorter period the user pressed for that would delete readings, until they say whether to.
    asked: Option<Retention>,
    notice: Option<RetentionNotice>,
    reading: Option<gpui::Task<()>>,
}

impl RetentionChoice {
    /// The period the controls state.
    fn stated(&self) -> Retention {
        self.asked.unwrap_or(self.shown)
    }
}

/// What went wrong with the period, with the error that says why.
enum RetentionNotice {
    /// The period the recording holds did not read.
    Unread(io::Error),
    /// The period the user chose was not saved.
    Refused(io::Error),
}

impl Default for RetentionChoice {
    fn default() -> Self {
        // A window shows the default before it reads its recording's period, which the
        // recording process keeps by the same default.
        Self {
            shown: Retention::from_seconds(RetentionPeriod::DEFAULT.seconds()),
            asked: None,
            notice: None,
            reading: None,
        }
    }
}

/// A retention period as the page states it.
#[derive(Clone, Copy)]
struct Retention {
    amount: u64,
    unit: RetentionUnit,
}

impl Retention {
    /// States a period of `seconds` in the largest unit that fits it exactly. Only a file edited
    /// by hand holds a period no unit fits, which rounds up to whole minutes.
    fn from_seconds(seconds: u64) -> Self {
        let unit = if seconds.is_multiple_of(RetentionUnit::Days.seconds()) {
            RetentionUnit::Days
        } else if seconds.is_multiple_of(RetentionUnit::Hours.seconds()) {
            RetentionUnit::Hours
        } else {
            RetentionUnit::Minutes
        };

        Self {
            amount: seconds.div_ceil(unit.seconds()),
            unit,
        }
    }

    fn seconds(self) -> u64 {
        self.amount * self.unit.seconds()
    }

    /// The same period in `unit`, rounded up, so changing the unit never shortens it.
    fn in_unit(self, unit: RetentionUnit) -> Self {
        Self {
            amount: self.seconds().div_ceil(unit.seconds()),
            unit,
        }
    }

    fn with_amount(self, amount: u64) -> Self {
        Self { amount, ..self }
    }

    /// The period as a sentence states it, such as "1 day" or "2 hours".
    fn stated(self) -> String {
        let unit = match (self.unit, self.amount) {
            (RetentionUnit::Minutes, 1) => "minute",
            (RetentionUnit::Minutes, _) => "minutes",
            (RetentionUnit::Hours, 1) => "hour",
            (RetentionUnit::Hours, _) => "hours",
            (RetentionUnit::Days, 1) => "day",
            (RetentionUnit::Days, _) => "days",
        };

        format!("{} {unit}", self.amount)
    }
}

/// A period as the page shows it: the amount and the unit its controls name, and the two as a
/// sentence states them.
#[cfg(feature = "automation")]
pub(crate) struct RetentionShown {
    pub(crate) amount: u64,
    pub(crate) unit: &'static str,
    pub(crate) period: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetentionUnit {
    Minutes,
    Hours,
    Days,
}

impl RetentionUnit {
    const ALL: [Self; 3] = [Self::Minutes, Self::Hours, Self::Days];

    const fn seconds(self) -> u64 {
        match self {
            Self::Minutes => 60,
            Self::Hours => 3_600,
            Self::Days => 86_400,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Minutes => "Minutes",
            Self::Hours => "Hours",
            Self::Days => "Days",
        }
    }

    const fn selector(self) -> &'static str {
        match self {
            Self::Minutes => "retention-unit:Minutes",
            Self::Hours => "retention-unit:Hours",
            Self::Days => "retention-unit:Days",
        }
    }
}

impl LiveDashboard {
    /// Reads the period the recording holds, keeping the unit the user chose while it states the
    /// same period.
    pub(crate) fn open_settings_retention(&mut self, cx: &mut Context<Self>) {
        self.settings.retention.asked = None;
        if self.settings.retention.reading.is_some() {
            return;
        }

        let Some(recording) = self.files_shown_recording() else {
            return;
        };
        let recording = recording.to_owned();
        let worker = cx
            .background_executor()
            .spawn(async move { open_settings_retention_files_period(&recording) });

        self.settings.retention.notice = None;
        self.settings.retention.reading = Some(cx.spawn(async move |view, cx| {
            let period = worker.await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |page, cx| {
                    page.settings_retention_read(period);
                    cx.notify();
                });
            }
        }));
    }

    pub(crate) fn settings_retention_read(&mut self, period: io::Result<u64>) {
        // Opening a recording also supplies its period. Drop the pending task
        // so a late answer from the previous recording cannot replace it.
        self.settings.retention.reading = None;
        self.settings.retention.asked = None;
        match period {
            Ok(seconds) => {
                let choice = &mut self.settings.retention;
                if choice.shown.seconds() != seconds {
                    choice.shown = Retention::from_seconds(seconds);
                }
                choice.notice = None;
            }
            Err(error) => self.settings.retention.notice = Some(RetentionNotice::Unread(error)),
        }
    }

    /// Saves `retention`, or asks the user first where that deletes readings, since one press must
    /// not lose what no other brings back. Nothing changes where it lies outside what a period may
    /// be or the page shows a recording the user opened.
    fn set_retention(&mut self, retention: Retention, cx: &mut Context<Self>) {
        // A click the window took before a recording opened lands on controls it no longer shows.
        if !self.settings_retention_changeable()
            || RetentionPeriod::from_seconds(retention.seconds()).is_none()
        {
            return;
        }

        let deletes = self.set_retention_deletes(retention);
        self.settings.retention.asked = deletes.then_some(retention);
        if !deletes {
            self.set_retention_save(retention, cx);
        }
        cx.notify();
    }

    /// Whether the recording may hold a reading that `retention` no longer keeps.
    fn set_retention_deletes(&self, retention: Retention) -> bool {
        retention.seconds() < self.settings.retention.shown.seconds()
            && self.recording_reaches(retention.seconds())
    }

    /// Saves the shorter period the user pressed for, which deletes the readings it no longer
    /// keeps.
    pub(crate) fn retention_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(asked) = self.settings.retention.asked.take() {
            self.set_retention_save(asked, cx);
        }
    }

    /// Leaves the recording as it is, and the period it had.
    pub(crate) fn retention_keep(&mut self, cx: &mut Context<Self>) {
        self.settings.retention.asked = None;
        cx.notify();
    }

    /// The page goes on showing the period the recording keeps when the save fails, and says so.
    fn set_retention_save(&mut self, retention: Retention, cx: &mut Context<Self>) {
        let Some(recording) = self.files_shown_recording() else {
            return;
        };
        let Some(period) = RetentionPeriod::from_seconds(retention.seconds()) else {
            return;
        };
        let saved = set_retention_save_files(recording, period);
        let choice = &mut self.settings.retention;
        match saved {
            Ok(()) => {
                let shorter = retention.seconds() < choice.shown.seconds();
                choice.shown = retention;
                choice.notice = None;
                if shorter {
                    self.files_retention_shortened();
                }
            }
            Err(error) => choice.notice = Some(RetentionNotice::Refused(error)),
        }
        cx.notify();
    }

    /// Takes one from the period's amount, as a press on the control before the amount does.
    pub(crate) fn keep_readings_for_less(&mut self, cx: &mut Context<Self>) {
        let stated = self.settings.retention.stated();
        self.set_retention(stated.with_amount(stated.amount - 1), cx);
    }

    /// Adds one to the period's amount, as a press on the control after the amount does.
    pub(crate) fn keep_readings_for_longer(&mut self, cx: &mut Context<Self>) {
        let stated = self.settings.retention.stated();
        self.set_retention(stated.with_amount(stated.amount + 1), cx);
    }

    /// States the period in `unit`, as a press on the unit's control does.
    pub(crate) fn keep_readings_in(&mut self, unit: RetentionUnit, cx: &mut Context<Self>) {
        self.set_retention(self.settings.retention.stated().in_unit(unit), cx);
    }

    /// Whether the page may change the period of the recording it saves to, which it leaves as it
    /// is in a recording the user opened.
    pub(crate) fn settings_retention_changeable(&self) -> bool {
        self.source() == SourceMode::Live
            && !self.native.busy()
            && self.settings.retention.reading.is_none()
    }

    /// Whether the period the recording holds did not read, so the page of an opened recording
    /// has none to show.
    fn settings_retention_unread(&self) -> bool {
        matches!(
            self.settings.retention.notice,
            Some(RetentionNotice::Unread(_))
        )
    }

    /// The period the page shows, none where it shows none: the page of an opened recording
    /// whose period did not read.
    #[cfg(feature = "automation")]
    pub(crate) fn settings_retention_shown(&self) -> Option<RetentionShown> {
        if self.settings.retention.reading.is_some()
            || (!self.settings_retention_changeable() && self.settings_retention_unread())
        {
            return None;
        }

        let shown = self.settings.retention.stated();
        Some(RetentionShown {
            amount: shown.amount,
            unit: shown.unit.label(),
            period: shown.stated(),
        })
    }

    /// What the page asks before it deletes readings, none while it asks nothing.
    pub(crate) fn settings_retention_question(&self) -> Option<String> {
        let asked = self.settings.retention.asked?;
        Some(format!(
            "This deletes every reading older than {}.",
            asked.stated()
        ))
    }

    /// What the page says went wrong with the period, none where nothing did.
    pub(crate) fn settings_retention_notice(&self) -> Option<String> {
        let notice = match self.settings.retention.notice.as_ref()? {
            RetentionNotice::Unread(error) if self.settings_retention_changeable() => format!(
                "The retention period did not read, so nothing is deleted until you choose one \
                here: {error}"
            ),
            RetentionNotice::Unread(error) => {
                format!("The retention period of the opened recording did not read: {error}")
            }
            RetentionNotice::Refused(error) => {
                format!("The retention period was not saved: {error}")
            }
        };

        Some(notice)
    }

    pub(crate) fn settings_view_retention(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let row = settings_row(
            "retention",
            "Keep readings for",
            Some(self.settings_retention_description().into()),
        );
        let row = if self.settings_retention_changeable() {
            row.child(self.settings_view_retention_controls(cx))
        } else if self.settings.retention.reading.is_some() || self.settings_retention_unread() {
            row
        } else {
            row.child(settings_value(self.settings.retention.shown.stated()))
        };

        let question = self.settings_retention_question();
        row.children(question.map(|question| settings_view_retention_question(question, cx)))
            .children(
                self.settings_retention_notice()
                    .map(settings_view_retention_notice),
            )
    }

    fn settings_retention_description(&self) -> &'static str {
        if self.settings.retention.reading.is_some() {
            "Reading how long the recording keeps its readings…"
        } else if self.native.busy() {
            "This cannot change while a recording opens."
        } else if self.settings_retention_changeable() {
            "Older readings are deleted, and cannot be brought back."
        } else {
            "Set for the recording you opened, which Flightdeck never changes."
        }
    }

    fn settings_view_retention_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.settings.retention.stated();

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.0))
            .child(
                settings_retention_group()
                    .child(
                        settings_retention_control("retention-decrease", "Keep readings for less")
                            .child("−")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.keep_readings_for_less(cx)),
                            ),
                    )
                    .child(settings_view_retention_amount(shown))
                    .child(
                        settings_retention_control(
                            "retention-increase",
                            "Keep readings for longer",
                        )
                        .child("+")
                        .on_click(cx.listener(|this, _, _, cx| this.keep_readings_for_longer(cx))),
                    ),
            )
            .child(settings_retention_group().children(
                RetentionUnit::ALL.map(|unit| Self::settings_view_retention_unit(unit, shown, cx)),
            ))
    }

    fn settings_view_retention_unit(
        unit: RetentionUnit,
        shown: Retention,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = shown.unit == unit;

        settings_retention_control(unit.selector(), unit.label())
            .aria_selected(selected)
            .when(selected, |control| {
                control.bg(rgb(ink::SELECTED)).text_color(rgb(ink::TEXT))
            })
            .child(unit.label())
            .on_click(cx.listener(move |this, _, _, cx| this.keep_readings_in(unit, cx)))
    }
}

/// The amount of the period `shown`, labelled with its unit for a screen reader.
fn settings_view_retention_amount(shown: Retention) -> impl IntoElement {
    div()
        .id("retention-amount")
        .debug_selector(move || format!("retention:{}:{}", shown.amount, shown.unit.label()))
        .role(gpui::Role::Status)
        .aria_label(format!("{} {}", shown.amount, shown.unit.label()))
        .min_w(px(32.0))
        .flex()
        .justify_center()
        .text_size(px(13.0))
        .child(shown.amount.to_string())
}

/// The period, in seconds, that the files recording at `recording` holds. A recording that does
/// not exist yet keeps the default.
pub(crate) fn open_settings_retention_files_period(recording: &Path) -> io::Result<u64> {
    match Directory::open(recording) {
        Ok(directory) => RetentionPeriod::read(&directory).map(RetentionPeriod::seconds),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(RetentionPeriod::DEFAULT.seconds())
        }
        Err(error) => Err(error),
    }
}

/// Saves `period` to the files recording at `recording`, which its process applies at its next
/// seal.
fn set_retention_save_files(recording: &Path, period: RetentionPeriod) -> io::Result<()> {
    // Settings can open before the collector. Either can create the private directory first.
    let root = root_open(recording).map_err(io::Error::other)?;
    root.file().try_lock()?;
    period.write(&root)
}

/// What holds controls that set one thing together.
fn settings_retention_group() -> gpui::Div {
    div()
        .flex()
        .items_center()
        .p(px(2.0))
        .gap(px(2.0))
        .rounded(px(7.0))
        .bg(rgb(ink::RAISED))
}

fn settings_retention_control(id: &'static str, label: &'static str) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(charts::focus_ring)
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

/// What a press would delete, and the two answers.
fn settings_view_retention_question(
    question: String,
    cx: &mut Context<LiveDashboard>,
) -> impl IntoElement {
    let keep = action("Keep them").on_click(cx.listener(|page, _, _, cx| page.retention_keep(cx)));
    let delete =
        action("Delete them").on_click(cx.listener(|page, _, _, cx| page.retention_delete(cx)));

    div()
        .id("retention-question")
        .debug_selector(|| "retention-question".into())
        .role(gpui::Role::Alert)
        .aria_label(question.clone())
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_size(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.0))
                .text_color(rgb(ORANGE))
                .child(question),
        )
        .child(keep)
        .child(delete)
}

fn settings_view_retention_notice(notice: String) -> impl IntoElement {
    div()
        .id("retention-notice")
        .debug_selector(|| "retention-notice".into())
        .role(gpui::Role::Status)
        .aria_label(notice.clone())
        .text_size(px(12.0))
        .text_color(rgb(ORANGE))
        .child(notice)
}

/// What Settings says of the last pass that deleted the files the retention period no longer
/// keeps, none where it found nothing to delete.
pub(crate) fn settings_retention_cleanup_text(pass: &Cleanup) -> Option<String> {
    let deleted = match pass.removed {
        0 => None,
        1 => Some("The last cleanup deleted 1 old file.".to_owned()),
        count => Some(format!("The last cleanup deleted {count} old files.")),
    };
    let remaining = match (pass.remaining, pass.incomplete) {
        (0, true) => Some("It may have left others.".to_owned()),
        (0, false) => None,
        (1, true) => Some("At least 1 is still to go.".to_owned()),
        (1, false) => Some("1 is still to go.".to_owned()),
        (count, true) => Some(format!("At least {count} are still to go.")),
        (count, false) => Some(format!("{count} are still to go.")),
    };

    match (deleted, remaining) {
        (Some(deleted), Some(remaining)) => Some(format!("{deleted} {remaining}")),
        (None, Some(remaining)) => Some(format!("The last cleanup deleted nothing. {remaining}")),
        (deleted, None) => deleted,
    }
}
