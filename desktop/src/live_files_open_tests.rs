use std::path::{Path, PathBuf};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use recording_files::directory::Directory;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::machine::code;
use recording_files::names::{FileName, name_parse};
use recording_files::retention::{Clock, ClockReading, RetentionPeriod};
use recording_files::second::{MachineValue, Second, Series};

use super::computer_tests::{OTHER_MAC, THIS_MAC, append_ticks};
use super::hold_tests::{chart_windows, minute_file, process_started, show_every_chart};
use super::hover_tests::hover;
use super::tests::navigate;
use super::tests::{
    MORNING, SECOND_NS, append_at, append_readouts, append_run_readouts, hold_second,
    minute_tick_at, recording_each_minute_sealed, window_from_files_on,
};
use super::watch::tests::{WAIT, signal_channel};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::{close_dashboard_window, menu_control_bounds};
use crate::live_projection::files_projection::tests::{appender_start, listing, recording_path};
use crate::live_source_mode::SourceMode;

#[gpui::test]
fn an_opened_recording_draws_the_page_from_its_own_files(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, File > Open Recording draws the page from the files
    // of the recording opened (TASK-224.8 observation 4).
    // Method: append three seconds at 50 degrees to one recording and three at 70 to another.
    // Open the CPU page over the first, open the second, tick the page, and read the temperature
    // its readouts give.
    let shown = recording_at("files-open-shown", 50.0);
    let opened = recording_at("files-open-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);

    open(&page, &mut context, opened);

    assert_eq!(celsius_shown(&page, &context), Some(70.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn an_opened_recording_s_chart_and_hovered_second_show_readings_only_it_holds(
    cx: &mut TestAppContext,
) {
    // Goal: after an open, a chart draws the opened recording's readings and a hover reads its
    // seconds, so no line or hovered value shows the recording shown before (TASK-224.8
    // observation 4, review S8).
    // Method: append three seconds at 50, 51 and 52 degrees to one recording and three at 70, 71
    // and 72 to another. Open the CPU page over the first in a window that draws every chart,
    // open the second, and read the values the temperature chart's CPU line draws. Rest the
    // pointer on the middle second, and read the temperature the readouts give.
    let shown = recording_path("files-open-drawn-shown");
    let readings = [(50.0, 0), (51.0, 0), (52.0, 0)];
    append_readouts(&Recording::open(&shown).unwrap(), MORNING, readings);
    let opened = recording_path("files-open-drawn-opened");
    let readings = [(70.0, 0), (71.0, 0), (72.0, 0)];
    append_readouts(&Recording::open(&opened).unwrap(), MORNING, readings);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    show_every_chart(&mut context);
    open(&page, &mut context, opened);
    let drawn = temperatures_drawn(&page, &context);

    hover(&page, &mut context, MORNING + 1);

    let read = (drawn, celsius_shown(&page, &context));
    assert_eq!(read, (vec![70.0, 71.0, 72.0], Some(71.0)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn an_opened_recording_nothing_writes_to_is_left_as_it_was(cx: &mut TestAppContext) {
    // Goal: opening a recording reads it and writes nothing to it, so a recording copied from
    // another Mac stays as it came (TASK-224.8 observation 4).
    // Method: append three seconds to a recording and remove its lock file, which a copy need not
    // hold, so that opening it as its process does would make one. List the recording and every
    // file and directory in it with its length and when it last changed. Open the CPU page over
    // another recording, open the first, tick the page, and list the first again.
    let shown = recording_at("files-open-unchanged-shown", 50.0);
    let opened = recording_at("files-open-unchanged-opened", 70.0);
    std::fs::remove_file(opened.join("lock")).unwrap();
    let before = listing(&opened);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);

    open(&page, &mut context, opened.clone());

    assert_eq!(listing(&opened), before);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_open_publishes_the_newest_readout_and_plot_before_the_next_tick(cx: &mut TestAppContext) {
    // Capture the first state available to render after Open, before a tick
    // can repair a new source label over the previous recording's chart.
    let shown = recording_at("files-open-first-shown", 50.0);
    let opened = recording_at("files-open-first-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    show_every_chart(&mut context);
    hold_second(&page, &mut context, MORNING);

    page.update(&mut context, |page, cx| {
        page.begin_recording(opened, cx).detach();
        assert_eq!(page.source(), SourceMode::Live);
        assert_eq!(page.shown_second(), Some(MORNING));
        assert_eq!(page.shown_summary()["cpu_celsius"].as_f64(), Some(50.0));
    });
    context.run_until_parked();

    let published = page.read_with(&context, |page, _| {
        (
            page.source(),
            page.shown_second(),
            page.shown_summary()["cpu_celsius"].as_f64(),
        )
    });

    assert_eq!(
        published,
        (SourceMode::Recorded, Some(MORNING + 2), Some(70.0))
    );
    assert_eq!(temperatures_drawn(&page, &context), [70.0; 3]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn returning_to_the_same_page_does_not_revive_a_cancelled_open(cx: &mut TestAppContext) {
    // Navigate away and back before the trial read finishes. A matching route
    // alone must not replace the live recording with an obsolete answer.
    let shown = recording_at("files-open-navigation-shown", 50.0);
    let opened = recording_at("files-open-navigation-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown.clone(), MORNING + 3);

    page.update(&mut context, |page, cx| {
        page.begin_recording(opened, cx).detach();
        page.navigate("memory", cx);
        page.navigate("cpu", cx);
        assert!(page.native.busy());
    });
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert!(!page.native.busy());
        assert_eq!(page.files_shown_recording(), Some(shown.as_path()));
    });
    assert_eq!(celsius_shown(&page, &context), Some(50.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_pin_picked_during_an_open_keeps_its_exact_reading(cx: &mut TestAppContext) {
    // Both recordings have the same seconds. Pin the middle tick on the
    // current chart before the open can publish its different readings.
    let shown = recording_at("files-open-pin-shown", 50.0);
    let opened = recording_at("files-open-pin-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    let target = crate::live_hover::Target::of_name(recording_files::read::ReadingName {
        wall_second: MORNING + 1,
        run: [1; 16],
        part: 0,
        tick: 1,
    });

    page.update(&mut context, |page, cx| {
        page.begin_recording(opened, cx).detach();
        page.pin_target(target.clone(), cx);
    });
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert_eq!(page.pinned_second(), Some(MORNING + 1));
        assert_eq!(page.reading_target(), Some(&target));
    });
    assert_eq!(celsius_shown(&page, &context), Some(50.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn pause_during_an_open_keeps_the_current_recording_and_its_hold(cx: &mut TestAppContext) {
    // Press Pause on the live source before the other recording can replace it.
    let shown = recording_at("files-open-pause-shown", 50.0);
    let opened = recording_at("files-open-pause-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);

    page.update(&mut context, |page, cx| {
        page.begin_recording(opened, cx).detach();
        page.pause(cx);
    });
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert!(page.holds_second());
        assert_eq!(page.shown_second(), Some(MORNING + 2));
    });
    assert_eq!(celsius_shown(&page, &context), Some(50.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_range_picked_during_an_open_keeps_its_recording(cx: &mut TestAppContext) {
    // Choose a range on the live chart while the other chart is still reading.
    // The pending answer carries an older range and must leave this one alone.
    let shown = recording_at("files-open-range-shown", 50.0);
    let opened = recording_at("files-open-range-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);

    page.update(&mut context, |page, cx| {
        page.begin_recording(opened, cx).detach();
        page.set_range(super::Range::Last(60), cx);
    });
    context.run_until_parked();

    assert_eq!(celsius_shown(&page, &context), Some(50.0));
    assert_eq!(
        page.read_with(&context, |page, _| page.range),
        super::Range::Last(60)
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn closing_before_an_open_finishes_keeps_the_live_recording(cx: &mut TestAppContext) {
    // Take the window state during the open, then let the old page receive
    // the answer while the closing window's owner still holds the page.
    let shown = recording_at("files-open-closing-shown", 50.0);
    let opened = recording_at("files-open-closing-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown.clone(), MORNING + 3);

    let state = page.update(&mut context, |page, cx| {
        page.begin_recording(opened, cx).detach();
        page.window_state()
    });
    context.run_until_parked();

    assert_eq!(state.files.unwrap().page.recording, shown);
    page.read_with(&context, |page, _| {
        assert!(!page.native.busy());
        assert!(page.files_shown_recording().is_none());
    });
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn an_unreadable_day_keeps_the_exact_hold_and_its_links(cx: &mut TestAppContext) {
    // Refuse the requested page after the root check succeeds. Two runs read
    // the same second so a hold reconstructed from just its time would differ.
    let shown = recording_at("files-open-day-shown", 50.0);
    append_run_readouts(
        &Recording::open(&shown).unwrap(),
        [2; 16],
        MORNING,
        [(70.0, 0)],
    );
    let opened = recording_each_minute_sealed("files-open-day-unreadable", 2);
    let minute = minute_file(&opened, [1; 16], MORNING);
    let day = minute.parent().unwrap();
    let (page, mut context) = window_from_files_on(cx, "cpu", shown.clone(), MORNING + 3);
    show_every_chart(&mut context);
    let target = crate::live_hover::Target::of_name(recording_files::read::ReadingName {
        wall_second: MORNING,
        run: [1; 16],
        part: 0,
        tick: 0,
    });
    page.update(&mut context, |page, cx| page.pin_target(target.clone(), cx));
    context.run_until_parked();
    let windows = chart_windows(&page, &context);
    let temperatures = temperatures_drawn(&page, &context);
    super::tests::set_mode(day, 0o300);
    recording_files::read::recording_check(&opened).unwrap();

    let check = |page: &LiveDashboard| {
        assert_eq!(page.files_shown_recording(), Some(shown.as_path()));
        assert_eq!(page.source(), SourceMode::Live);
        assert_eq!(page.reading_target(), Some(&target));
        assert_eq!(page.files_top_apps().unwrap().unwrap().1, target);
        assert!(
            page.native
                .notice
                .as_deref()
                .unwrap()
                .starts_with("Recording unchanged")
        );
        assert_eq!(page.shown_summary()["cpu_celsius"].as_f64(), Some(50.0));
    };
    page.update(&mut context, |page, cx| {
        page.begin_recording(opened.clone(), cx).detach();
    });
    context.run_until_parked();
    context.update(|window, cx| {
        check(page.read(cx));
        window.refresh();
        window.draw(cx).clear(cx);
        check(page.read(cx));
    });
    super::tests::set_mode(day, 0o700);
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();

    page.read_with(&context, |page, _| check(page));
    assert_eq!(chart_windows(&page, &context), windows);
    assert_eq!(temperatures_drawn(&page, &context), temperatures);
    assert_eq!(celsius_shown(&page, &context), Some(50.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_folder_that_holds_no_recording_leaves_the_page_as_it_was(cx: &mut TestAppContext) {
    // Goal: opening a folder that holds no recording, as the Downloads folder, leaves the page
    // drawing the recording it drew and says why (TASK-224.8 observation 4).
    // Method: open the CPU page over a recording of three seconds at 50 degrees, open a folder
    // holding a file, tick the page, and read the temperature its readouts give, where its
    // readings come from and its notice.
    let shown = recording_at("files-open-refused-shown", 50.0);
    let folder = recording_path("files-open-refused-folder");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("notes.txt"), b"notes").unwrap();
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);

    open(&page, &mut context, folder);

    let read = (
        celsius_shown(&page, &context),
        page.read_with(&context, |page, _| page.source()),
        page.read_with(&context, |page, _| page.native.notice.clone()),
    );
    assert_eq!(
        read,
        (
            Some(50.0),
            SourceMode::Live,
            Some("Recording unchanged: the folder holds no recording".to_owned()),
        )
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn settings_says_why_a_folder_that_holds_no_recording_did_not_open(cx: &mut TestAppContext) {
    // Goal: Settings says why a folder did not open as a recording, as every page does, since
    // the Open Recording item of the menu works while Settings is open.
    // Method: open a page over a recording, read that it draws no notice, open Settings, open a
    // folder holding a file, and read whether Settings draws the notice.
    let shown = recording_at("files-open-settings-shown", 50.0);
    let folder = recording_path("files-open-settings-folder");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("notes.txt"), b"notes").unwrap();
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    page.update(&mut context, LiveDashboard::open_settings);
    context.run_until_parked();
    let before = context.debug_bounds("native-notice");

    open(&page, &mut context, folder);

    assert_eq!(before, None);
    assert!(context.debug_bounds("native-notice").is_some());
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_computer_page_of_an_opened_recording_shows_the_mac_that_recorded_it(
    cx: &mut TestAppContext,
) {
    // Goal: the Computer page stays open when a recording opens, and shows the facts of the Mac
    // that recorded it rather than those of the recording it drew (TASK-224.8 observation 4).
    // Method: append three seconds through a run of this Mac to one recording, and three through
    // a run of another Mac to a second. Open the Computer page over the first, open the second,
    // tick the page, and read its page and the model its card shows.
    let shown = recording_path("files-open-computer-shown");
    append_ticks(
        &Recording::open(&shown).unwrap(),
        [1; 16],
        &THIS_MAC,
        MORNING,
    );
    let opened = recording_path("files-open-computer-opened");
    append_ticks(
        &Recording::open(&opened).unwrap(),
        [2; 16],
        &OTHER_MAC,
        MORNING,
    );
    let (page, mut context) = window_from_files_on(cx, "computer", shown, MORNING + 3);

    open(&page, &mut context, opened);

    let route = page.read_with(&context, |page, _| page.request.route.clone());
    let other_model = context
        .debug_bounds("computer-spec:Model identifier:Mac16,6")
        .is_some();
    assert_eq!((route.as_str(), other_model), ("computer", true));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_computer_page_of_an_opened_recording_says_its_facts_are_saved(cx: &mut TestAppContext) {
    // Goal: the Computer page of an opened recording shows the facts of the Mac that recorded it,
    // read from its files rather than from this Mac, so its description and the window bar stop
    // naming this Mac and live information (TASK-224.8 observation 4).
    // Method: open the Computer page over one recording and read its labels, then open a second
    // recording and read them again.
    let shown = recording_path("files-open-computer-labels-shown");
    append_ticks(
        &Recording::open(&shown).unwrap(),
        [1; 16],
        &THIS_MAC,
        MORNING,
    );
    let opened = recording_path("files-open-computer-labels-opened");
    append_ticks(
        &Recording::open(&opened).unwrap(),
        [2; 16],
        &OTHER_MAC,
        MORNING,
    );
    let (page, mut context) = window_from_files_on(cx, "computer", shown, MORNING + 3);
    let before = computer_labels_shown(&mut context);

    open(&page, &mut context, opened);

    let after = computer_labels_shown(&mut context);
    assert_eq!(
        (before, after),
        ([true, true, false, false], [false, false, true, true])
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_model_card_of_an_opened_recording_of_another_mac_does_not_name_this_mac(
    cx: &mut TestAppContext,
) {
    // Goal: the model card of a Mac Flightdeck knows no name for heads its facts with the Mac they
    // come from, so over an opened recording it names the Mac that recorded it rather than this
    // Mac (TASK-224.8 observation 4).
    // Method: open the Computer page over a recording of this Mac, open a recording of another
    // Mac, and look for each heading of the model card.
    let shown = recording_path("files-open-model-card-shown");
    append_ticks(
        &Recording::open(&shown).unwrap(),
        [1; 16],
        &THIS_MAC,
        MORNING,
    );
    let opened = recording_path("files-open-model-card-opened");
    append_ticks(
        &Recording::open(&opened).unwrap(),
        [2; 16],
        &OTHER_MAC,
        MORNING,
    );
    let (page, mut context) = window_from_files_on(cx, "computer", shown, MORNING + 3);

    open(&page, &mut context, opened);

    let headings = [
        "computer-model:This Mac",
        "computer-generation:Current hardware inventory",
        "computer-model:The Mac that recorded",
        "computer-generation:Saved hardware inventory",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(headings, [false, false, true, true]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_page_of_an_opened_recording_says_its_readings_are_recorded(cx: &mut TestAppContext) {
    // Goal: the readings of an opened recording are saved ones, so the page names them recorded,
    // as a window that opened a saved recording through its worker does, rather than judging
    // them against the clock as the live Mac's.
    // Method: open the CPU page over one recording, open a second, and read the page's status.
    let shown = recording_at("files-open-status-shown", 50.0);
    let opened = recording_at("files-open-status-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);

    open(&page, &mut context, opened);

    let status = page.read_with(&context, |page, _| page.status());
    assert_eq!(status, "Recorded");
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_window_that_opened_a_recording_names_it_recorded_in_its_title_and_follow_control(
    cx: &mut TestAppContext,
) {
    // Goal: once File > Open Recording commits, the window's title and its follow control name
    // the recording a saved one, so the user cannot take its readings for the live Mac's.
    // Method: open the CPU page over one recording, open a second, and read the window's source,
    // its title and its follow control's label.
    let shown = recording_at("files-open-title-shown", 50.0);
    let opened = recording_at("files-open-title-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);

    open(&page, &mut context, opened);

    let source = page.read_with(&context, |page, _| page.source());
    assert_eq!(
        (source, source.title(), source.following_label(true)),
        (SourceMode::Recorded, "Flightdeck · Recorded", "Latest")
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_self_page_of_a_window_showing_an_opened_recording_says_its_diagnostics_are_saved(
    cx: &mut TestAppContext,
) {
    // Goal: the files draw the Self page, so while the window shows a recording the user opened
    // it shows what that recording's process spent, and its window bar says so (TASK-224 AC #11).
    // Method: open the CPU page over one recording, open a second, then open the Self page and
    // read the note its window bar gives.
    let shown = recording_at("files-open-self-saved-shown", 50.0);
    let opened = recording_at("files-open-self-saved-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    open(&page, &mut context, opened);

    navigate(&page, &mut context, "self");

    let notes = [
        "source-sidebar:Live Flightdeck diagnostics",
        "source-sidebar:Saved Flightdeck diagnostics",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(notes, [false, true]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_held_on_an_opened_recording_stays_while_the_recording_goes_on_collecting(
    cx: &mut TestAppContext,
) {
    // Goal: picking a second on a chart of an opened recording holds it, as on the live one, so
    // the page shows that second's readings and the charts keep the range they showed while the
    // recording goes on collecting (GLOSSARY Hold; TASK-224.8 observation 4).
    // Method: hold the middle of the opened recording's three seconds, append a fourth second
    // to it through another run, tick the page, and read the temperature and the windows.
    let (page, mut context, opened) = window_on_opened_seconds(cx, "files-open-hold-collecting");
    let windows = chart_windows(&page, &context);
    hold_second(&page, &mut context, MORNING + 1);

    append_run_readouts(
        &Recording::open(&opened).unwrap(),
        [2; 16],
        MORNING + 3,
        [(73.0, 0)],
    );
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();

    let held = (
        celsius_shown(&page, &context),
        chart_windows(&page, &context) == windows,
    );
    assert_eq!(held, (Some(71.0), true));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_held_on_an_opened_recording_shows_its_readings_on_every_page(cx: &mut TestAppContext) {
    // Goal: a second held on a chart of an opened recording holds every page, as on the live
    // one (GLOSSARY Hold; TASK-224.8 observation 4).
    // Method: hold the middle of the opened recording's three seconds on the CPU page, open the
    // Overview, tick it, and read its temperature.
    let (page, mut context, _) = window_on_opened_seconds(cx, "files-open-hold-pages");
    hold_second(&page, &mut context, MORNING + 1);

    page.update(&mut context, |page, cx| page.navigate("overview", cx));
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();

    assert_eq!(celsius_shown(&page, &context), Some(71.0));
    close_dashboard_window(&mut context, &page);
}

/// The CPU page of a window over a recording reading 50 degrees, which then opens a recording
/// named `name` whose three seconds from `MORNING` read 70, 71 and 72 degrees, and the path of
/// the opened recording.
fn window_on_opened_seconds(
    cx: &mut TestAppContext,
    name: &str,
) -> (Entity<LiveDashboard>, VisualTestContext, PathBuf) {
    let shown = recording_at(&format!("{name}-shown"), 50.0);
    let opened = recording_path(&format!("{name}-opened"));
    append_readouts(
        &Recording::open(&opened).unwrap(),
        MORNING,
        [(70.0, 0), (71.0, 0), (72.0, 0)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    open(&page, &mut context, opened.clone());
    (page, context, opened)
}

#[gpui::test]
fn returning_to_live_drops_the_saved_recordings_absolute_range(cx: &mut TestAppContext) {
    // The saved interval also exists in the live history. It must not turn
    // the end of yesterday's selection into the newest live reading.
    let (page, mut context, _) = window_on_opened_seconds(cx, "files-absolute-range");
    page.update(&mut context, |page, cx| {
        page.select_range(
            crate::time_range::Range::Between {
                first: MORNING - 10,
                last: MORNING + 1,
            },
            cx,
        );
    });

    let range = page.update(&mut context, |page, _| page.window_state().range);

    assert_eq!(range, crate::time_range::Range::History);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_window_that_showed_an_opened_recording_opens_again_on_the_live_recording(
    cx: &mut TestAppContext,
) {
    // Goal: a window closed while it showed a recording the user opened opens again on the live
    // recording it opened over, following its newest second, as a window that opened a saved
    // recording always has, rather than holding a second of the opened one over the live one
    // (TASK-224.8 observation 4).
    // Method: open the CPU page over one recording, open a second, hold its middle second, and
    // read what the window keeps for opening again: its recording, its held second and its
    // hold.
    let shown = recording_at("files-open-again-shown", 50.0);
    let opened = recording_at("files-open-again-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown.clone(), MORNING + 3);
    open(&page, &mut context, opened);
    hold_second(&page, &mut context, MORNING + 1);

    let kept = page.update(&mut context, |page, _| {
        let state = page.window_state();
        let recording = state.files.map(|chart| chart.page.recording);
        (recording, state.request.second, state.hold.is_none())
    });

    assert_eq!(kept, (Some(shown), None, true));
    close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn a_window_over_a_saved_recording_alone_keeps_it_as_it_closes(cx: &mut TestAppContext) {
    // Goal: a window that opened over a saved recording alone keeps that recording for opening
    // again, since no live recording stands behind it to go back to.
    // Method: open a window over a saved recording alone, and read the recording it keeps as it
    // closes and where that recording's readings come from.
    let saved = recording_at("files-open-saved-alone", 50.0);
    let opened = saved.clone();
    let window = cx
        .update(|cx| {
            cx.open_window(gpui::WindowOptions::default(), |_, cx| {
                crate::native_workflows::create_dashboard_from_saved("cpu".into(), opened, cx)
            })
        })
        .unwrap();

    let kept = window
        .update(cx, |page, _, _| {
            let state = page.window_state();
            state
                .files
                .map(|chart| (chart.source(), chart.page.recording))
        })
        .unwrap();

    assert_eq!(kept, Some((SourceMode::Recorded, saved)));
}

#[gpui::test]
fn an_opened_recording_older_than_the_range_draws_the_range_that_ends_at_its_newest_reading(
    cx: &mut TestAppContext,
) {
    // Goal: a recording opened a day after it stopped draws the range that ends at its newest
    // reading, as the charts end at the newest reading of any recording, rather than a range
    // that ends at the clock and holds nothing (TASK-224.8 observation 4).
    // Method: append three seconds at 70 degrees from `MORNING` to a recording. Open the CPU
    // page over another recording with the clock a day later, open the first, and read the
    // temperature the readouts give and the newest second the page follows.
    let shown = recording_at("files-open-older-shown", 50.0);
    let opened = recording_at("files-open-older-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 86_400);

    open(&page, &mut context, opened);

    let read = (
        celsius_shown(&page, &context),
        page.read_with(&context, |page, _| page.files_newest_second()),
    );
    assert_eq!(read, (Some(70.0), Some(MORNING + 2)));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_hover_over_an_opened_recording_older_than_the_range_opens_none_of_its_charts_files_again(
    cx: &mut TestAppContext,
) {
    // Goal: a sealed minute file never changes, so a hover over a recording opened long after it
    // stopped opens none of the files its charts already read, as a hover over the live one opens
    // none, rather than read every minute of the range again at each move of the pointer.
    // Method: make a recording of ten sealed minutes, open the CPU page over another recording
    // with the clock a day later, and open the first. Hover one second, then another, and count
    // the files the charts' reader opened for the second hover.
    let shown = recording_at("files-open-hover-shown", 50.0);
    let opened = recording_each_minute_sealed("files-open-hover-opened", 10);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 86_400);
    open(&page, &mut context, opened);
    hover(&page, &mut context, MORNING + 60);
    let read = charts_files_read(&page, &context);

    hover(&page, &mut context, MORNING + 120);

    assert_eq!(charts_files_read(&page, &context), read);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn an_open_keeps_the_count_of_seconds_drawn_since_the_app_started(cx: &mut TestAppContext) {
    // Goal: the seconds drawn, the plots' width and the charts in view belong to the window
    // rather than to the recording it shows, so an open keeps them, and a timed run that counts
    // the seconds the charts drew misses none across it.
    // Method: open the CPU page over one recording and draw it, and read the count of seconds
    // drawn the page reports. Open another recording, and read the count again.
    let shown = recording_at("files-open-count-shown", 50.0);
    let opened = recording_at("files-open-count-opened", 70.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    let drawn_before = seconds_drawn(&page, &context);

    open(&page, &mut context, opened);

    assert_eq!(
        (
            drawn_before > 0,
            seconds_drawn(&page, &context) > drawn_before
        ),
        (true, true)
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn an_opened_recording_still_written_draws_each_second_appended_to_it(cx: &mut TestAppContext) {
    // Goal: a recording opened while its process still writes it is followed as the live one is,
    // its watch waking the page for each second appended, so the page draws the second as it
    // lands (TASK-224.8 observation 4).
    // Method: append three seconds from `MORNING` to a second recording and keep its run open.
    // Open the CPU page over another recording, give it a wake, and tick it, which begins a watch
    // on that recording. Open the second, which ticks the page again. Then append the next second,
    // wait for the wake, run it as the app does, and read the newest second the page follows.
    let shown = recording_at("files-open-written-shown", 50.0);
    let opened = recording_path("files-open-written-opened");
    let mut appender = appender_start(&Recording::open(&opened).unwrap(), [2; 16]);
    for tick in 0..3 {
        append_at(&mut appender, MORNING + tick, tick);
    }
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 10);
    let (signal, signaled) = signal_channel();
    page.update(&mut context, |page, _| page.files_chart_wake_with(signal));
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();
    open(&page, &mut context, opened);

    append_at(&mut appender, MORNING + 3, 3);
    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();

    let newest = page.read_with(&context, |page, _| page.files_newest_second());
    assert_eq!(newest, Some(MORNING + 3));
    appender.close();
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_data_table_open_as_a_recording_opens_gives_the_opened_recording_s_readings(
    cx: &mut TestAppContext,
) {
    // Goal: the Data table sums up the readings of the chart it is open on, so a recording opened
    // while it is open replaces the readings of the recording shown before (TASK-224.8
    // observation 4).
    // Method: append three seconds at 50 degrees to one recording, and 70, 90 and 70 degrees to
    // another. Open the CPU temperature chart's Data table over the first, open the second, and
    // look for each recording's highest reading.
    let shown = recording_at("files-open-table-shown", 50.0);
    let opened = recording_path("files-open-table-opened");
    append_readouts(
        &Recording::open(&opened).unwrap(),
        MORNING,
        [(70.0, 0), (90.0, 0), (70.0, 0)],
    );
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    show_every_chart(&mut context);
    let data = context
        .debug_bounds("chart-data:live-cpu-temperature")
        .unwrap();
    context.simulate_click(data.center(), Modifiers::none());
    context.run_until_parked();

    open(&page, &mut context, opened);

    let highest = ["50 °C", "90 °C"].map(|cell| context.debug_bounds(cell).is_some());
    assert_eq!(highest, [false, true]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_ordinary_picker_reaches_a_week_even_when_the_recording_keeps_a_month(
    cx: &mut TestAppContext,
) {
    // Choose the longest public preset and verify the chart reaches the full week.
    let path = recording_at("files-week-picker", 50.0);
    RetentionPeriod::from_seconds(30 * 86_400)
        .unwrap()
        .write(&Directory::open(&path).unwrap())
        .unwrap();
    let (page, mut context) = window_from_files_on(cx, "cpu", path, MORNING + 3);
    let week = menu_control_bounds(&mut context, "time-range-10080m");
    assert!(context.debug_bounds("time-range-43200m").is_none());

    context.simulate_click(week.center(), Modifiers::none());
    context.run_until_parked();

    assert_eq!(
        page.read_with(&context, |page, _| page.range_custom_minutes()),
        10_080
    );
    close_dashboard_window(&mut context, &page);
}

#[cfg(feature = "automation")]
#[gpui::test]
fn extended_ranges_offer_the_retained_presets_in_the_picker(cx: &mut TestAppContext) {
    // A month of retention enables all four longer choices in the controlled window.
    let path = recording_at("files-long-picker", 50.0);
    RetentionPeriod::from_seconds(30 * 86_400)
        .unwrap()
        .write(&Directory::open(&path).unwrap())
        .unwrap();
    let (page, mut context) = window_from_files_on(cx, "cpu", path, MORNING + 3);
    page.update(&mut context, |page, cx| page.extend_ranges(cx).unwrap());
    context.run_until_parked();
    let six_hours = menu_control_bounds(&mut context, "time-range-360m");
    for selector in ["time-range-1440m", "time-range-10080m", "time-range-43200m"] {
        assert!(context.debug_bounds(selector).is_some());
    }
    context.simulate_click(six_hours.center(), Modifiers::none());
    context.run_until_parked();
    assert_eq!(
        page.read_with(&context, |page, _| page.range_custom_minutes()),
        360
    );
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn extended_ranges_distinguish_repeated_times_and_leave_the_gap_empty(cx: &mut TestAppContext) {
    // Both readings are 02:30 in Madrid on 25 October 2026. A wall clock
    // label alone would merge the two. The intervening minutes have no data.
    use crate::time_range::Navigation;

    let path = recording_path("files-repeated-hour");
    let recording = Recording::open(&path).unwrap();
    let first = 1_792_888_200;
    let second = first + 3600;
    append_readouts(&recording, first, [(50.0, 0)]);
    append_run_readouts(&recording, [2; 16], second, [(70.0, 0)]);
    let (page, mut context) = window_from_files_on(cx, "cpu", path, second + 1);
    page.update(&mut context, |page, cx| {
        page.set_range(crate::time_range::Range::minutes(360), cx);
    });
    context.run_until_parked();
    for (time, value) in [
        (first, Some(50.0)),
        (first + 1800, None),
        (second, Some(70.0)),
    ] {
        page.update(&mut context, |page, cx| {
            page.navigate_range(Navigation::At(time), cx).unwrap();
        });
        context.run_until_parked();
        assert_eq!(celsius_shown(&page, &context), value);
    }
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn extended_ranges_keep_sleep_empty_and_follow_the_latest_tick_after_wake(cx: &mut TestAppContext) {
    // Keep a two-hour sleep empty in a single run. End the last pair on an hour
    // boundary so even the coarsest chart includes the whole span after wake.
    use super::tests::HOUR_SECONDS;
    use crate::time_range::{Navigation, Range};

    let path = recording_path("files-sleep-wake");
    let first = MORNING - 4;
    let before = first + 1;
    let asleep = before + HOUR_SECONDS;
    let wake = before + 2 * HOUR_SECONDS + 1;
    let latest = wake + 1;
    let text = format!(
        "cpus 1 1
         second {first}
         reading cpu_celsius 50
         second {before}
         reading cpu_celsius 51
         wake {wake}
         reading cpu_celsius 70
         second {latest}
         reading cpu_celsius 71"
    );
    assert_eq!(recording_files::stated::write(&text, &path), Ok(4));
    let (page, mut context) = window_from_files_on(cx, "cpu", path, latest + 1);
    show_every_chart(&mut context);

    page.update(&mut context, |page, cx| {
        page.set_range(Range::minutes(360), cx);
    });
    context.run_until_parked();
    assert_eq!(temperatures_drawn(&page, &context), [50.0, 70.0]);
    page.read_with(&context, |page, _| {
        assert_eq!(page.files_point_span(0).unwrap().end, MORNING);
        assert_eq!(page.files_point_span(1).unwrap().end, latest + 1);
    });

    let held = [before, before + 1, asleep, wake - 1, wake].map(|second| {
        page.update(&mut context, |page, cx| {
            page.navigate_range(Navigation::At(second), cx).unwrap();
        });
        context.run_until_parked();
        let shown = page.read_with(&context, |page, _| page.shown_second());
        (shown, celsius_shown(&page, &context))
    });
    assert_eq!(
        held,
        [
            (Some(before), Some(51.0)),
            (Some(before + 1), None),
            (Some(asleep), None),
            (Some(wake - 1), None),
            (Some(wake), Some(70.0)),
        ]
    );

    page.update(&mut context, LiveDashboard::pause);
    context.run_until_parked();

    page.read_with(&context, |page, _| {
        assert!(!page.holds_second());
        assert_eq!(page.shown_second(), Some(latest));
        assert_eq!(page.range_custom_minutes(), 360);
    });
    assert_eq!(celsius_shown(&page, &context), Some(71.0));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn extended_ranges_release_a_held_reading_when_its_minute_expires(cx: &mut TestAppContext) {
    // Advance the retention clock across the first sealed minute without an append.
    let path = recording_path("files-day-expiry");
    let recording = Recording::open(&path).unwrap();
    append_each_minute(&recording, [50.0, 60.0, 70.0]);
    process_started(&recording, MORNING + 4 * 60);
    let boundary = stamp_of(&minute_file(&path, [1; 16], MORNING + 60));
    retention_saved(&path, 86_400, boundary + 86_400 - 60);
    let (page, mut context) = window_from_files_on(cx, "cpu", path.clone(), MORNING + 121);
    page.update(&mut context, |page, cx| {
        page.set_range(crate::time_range::Range::minutes(1440), cx);
    });
    context.run_until_parked();
    hold_second(&page, &mut context, MORNING);
    assert_eq!(celsius_shown(&page, &context), Some(50.0));

    retention_saved(&path, 86_400, boundary + 86_400);
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();
    assert_eq!(celsius_shown(&page, &context), None);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn an_opened_recording_offers_the_ranges_its_own_period_reaches(cx: &mut TestAppContext) {
    // Goal: the range picker over an opened recording offers the ranges the opened recording's
    // own period reaches, not those of the recording the window showed before (TASK-224 AC #4
    // and #10).
    // Method: open a recording that keeps ten minutes in a window whose files keep a day, open
    // the range picker, and look for each quick choice up to an hour.
    let shown = recording_at("files-open-period-shown", 50.0);
    let opened = recording_at("files-open-period-opened", 70.0);
    RetentionPeriod::from_seconds(10 * 60)
        .unwrap()
        .write(&Directory::open(&opened).unwrap())
        .unwrap();
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 3);
    open(&page, &mut context, opened);

    menu_control_bounds(&mut context, "time-range-5m");

    let offered = [
        "time-range-5m",
        "time-range-10m",
        "time-range-15m",
        "time-range-30m",
        "time-range-60m",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(offered, [true, true, false, false, false]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn an_opened_recording_draws_the_minutes_its_own_period_and_clock_keep(cx: &mut TestAppContext) {
    // Goal: an opened recording keeps what its own period keeps by its own clock as saved, not by
    // this Mac's clock, so a recording opened a day after it stopped still draws what it keeps,
    // and a minute its clock has aged past its period draws nothing before retention deletes it
    // (TASK-224 AC #10; docs/recording-format.md, Retention).
    // Method: record one run with a reading at the start of each of three minutes from
    // `MORNING`, at 50, 60 and 70 degrees, and seal its minutes. Save a period of three minutes
    // and a clock three minutes past the stamp of the second minute's file, open the recording in
    // a window whose clock is a day later, and read the temperatures the CPU temperature chart
    // draws.
    let opened = recording_path("files-open-own-clock");
    let recording = Recording::open(&opened).unwrap();
    append_each_minute(&recording, [50.0, 60.0, 70.0]);
    process_started(&recording, MORNING + 4 * 60);
    let second_minute_stamp = stamp_of(&minute_file(&opened, [1; 16], MORNING + 60));
    retention_saved(&opened, 3 * 60, second_minute_stamp + 3 * 60);
    let shown = recording_at("files-open-own-clock-shown", 50.0);
    let (page, mut context) = window_from_files_on(cx, "cpu", shown, MORNING + 86_400);
    show_every_chart(&mut context);

    open(&page, &mut context, opened);

    assert_eq!(temperatures_drawn(&page, &context), [60.0, 70.0]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn returning_from_settings_uses_the_shorter_period_before_a_watch_wake(cx: &mut TestAppContext) {
    // Goal: saving a shorter period cannot return to a stale held temperature.
    // Method: shorten three minutes to two, then return to the same page without ticking.
    let path = recording_at("files-settings-period", 50.0);
    retention_saved(&path, 3 * 60, 2 + 2 * 60);
    let (page, mut context) = window_from_files_on(cx, "cpu", path, MORNING + 3);
    show_every_chart(&mut context);
    hold_second(&page, &mut context, MORNING);
    assert_eq!(celsius_shown(&page, &context), Some(50.0));

    page.update(&mut context, LiveDashboard::open_settings);
    context.run_until_parked();
    let button = context.debug_bounds("retention-decrease").unwrap();
    context.simulate_click(button.center(), Modifiers::none());
    context.run_until_parked();
    assert!(context.debug_bounds("retention:2:Minutes").is_some());
    // Read the first frame's inputs before the watcher or a worker can run.
    let first = page.update(&mut context, |page, cx| {
        page.navigate("cpu", cx);
        let value = page.shown_summary()["cpu_celsius"].as_f64();
        let visible = page.panels.iter().any(|panel| {
            panel.id == "live-cpu-temperature"
                && panel
                    .lines
                    .iter()
                    .any(|line| line.values.contains(&Some(50.0)))
        });
        (value, visible)
    });
    assert_eq!(first, (None, false));
    context.run_until_parked();

    assert_eq!(celsius_shown(&page, &context), None);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_page_follows_a_replacement_with_the_same_minute_name(cx: &mut TestAppContext) {
    // Goal: a repair updates the held reading and the chart without moving the hold.
    // Method: replace only the first sealed minute while the recorder is idle.
    let path = recording_path("files-held-repair");
    let recording = Recording::open(&path).unwrap();
    append_each_minute(&recording, [50.0, 60.0, 70.0]);
    process_started(&recording, MORNING + 4 * 60);
    let original = minute_file(&path, [1; 16], MORNING);
    let repaired = recording_path("files-repaired-minute");
    let replacement = Recording::open(&repaired).unwrap();
    append_each_minute(&replacement, [80.0]);
    process_started(&replacement, MORNING + 4 * 60);
    let minute = minute_file(&repaired, [1; 16], MORNING);
    assert_eq!(minute.file_name(), original.file_name());
    let (page, mut context) = window_from_files_on(cx, "cpu", path, MORNING + 121);
    show_every_chart(&mut context);
    let (signal, signaled) = signal_channel();
    page.update(&mut context, |page, _| page.files_chart_wake_with(signal));
    hold_second(&page, &mut context, MORNING);
    assert_eq!(celsius_shown(&page, &context), Some(50.0));

    std::fs::rename(minute, original).unwrap();
    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();

    assert_eq!(celsius_shown(&page, &context), Some(80.0));
    assert_eq!(temperatures_drawn(&page, &context), [80.0, 60.0, 70.0]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_shorter_period_wakes_a_held_page_without_an_append(cx: &mut TestAppContext) {
    // Goal: a held reading disappears when it expires, even while the recorder is idle.
    // Method: hold an older minute, shorten retention, then service only the file watch.
    let path = recording_path("files-held-period");
    let recording = Recording::open(&path).unwrap();
    append_each_minute(&recording, [50.0, 60.0, 70.0]);
    process_started(&recording, MORNING + 4 * 60);
    let stamp = stamp_of(&minute_file(&path, [1; 16], MORNING + 60));
    retention_saved(&path, 6 * 60, stamp + 3 * 60);
    let (page, mut context) = window_from_files_on(cx, "cpu", path.clone(), MORNING + 121);
    show_every_chart(&mut context);
    let (signal, signaled) = signal_channel();
    page.update(&mut context, |page, _| page.files_chart_wake_with(signal));
    hold_second(&page, &mut context, MORNING);
    assert_eq!(celsius_shown(&page, &context), Some(50.0));

    RetentionPeriod::from_seconds(3 * 60)
        .unwrap()
        .write(&Directory::open(&path).unwrap())
        .unwrap();
    assert_eq!(signaled.recv_timeout(WAIT), Ok(()));
    page.update(&mut context, LiveDashboard::files_chart_wake);
    context.run_until_parked();

    assert_eq!(celsius_shown(&page, &context), None);
    assert_eq!(temperatures_drawn(&page, &context), [60.0, 70.0]);
    close_dashboard_window(&mut context, &page);
}

/// Appends a tick of run 1 at the start of each minute from `MORNING`, as `minute_tick_at` makes
/// it, one for each of `celsius`.
fn append_each_minute<const MINUTES: usize>(recording: &Recording, celsius: [f64; MINUTES]) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();
    for (minute, celsius) in (0..).zip(celsius) {
        minute_tick_at(&mut second, minute);
        second.machine.push(MachineValue {
            series: Series {
                reading: code("cpu_celsius"),
                instance: 0,
            },
            value: celsius.to_bits().cast_signed(),
        });
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// Saves a period of `period_seconds` to the recording at `path`, and a clock at `clock_seconds`.
fn retention_saved(path: &Path, period_seconds: u64, clock_seconds: u64) {
    let root = Directory::open(path).unwrap();
    RetentionPeriod::from_seconds(period_seconds)
        .unwrap()
        .write(&root)
        .unwrap();
    // The earlier appender ran on boot one. A clock restarting from zero is a later boot.
    let now = ClockReading {
        boot: 2,
        continuous_ns: 0,
        wall_ns: clock_seconds * SECOND_NS,
    };
    Clock::started_at(&now).write(&root).unwrap();
}

/// The stamp the name of the minute file `file` carries.
fn stamp_of(file: &Path) -> u64 {
    let directory = file
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let name = file.file_name().unwrap().to_str().unwrap();
    match name_parse(directory, name).unwrap() {
        FileName::Minute { stamp, .. } => stamp,
        _ => unreachable!("the file named is a minute file"),
    }
}

/// A recording of ticks 0 to 2 of run 1 from `MORNING`, each at `celsius` degrees.
fn recording_at(label: &str, celsius: f64) -> PathBuf {
    let path = recording_path(label);
    append_readouts(
        &Recording::open(&path).unwrap(),
        MORNING,
        [(celsius, 0), (celsius, 0), (celsius, 0)],
    );
    path
}

/// The files the reader of the charts of `page` has opened.
fn charts_files_read(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> u64 {
    page.read_with(context, |page, _| {
        let Some(chart) = &page.files_chart else {
            unreachable!("the page draws its charts from the files");
        };
        chart.reader.files_read()
    })
}

/// The count of seconds the charts of `page` drew since the app started, as its report gives it.
fn seconds_drawn(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> u64 {
    page.read_with(context, |page, _| {
        page.files_chart_report()["count"].as_u64().unwrap()
    })
}

/// The temperatures the CPU line of the temperature chart of `page` draws, oldest first.
fn temperatures_drawn(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> Vec<f32> {
    page.read_with(context, |page, _| {
        let chart = page
            .panels
            .iter()
            .find(|panel| panel.id == "live-cpu-temperature")
            .unwrap();
        let line = chart.lines.iter().find(|line| line.name == "CPU").unwrap();
        line.values.iter().flatten().copied().collect()
    })
}

/// The temperature the readouts of `page` give.
fn celsius_shown(page: &Entity<LiveDashboard>, context: &VisualTestContext) -> Option<f64> {
    page.read_with(context, |page, _| {
        page.shown_summary()["cpu_celsius"].as_f64()
    })
}

/// Whether the Computer page in `context` gives the window bar note and the description of the
/// live Mac, then those of a saved recording.
fn computer_labels_shown(context: &mut VisualTestContext) -> [bool; 4] {
    [
        "source-sidebar:Live system information",
        "page-subtitle:Hardware and system information for this Mac.",
        "source-sidebar:Saved system information",
        "page-subtitle:Hardware and system information for the Mac that recorded the readings.",
    ]
    .map(|selector| context.debug_bounds(selector).is_some())
}

/// Opens the recording at `recording` in `page`, as File > Open Recording does once the user
/// picked it, and ticks the page so that it reads and draws.
pub(super) fn open(
    page: &Entity<LiveDashboard>,
    context: &mut VisualTestContext,
    recording: PathBuf,
) {
    page.update(context, |page, cx| {
        page.begin_recording(recording, cx).detach();
    });
    context.run_until_parked();
    page.update(context, LiveDashboard::tick);
    context.run_until_parked();
    page.update(context, |_, cx| cx.notify());
    context.run_until_parked();
}
