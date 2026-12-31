//! Settings > Retention in a window the files draw, which reads the period of the recording they
//! come from.

use std::path::{Path, PathBuf};

use gpui::{
    App, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, PlatformInput,
    Point, TestAppContext, VisualTestContext, Window,
};
use recording_files::directory::Directory;
use recording_files::lifecycle::Recording;
use recording_files::retention::RetentionPeriod;

use super::LONG_READ;
use super::open_tests::open;
use super::tests::{MORNING, window_from_files_on};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::files_projection::tests::{append_every_reading, recording_path};
use crate::live_settings_space::{SpaceUsed, settings_space_bytes};

const HOUR_SECONDS: u64 = 3_600;
const DAY_SECONDS: u64 = 86_400;

#[gpui::test]
fn settings_in_a_window_the_files_draw_shows_the_period_their_recording_holds(
    cx: &mut TestAppContext,
) {
    // Goal: the files recording's period is the one its process applies, so Settings shows it.
    // Method: save a period of two hours to a recording, open a window the recording's files
    // draw, open Settings and read the period it shows.
    let recording = recording_holding("files-retention-shown", 2 * HOUR_SECONDS);
    let (page, mut context) = window_from_files_on(cx, "everything", recording, MORNING + 3);

    page.update(&mut context, |page, cx| {
        page.open_settings(cx);
        assert!(!page.settings_retention_changeable());
    });
    context.run_until_parked();

    assert!(context.debug_bounds("retention:2:Hours").is_some());
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn settings_in_a_window_the_files_draw_before_their_recording_exists_shows_a_day(
    cx: &mut TestAppContext,
) {
    // Goal: a recording that does not exist yet keeps the default period once its process starts
    // it, so Settings shows a day rather than a period that did not read.
    // Method: open a window the files of a recording that does not exist draw, open Settings, and
    // look for a day and for the notice of a period that did not read.
    let recording = recording_path("files-retention-absent");
    let (page, mut context) = window_from_files_on(cx, "everything", recording, MORNING + 3);

    open_settings(&page, &mut context);

    let shown = ["retention:1:Days", "retention-notice"]
        .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(shown, [true, false]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_period_chosen_in_a_window_the_files_draw_is_saved_to_their_recording(cx: &mut TestAppContext) {
    // Goal: the period the user chooses reaches the files recording, whose process deletes the
    // readings older than it.
    // Method: open Settings in a window the files of a recording that holds no period draw, raise
    // the amount through a click, and read the recording's period.
    let recording = recording_path("files-retention-saved");
    Recording::open(&recording).unwrap();
    let (page, mut context) =
        window_from_files_on(cx, "everything", recording.clone(), MORNING + 3);
    open_settings(&page, &mut context);

    click(&mut context, "retention-increase");

    assert_eq!(period_seconds(&recording), 2 * DAY_SECONDS);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn settings_over_an_opened_recording_shows_its_period_and_offers_no_change(
    cx: &mut TestAppContext,
) {
    // Goal: Flightdeck leaves a recording the user opened as it was, so Settings states the period
    // the opened recording holds with its unit, which no control names, and offers no control that
    // would change it.
    // Method: open a recording that holds a period of two hours in a window the files of another
    // recording draw, open Settings, and look for the period and for each control.
    let shown = recording_holding("files-retention-opened-shown", DAY_SECONDS);
    let opened = recording_holding("files-retention-opened", 2 * HOUR_SECONDS);
    let (page, mut context) = window_from_files_on(cx, "everything", shown, MORNING + 3);
    open(&page, &mut context, opened);

    open_settings(&page, &mut context);

    let shown = [
        "settings-value:2 hours",
        "retention-decrease",
        "retention-increase",
        "retention-unit:Minutes",
        "retention-unit:Hours",
        "retention-unit:Days",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(shown, [true, false, false, false, false, false]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn settings_over_an_opened_recording_whose_period_does_not_read_says_so_and_shows_none(
    cx: &mut TestAppContext,
) {
    // Goal: Flightdeck changes nothing in a recording it opened, so where the period it holds
    // does not read, Settings says so without asking for a choice it draws no control for, and
    // shows no period in place of the one it could not read.
    // Method: save a period that is not a number to a recording, open it in a window the files
    // of a recording that holds a day draw, open Settings, and read its notice and look for each
    // period.
    let shown = recording_holding("files-retention-unread-shown", DAY_SECONDS);
    let opened = recording_holding("files-retention-unread-opened", 2 * HOUR_SECONDS);
    std::fs::write(opened.join("period"), b"abc").unwrap();
    let (page, mut context) = window_from_files_on(cx, "everything", shown, MORNING + 3);
    open(&page, &mut context, opened);

    open_settings(&page, &mut context);

    let notice = page.read_with(&context, |page, _| page.settings_retention_notice());
    let says_unread = notice.is_some_and(|notice| {
        notice.starts_with("The retention period of the opened recording could not be read: ")
    });
    let periods = ["settings-value:1 day", "settings-value:2 hours"]
        .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!((says_unread, periods), (true, [false, false]));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn settings_open_while_a_recording_opens_shows_the_period_the_opened_recording_holds(
    cx: &mut TestAppContext,
) {
    // Goal: Settings shows the period of the recording the window shows, so a recording opened
    // while Settings is open replaces the period of the recording shown before.
    // Method: open Settings in a window the files of a recording that holds a day draw, open a
    // recording that holds two hours, and look for each period.
    let shown = recording_holding("files-retention-reread-shown", DAY_SECONDS);
    let opened = recording_holding("files-retention-reread-opened", 2 * HOUR_SECONDS);
    let (page, mut context) = window_from_files_on(cx, "everything", shown, MORNING + 3);
    open_settings(&page, &mut context);

    open(&page, &mut context, opened);

    let shown = ["settings-value:2 hours", "retention:1:Days"]
        .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(shown, [true, false]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn settings_open_while_a_recording_opens_reads_the_room_the_opened_recording_takes(
    cx: &mut TestAppContext,
) {
    // Goal: Settings never gives the room of the recording shown before as that of the one
    // opened while it is open.
    // Method: open Settings, put a room neither recording takes on the page, open another
    // recording, and compare the page's room with what the opened recording's files take.
    let shown = recording_holding("files-room-reread-shown", DAY_SECONDS);
    let opened = recording_holding("files-room-reread-opened", DAY_SECONDS);
    let (page, mut context) = window_from_files_on(cx, "everything", shown, MORNING + 3);
    open_settings(&page, &mut context);
    page.update(&mut context, |page, _| {
        page.settings.space = SpaceUsed::Bytes(9_000_000_000);
    });

    open(&page, &mut context, opened.clone());

    let expected = SpaceUsed::Bytes(settings_space_bytes(&opened).unwrap()).stated();
    let room = page.read_with(&context, |page, _| page.settings.space.stated());
    assert_ne!(expected.as_deref(), Some("9.0 GB"));
    assert_eq!(room, expected);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn only_a_long_read_is_told_of(cx: &mut TestAppContext) {
    // Goal: no word flashes past where the room will stand, and a slow disk leaves no blank there.
    // Method: await a read that never ends, and read what the page says at once and after half a
    // second.
    let recording = recording_path("settings-space-long");
    let (page, mut context) = window_from_files_on(cx, "everything", recording, MORNING);
    page.update(&mut context, |page, cx| {
        page.settings_space_await(cx.spawn(async |_, _| std::future::pending().await), cx);
    });
    let said =
        |context: &VisualTestContext| page.read_with(context, |page, _| page.settings.space.said());

    let first = said(&context);
    context.executor().advance_clock(LONG_READ);
    context.run_until_parked();

    assert_eq!([first, said(&context)], ["", "Reading…"]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_click_on_controls_drawn_before_an_open_changes_nothing_in_the_opened_recording(
    cx: &mut TestAppContext,
) {
    // Goal: a window hands a click to the controls of the frame it drew last, so a click that
    // lands after a recording opened, before the window draws again, reaches the controls of the
    // recording shown before, and Flightdeck still changes nothing in the recording it opened.
    // Method: open Settings in a window the files of one recording draw, find the control that
    // raises the period, then in one update, which the test platform ends by drawing, open a
    // recording that holds two hours and click where the control was. Read both periods.
    let shown = recording_holding("files-retention-stale-shown", DAY_SECONDS);
    let opened = recording_holding("files-retention-stale-opened", 2 * HOUR_SECONDS);
    let (page, mut context) = window_from_files_on(cx, "everything", shown.clone(), MORNING + 3);
    open_settings(&page, &mut context);
    let increase = context.debug_bounds("retention-increase").unwrap();

    context.update(|window, cx| {
        page.update(cx, |page, cx| {
            page.begin_recording(opened.clone(), cx).detach();
        });
        click_before_drawing(window, cx, increase.center());
    });
    context.run_until_parked();

    let periods = (period_seconds(&opened), period_seconds(&shown));
    assert_eq!(periods, (2 * HOUR_SECONDS, DAY_SECONDS));
    close_dashboard_window(&mut context, &page);
}

/// A recording that keeps its readings for three hours and holds two hours of them, and Settings
/// open over it.
fn two_hours_in_settings(
    cx: &mut TestAppContext,
    label: &str,
) -> (PathBuf, Entity<LiveDashboard>, VisualTestContext) {
    let recording = recording_holding(label, 3 * HOUR_SECONDS);
    let directory = Recording::open(&recording).unwrap();
    append_every_reading(&directory, [1; 16], MORNING - 2 * HOUR_SECONDS);
    append_every_reading(&directory, [2; 16], MORNING);
    let (page, mut context) =
        window_from_files_on(cx, "everything", recording.clone(), MORNING + 3);
    // The tick has the page read where the recording begins.
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();
    open_settings(&page, &mut context);
    (recording, page, context)
}

#[gpui::test]
fn a_press_that_would_delete_readings_asks_first(cx: &mut TestAppContext) {
    // Goal: no single press loses readings that nothing brings back.
    // Method: over two hours of readings kept for three, press for less twice, and read the
    // period saved and the question after each. The second press leaves an hour of them out.
    let (recording, page, mut context) = two_hours_in_settings(cx, "files-retention-asks");
    let asks = |context: &VisualTestContext| {
        page.read_with(context, |page, _| page.settings_retention_question())
    };
    click(&mut context, "retention-unit:Minutes");
    page.update(&mut context, |page, cx| {
        for _ in 0..50 {
            page.keep_readings_for_less(cx);
        }
    });
    let harmless = (period_seconds(&recording), asks(&context));

    click(&mut context, "retention-unit:Hours");
    click(&mut context, "retention-decrease");
    click(&mut context, "retention-decrease");

    let harmful = (period_seconds(&recording), asks(&context));
    let question = "This deletes every reading older than 1 hour.".to_owned();
    assert_eq!(harmless, (130 * 60, None));
    assert_eq!(harmful, (3 * HOUR_SECONDS, Some(question)));
    assert!(context.debug_bounds("retention:1:Hours").is_some());
    close_dashboard_window(&mut context, &page);
}

macro_rules! answer_cases {
    ($($name:ident, $answer:literal, $hours:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: the user's answer decides what the recording keeps, and ends the question.
            // Method: over two hours of readings kept for three, press for less, press the answer,
            // and read the period saved, the one shown and the question.
            let (recording, page, mut context) =
                two_hours_in_settings(cx, concat!("files-retention-", stringify!($name)));
            click(&mut context, "retention-decrease");

            click(&mut context, $answer);

            let shown = concat!("retention:", $hours, ":Hours");
            assert_eq!(period_seconds(&recording), $hours * HOUR_SECONDS);
            assert!(context.debug_bounds(shown).is_some());
            assert!(context.debug_bounds("retention-question").is_none());
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

answer_cases! {
    deleting_the_readings_saves_the_shorter_period, "Delete them", 2;
    keeping_the_readings_leaves_the_period, "Keep them", 3;
    a_press_back_to_the_period_kept_asks_nothing, "retention-increase", 3;
}

/// A recording that holds a period of `seconds`.
fn recording_holding(label: &str, seconds: u64) -> PathBuf {
    let path = recording_path(label);
    Recording::open(&path).unwrap();
    RetentionPeriod::from_seconds(seconds)
        .unwrap()
        .write(&Directory::open(&path).unwrap())
        .unwrap();
    path
}

/// The period, in seconds, that the recording at `path` holds.
fn period_seconds(path: &Path) -> u64 {
    RetentionPeriod::read(&Directory::open(path).unwrap())
        .unwrap()
        .seconds()
}

fn open_settings(page: &Entity<LiveDashboard>, context: &mut VisualTestContext) {
    page.update(context, LiveDashboard::open_settings);
    context.run_until_parked();
}

fn click(context: &mut VisualTestContext, selector: &'static str) {
    let bounds = context.debug_bounds(selector).unwrap();
    context.simulate_click(bounds.center(), Modifiers::none());
    context.run_until_parked();
}

/// Presses and releases the primary button at `position` as the platform delivers a click, without
/// the draw the test platform runs after each update.
fn click_before_drawing(window: &mut Window, cx: &mut App, position: Point<Pixels>) {
    let modifiers = Modifiers::none();
    let button = MouseButton::Left;
    let press = MouseDownEvent {
        position,
        modifiers,
        button,
        click_count: 1,
        first_mouse: false,
    };
    let release = MouseUpEvent {
        position,
        modifiers,
        button,
        click_count: 1,
    };

    window.dispatch_event(PlatformInput::MouseDown(press), cx);
    window.dispatch_event(PlatformInput::MouseUp(release), cx);
}
