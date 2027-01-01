use std::cell::Cell;
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, UNIX_EPOCH};

use gpui::{Entity, TestAppContext, VisualTestContext, WindowOptions};
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Absence, Attribution, NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES, NetworkBytes, NetworkRow,
    PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, Usage,
};
use serde_json::json;

use super::{
    CommandSender, HOLD_UNCHARTED, MEASUREMENTS_OFF, SCROLL_UNMOVED, command_channel, failure,
    install, range_word,
};
use crate::chart_axes::{clock, clock_dated, interval_text};
use crate::live_board_bar::today_or;
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::files_projection::tests::{
    append_every_reading_of_apps, appender_start, cpu_second_at, recording_path, tick_at,
};

#[path = "control_edit_tests.rs"]
mod edit;

/// The process `draw_traffic` appends, as the process search names it.
const WORKER: &str = "00000000000000000000000000000001:501";

macro_rules! measured_command_case {
    ($name:ident, $line:expr) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a measured command sent before profile-resume answers at once that
            // measurements are off, rather than after waiting for an epoch that never begins.
            // Method: open a controlled window, send the command without profile-resume, and
            // read the reply once the window has taken the command.
            let mut harness = ControlHarness::setup(cx);

            let reply = harness.driver.send($line);

            assert_eq!(reply, Some(failure(MEASUREMENTS_OFF)));
            harness.teardown();
        }
    };
}

measured_command_case!(
    profile_cycle_answers_that_measurements_are_off,
    "profile-cycle"
);
measured_command_case!(
    profile_navigate_answers_that_measurements_are_off,
    "profile-navigate power-dashboard"
);
measured_command_case!(
    profile_range_answers_that_measurements_are_off,
    "profile-range 15"
);
measured_command_case!(
    profile_hold_answers_that_measurements_are_off,
    "profile-hold 100"
);
measured_command_case!(
    profile_scroll_answers_that_measurements_are_off,
    "profile-scroll 600 300 400"
);

#[gpui::test]
fn a_move_names_only_the_hover_it_started(cx: &mut TestAppContext) {
    // Put an independent pointer hover in the report first. Match the requested move
    // to its own reading and check a repeat cannot claim either timing.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_readings_to(10_000);
    driver.draw_frame();
    let bounds = crate::charts::plot_bounds(driver.context.debug_bounds("board-cpu-plot").unwrap());
    driver
        .context
        .simulate_mouse_move(bounds.center(), None, gpui::Modifiers::none());
    driver.draw_frame();
    let command = format!(
        "move {} {}",
        f32::from(bounds.right()) - 1.0,
        f32::from(bounds.center().y)
    );

    let moved = driver.send(&command).unwrap();
    driver.draw_frame();
    let repeated = driver.send(&command).unwrap();
    let report = driver.send("hovers").unwrap();

    let moved: serde_json::Value = serde_json::from_str(&moved).unwrap();
    let repeated: serde_json::Value = serde_json::from_str(&repeated).unwrap();
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    let latest = report["result"]["latest"].as_array().unwrap();
    assert_eq!(latest.len(), 2);
    let requested = moved["result"]["hover_id"].as_u64().unwrap();
    assert_ne!(latest[0]["hover_id"], requested);
    assert_eq!(latest[1]["hover_id"], requested);
    assert!(latest[1]["complete_ms"].is_number());
    assert_eq!(
        repeated["result"].get("hover_id"),
        Some(&serde_json::Value::Null)
    );
    harness.teardown();
}

#[gpui::test]
fn a_window_answers_a_command_as_it_arrives(cx: &mut TestAppContext) {
    // Goal: a controlled window takes a command the moment the socket sends it, rather than at
    // a timer it wakes for between commands, so the app's CPU measured through the socket is
    // the app's own.
    // Method: open a controlled window, send `state` without moving the clock, and read the
    // reply.
    let mut harness = ControlHarness::setup(cx);

    let reply = harness.driver.send("state");

    assert!(reply.is_some());
    harness.teardown();
}

#[gpui::test]
fn a_hidden_window_that_follows_macos_draws_no_frame_for_a_command(cx: &mut TestAppContext) {
    // Goal: once profile-resume has the window follow macOS's visibility, a command draws no
    // frame of the window while macOS hides it, since the app draws none then, and a frame would
    // read the page's readings that the app reads only as it shows again. Method: send
    // profile-resume, hide the window as macOS does, send `state`, and count the page's frames.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");
    harness.driver.hide();
    let before = harness.driver.renders();

    harness.driver.send("state");

    assert_eq!(harness.driver.renders(), before);
    harness.teardown();
}

#[gpui::test]
fn a_hidden_window_that_ignores_macos_draws_a_frame_for_a_command(cx: &mut TestAppContext) {
    // Goal: before profile-resume, a controlled window draws a frame for each command whether
    // or not macOS shows it, so a command's hit areas and screenshots follow the page. Method:
    // hide the window as macOS does, send `state`, and count the page's frames.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.hide();
    let before = harness.driver.renders();

    harness.driver.send("state");

    assert_eq!(harness.driver.renders(), before + 1);
    harness.teardown();
}

#[gpui::test]
fn show_times_from_the_show_it_makes(cx: &mut TestAppContext) {
    // Goal: `show` shows the window as Open in the menu bar does, so its epoch begins as
    // it shows the window, before macOS's report of the show, which may come after the frame
    // that read the page's readings, and that report begins no second epoch. Method: send
    // profile-resume, then `show`, and read the epoch count; then report the show as macOS does
    // and read it again.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");
    let view = harness.driver.view.clone();
    let before = epoch_count(&view, &harness.driver.context);

    let reply = harness.driver.send("show");
    let shown = epoch_count(&view, &harness.driver.context);
    view.update(&mut harness.driver.context, |dashboard, cx| {
        dashboard.observe_visibility_callback(true, cx);
    });

    assert_eq!(reply, Some(r#"{"ok":true,"result":null}"#.to_owned()));
    assert_eq!(
        (shown, epoch_count(&view, &harness.driver.context)),
        (before + 1, before + 1)
    );
    harness.teardown();
}

#[gpui::test]
fn show_answers_once_macos_reports_the_window_shown(cx: &mut TestAppContext) {
    // Goal: a `state` sent after `show` reads the window as shown, so `show` answers only once
    // macOS reports the show, which comes after the app asks for it.
    // Method: hide the window, send `show`, look for its reply, then report the show as macOS
    // does and look again.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.hide();
    let reply = harness.driver.send_pending("show");
    let before_report = reply.try_recv();

    harness
        .driver
        .context
        .simulate_visibility_change(gpui::WindowVisibility::Visible);
    harness
        .driver
        .context
        .executor()
        .advance_clock(super::READING_POLL);
    harness.driver.context.run_until_parked();

    assert_eq!(before_report, Err(mpsc::TryRecvError::Empty));
    assert_eq!(
        reply.try_recv(),
        Ok(r#"{"ok":true,"result":null}"#.to_owned())
    );
    harness.teardown();
}

#[gpui::test]
fn a_show_macos_never_reports_answers_that_the_window_did_not_show(cx: &mut TestAppContext) {
    // Goal: a show macOS never reports ends in an error the agent can read, not a wait that
    // outlasts the CLI's.
    // Method: hide the window, send `show`, and let the whole wait pass with no report.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.hide();
    let reply = harness.driver.send_pending("show");

    harness
        .driver
        .context
        .executor()
        .advance_clock(super::READING_POLL * super::READING_POLLS_MAX);
    harness.driver.context.run_until_parked();

    assert_eq!(
        reply.try_recv(),
        Ok(r#"{"ok":false,"error":"macOS did not report the window shown in 5s"}"#.to_owned())
    );
    harness.teardown();
}

#[gpui::test]
fn a_second_show_macos_reports_begins_its_own_epoch(cx: &mut TestAppContext) {
    // Goal: only the report of the app's own show is passed over, so a later show the app did
    // not make is timed from macOS's report of it. Method: send profile-resume, then `show`,
    // report that show, report a second show, then read the epoch count.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");
    let view = harness.driver.view.clone();
    let before = epoch_count(&view, &harness.driver.context);
    harness.driver.send("show");
    view.update(&mut harness.driver.context, |dashboard, cx| {
        dashboard.observe_visibility_callback(true, cx);
    });

    view.update(&mut harness.driver.context, |dashboard, cx| {
        dashboard.observe_visibility_callback(true, cx);
    });

    assert_eq!(epoch_count(&view, &harness.driver.context), before + 2);
    harness.teardown();
}

#[gpui::test]
fn a_show_macos_reports_after_a_hide_begins_its_own_epoch(cx: &mut TestAppContext) {
    // Goal: a show of the app's whose report never came, as when the window was already
    // visible, passes over no report after the window hides, so the next show is timed. Method:
    // send profile-resume, then `show`, report a hide and then a show, then read the epoch count.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");
    let view = harness.driver.view.clone();
    let before = epoch_count(&view, &harness.driver.context);
    harness.driver.send("show");
    view.update(&mut harness.driver.context, |dashboard, cx| {
        dashboard.observe_visibility_callback(false, cx);
    });

    view.update(&mut harness.driver.context, |dashboard, cx| {
        dashboard.observe_visibility_callback(true, cx);
    });

    assert_eq!(epoch_count(&view, &harness.driver.context), before + 2);
    harness.teardown();
}

#[gpui::test]
fn a_show_made_before_profile_resume_passes_over_no_report(cx: &mut TestAppContext) {
    // Goal: a show of the app's that began no epoch, since measurements were off, leaves macOS's
    // report of a show to begin one. Method: send `show` before profile-resume, send
    // profile-resume, report a show, then read the epoch count.
    let mut harness = ControlHarness::setup(cx);
    let view = harness.driver.view.clone();
    harness.driver.send("show");
    harness.driver.send("profile-resume");
    let before = epoch_count(&view, &harness.driver.context);

    view.update(&mut harness.driver.context, |dashboard, cx| {
        dashboard.observe_visibility_callback(true, cx);
    });

    assert_eq!(epoch_count(&view, &harness.driver.context), before + 1);
    harness.teardown();
}

/// The count of measurement epochs `view` began.
fn epoch_count(view: &Entity<LiveDashboard>, context: &VisualTestContext) -> u64 {
    view.read_with(context, |dashboard, _| dashboard.resume_metrics.count())
}

#[gpui::test]
fn a_measured_command_after_profile_resume_waits_for_its_frame(cx: &mut TestAppContext) {
    // Goal: profile-resume lets a measured command through to its epoch, which waits for a
    // frame. Method: send profile-resume, then profile-range, and read the reply once the window
    // has taken the command, before any frame is drawn.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");

    let reply = harness.driver.send("profile-range 15");

    assert_eq!(reply, None);
    harness.teardown();
}

#[gpui::test]
fn a_measured_command_s_epoch_ends_as_its_fresh_frame_finishes_drawing(cx: &mut TestAppContext) {
    // Goal: a measured command times its fresh frame to the end of that frame's drawing, not to
    // the start of a frame after it, which GPUI holds back about 33 ms while the window is not
    // focused. Method: send profile-resume, then profile-range, draw one frame of the window
    // and no frame after it, and read whether the epoch ended with a sample.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");
    let (view, context) = (&harness.driver.view, &harness.driver.context);
    let before = view.read_with(context, |dashboard, _| dashboard.resume_metrics.count());
    assert_eq!(harness.driver.send("profile-range 15"), None);

    harness.driver.draw_frame();

    let (view, context) = (&harness.driver.view, &harness.driver.context);
    let sample = view.read_with(context, |dashboard, _| {
        dashboard.resume_metrics.after(before).unwrap()
    });
    assert!(sample.is_some());
    harness.teardown();
}

#[gpui::test]
fn profile_scroll_survives_the_late_report_of_the_app_s_own_show(cx: &mut TestAppContext) {
    // Delay the visibility callback until after wheel dispatch. Its earlier show
    // must not replace the measurement that belongs to the scroll.
    let mut harness = ControlHarness::scrollable(cx);
    let driver = &mut harness.driver;
    driver.send("show");
    driver.draw_frame();

    driver.context.update(|window, cx| {
        let before = super::profile_scroll(
            &["profile-scroll", "600", "300", "24"],
            &driver.view,
            window,
            cx,
        )
        .unwrap();
        driver
            .view
            .update(cx, |page, cx| page.observe_visibility_callback(true, cx));
        assert_eq!(driver.view.read(cx).resume_metrics.count(), before + 1);
    });
    harness.teardown();
}

#[gpui::test]
fn profile_scroll_refuses_opposite_wheels_that_cancel_before_paint(cx: &mut TestAppContext) {
    // Send an equal and opposite wheel in the same dispatch. No distance will
    // be released and the command must finish without waiting for a timeout.
    let mut harness = ControlHarness::scrollable(cx);
    let driver = &mut harness.driver;
    driver.draw_frame();

    let before = driver.context.update(|window, cx| {
        driver.view.update(cx, |page, _| page.rebuild());
        let before = super::profile_scroll(
            &["profile-scroll", "600", "300", "24"],
            &driver.view,
            window,
            cx,
        )
        .unwrap();
        let opposite = super::scroll_vertical(&["scroll", "600", "300", "-24"]).unwrap();
        window.dispatch_event(opposite, cx);
        before
    });
    driver.draw_frame();

    assert!(driver.view.read_with(&driver.context, |page, _| {
        page.resume_metrics.after(before).is_err()
    }));
    harness.teardown();
}

#[gpui::test]
fn profile_scroll_measures_an_immediate_wheel_to_its_first_frame(cx: &mut TestAppContext) {
    // Goal: a wheel that needs no hold or new readings takes one frame. Method: draw
    // Everything and scroll a short distance with its rows unchanged.
    let mut harness = ControlHarness::scrollable(cx);
    let driver = &mut harness.driver;
    driver.draw_frame();

    let reply = driver.profile_scroll("profile-scroll 600 300 24");

    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["sample"]["frames"], 1);
    harness.teardown();
}

#[gpui::test]
fn profile_scroll_refuses_a_wheel_at_the_bottom(cx: &mut TestAppContext) {
    // Goal: a wheel at the end of the page answers that it moved nothing at the first poll.
    // Method: draw the end of Everything and wheel farther down.
    let mut harness = ControlHarness::scrollable(cx);
    let driver = &mut harness.driver;
    driver
        .view
        .read_with(&driver.context, |page, _| page.list.scroll_to_end());
    driver.draw_frame();

    let reply = driver.profile_scroll("profile-scroll 600 300 24");

    assert_eq!(reply, failure(SCROLL_UNMOVED));
    harness.teardown();
}

#[gpui::test]
fn profile_scroll_refuses_a_scroll_that_moves_no_list(cx: &mut TestAppContext) {
    // Goal: profile-scroll answers at once where its scroll moves nothing, since no frame
    // follows such a scroll and its wait would end in a timeout. Method: send profile-scroll at
    // a point outside the window, where no list scrolls.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");

    let reply = harness.driver.send("profile-scroll 5000 5000 400");

    assert_eq!(reply, Some(failure(SCROLL_UNMOVED)));
    harness.teardown();
}

#[gpui::test]
fn profile_hold_refuses_a_second_past_the_last_second_the_charts_draw(cx: &mut TestAppContext) {
    // Goal: profile-hold times only a second a click on a chart could pick, since a hold past
    // the charts' window is one no person makes. Method: draw the live Mac's readings up to
    // second 10,000, then send profile-hold for the second after it.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");
    harness.driver.draw_readings_to(10_000);

    let reply = harness.driver.send("profile-hold 10001");

    assert_eq!(
        reply,
        Some(failure(
            "second 10001 lies past the charts' last second 10000"
        ))
    );
    harness.teardown();
}

#[gpui::test]
fn profile_hold_refuses_a_page_that_draws_no_charts_of_the_live_mac(cx: &mut TestAppContext) {
    // Goal: profile-hold answers at once where no chart of the live Mac is drawn to click on,
    // rather than timing a selection of a saved second. Method: send profile-hold to a window
    // whose recording holds nothing.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.send("profile-resume");

    let reply = harness.driver.send("profile-hold 100");

    assert_eq!(reply, Some(failure(HOLD_UNCHARTED)));
    harness.teardown();
}

#[gpui::test]
fn range_picks_a_day_as_the_picker_does(cx: &mut TestAppContext) {
    // Ask for the day preset in minutes and check the range shown.
    let mut harness = ControlHarness::setup(cx);

    let reply = harness.driver.send("range 1440");

    assert_eq!(reply, Some(r#"{"ok":true,"result":null}"#.to_owned()));
    let range = harness
        .driver
        .view
        .read_with(&harness.driver.context, |dashboard, _| dashboard.range);
    assert_eq!(range, crate::time_range::Range::minutes(1440));
    harness.teardown();
}

#[gpui::test]
fn page_answers_each_graph_with_the_readings_the_window_shows(cx: &mut TestAppContext) {
    // Goal: the socket answers what a page shows as data, so reading a chart takes no screenshot.
    // Method: record two seconds whose second tick reads CPU 0 busy 10% and CPU 1 busy 20% and no
    // process, send page, and read where Everything stands and its processor graph.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_readings_to(10_000);

    let page = harness.driver.page();

    assert_eq!(page["route"], "everything");
    assert_eq!(page["shown_second"], 10_000);
    let graph = harness.driver.graph("board-cpu");
    assert_eq!(graph["title"], "Processor");
    assert_eq!(graph["reading"], "15% now");
    assert_eq!(
        graph["facts"],
        json!([
            {"label": "Load", "reading": "–"},
            {"label": "Super cores", "reading": "20%"},
            {"label": "Performance cores", "reading": "10%"},
        ])
    );
    harness.teardown();
}

macro_rules! graph_readings_case {
    ($name:ident, $route:expr, $graph:expr, $reading:expr, $lines:expr) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a graph answers the reading beside its title and that of each line at the
            // shown second, so no reading of a page takes the screen to read.
            // Method: record three seconds of every reading, open the dashboard, send page, and
            // read the graph.
            let mut harness = ControlHarness::setup(cx);
            harness.driver.draw_every_reading_to(10_000);
            harness.driver.result(concat!("navigate ", $route));

            let graph = harness.driver.graph($graph);

            assert_eq!(graph["reading"], $reading);
            assert_eq!(graph["lines"], $lines);
            assert_eq!(graph["notice"], json!(null));
            harness.teardown();
        }
    };
}

graph_readings_case!(
    page_answers_a_graph_of_one_reading,
    "everything",
    "board-fans",
    json!("1,201 rpm"),
    json!([])
);
graph_readings_case!(
    page_answers_a_graph_of_two_temperatures,
    "everything",
    "board-temperature",
    json!(null),
    json!([
        {"name": "Processor", "reading": "62°"},
        {"name": "Graphics", "reading": "52°"},
    ])
);
graph_readings_case!(
    page_answers_a_graph_of_the_kinds_of_memory,
    "memory-dashboard",
    "board-memory-kinds",
    json!(null),
    json!([
        {"name": "Apps", "reading": "7.5"},
        {"name": "Locked", "reading": "2.8"},
        {"name": "Compressed", "reading": "1.4"},
        {"name": "Cached", "reading": "–"},
    ])
);
graph_readings_case!(
    page_answers_a_graph_of_states,
    "power-dashboard",
    "board-states",
    json!(null),
    json!([
        {"name": "Memory pressure", "reading": "Critical"},
        {"name": "Heat pressure", "reading": "Trapping"},
        {"name": "Fans", "reading": "Slow"},
        {"name": "Battery", "reading": "Charging"},
    ])
);
graph_readings_case!(
    page_answers_a_graph_by_app,
    "apps-dashboard",
    "board-disk",
    json!("6.4 MB/s"),
    json!([
        {"name": "Alpha", "reading": "12 MB/s"},
        {"name": "Every", "reading": "6.0 MB/s"},
        {"name": "Other apps", "reading": "0 KB/s"},
        {"name": "Rest of the Mac", "reading": "0 KB/s"},
    ])
);

#[gpui::test]
fn holding_the_latest_second_keeps_the_sensors(cx: &mut TestAppContext) {
    // Goal: a selection change that reads identical data keeps every temperature on screen.
    // Method: hold the newest tick on a day of charts with a long list already displayed.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_smc_temperatures();
    driver.result("navigate power-dashboard");
    driver.result("range 1440");
    let before = driver.page()["board"]["sensors"]["sensors"].clone();
    assert_eq!(before.as_array().unwrap().len(), 257);

    driver.result("hold 172799");

    assert_eq!(driver.page()["board"]["sensors"]["sensors"], before);
    harness.teardown();
}

#[gpui::test]
fn a_dashboard_lists_the_sensors_at_the_second_it_shows(cx: &mut TestAppContext) {
    // Goal: the module lists every sensor, says which it could not read, and never shows one
    // second's sensors for another. Method: write a full survey after a partial one and a second
    // without any, then hold each of the three.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_smc_temperatures();
    driver.result("navigate power-dashboard");
    let sensors = |driver: &mut ControlDriver| driver.page()["board"]["sensors"].clone();

    let full = sensors(driver);
    assert_eq!(full["sensors"].as_array().unwrap().len(), 257);
    assert_eq!(
        full["sensors"][0],
        json!({"name": "T256", "reading": "84.0 °C"})
    );

    driver.result("hold 172797");
    let partial = sensors(driver);
    assert_eq!(
        partial["sensors"],
        json!([
            {"name": "TA01", "reading": "54.5 °C"},
            {"name": "0x544200FF", "reading": "–"},
        ])
    );
    let detail = partial["detail"].as_str().unwrap();
    assert!(
        detail.ends_with("1 without a reading, some left out"),
        "{detail}"
    );

    driver.result("hold 172798");
    assert_eq!(
        sensors(driver),
        json!({"detail": "No reading", "sensors": []})
    );
    driver.result("navigate everything");
    assert_eq!(sensors(driver), json!(null));
    harness.teardown();
}

#[gpui::test]
fn this_mac_at_a_held_second_can_differ_from_the_worst_in_its_span(cx: &mut TestAppContext) {
    // Goal: what This Mac says at a held second is that second's own, though a chart over a long
    // range draws the worst of ten.
    // Method: over a day, hold the nominal tick just before a warning, then the tick of it.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_state_changes();
    driver.result("range 1440");
    let pressure = |driver: &mut ControlDriver| {
        let facts = driver.page()["board"]["this_mac"].clone();
        let mut facts = facts.as_array().unwrap().iter();
        let fact = facts
            .find(|fact| fact["name"] == "Memory pressure")
            .unwrap();
        fact["reading"].clone()
    };

    driver.result("hold 172796");
    let before = pressure(driver);
    driver.result("hold 172797");
    let during = pressure(driver);

    assert_eq!((before, during), (json!("normal"), json!("warning")));
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_table_of_apps(cx: &mut TestAppContext) {
    // Goal: the table answers each App with its readings, in the order the window lists them.
    // Method: record three seconds in which Alpha's every reading is twice Every's, open the Disk
    // and network dashboard, send page, and read how the table is sorted and its rows.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate disk-dashboard");

    let table = harness.driver.page()["board"]["apps"].clone();

    assert_eq!(table["lists"], "Apps");
    assert_eq!(table["sorted_by"], "Disk/s");
    let listed: Vec<_> = table["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["name"].clone(),
                row["Memory"].clone(),
                row["Disk/s"].clone(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (json!("Alpha"), json!("4 MB"), json!("10 MB")),
            (json!("Every"), json!("2 MB"), json!("5.0 MB")),
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn page_answers_how_busy_each_kind_of_core_is(cx: &mut TestAppContext) {
    // Goal: the graph of every core answers how busy each kind is at the shown second.
    // Method: record three seconds of twelve Performance CPUs 25% busy and six Super CPUs 70%
    // busy, send page, and read the graph, and what stands beside the rows of each kind.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let cores = harness.driver.graph("board-cores");

    assert_eq!(cores["reading"], "Super 70%, Performance 25%");
    for level in ["board-level:Super:70%", "board-level:Performance:25%"] {
        assert!(
            harness.driver.context.debug_bounds(level).is_some(),
            "{level}"
        );
    }
    harness.teardown();
}

#[gpui::test]
fn a_held_app_keeps_small_memory_readings_distinct_from_zero(cx: &mut TestAppContext) {
    // Hold the middle second, when Alpha's one process has four million bytes of memory, which
    // hundredths of a gigabyte would show as zero.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("hold 9999");

    let table = harness.driver.page()["board"]["apps"].clone();
    assert_eq!(table["rows"][0]["name"], "Alpha");
    assert_eq!(table["rows"][0]["Memory"], "4 MB");
    harness.teardown();
}

#[gpui::test]
fn page_answers_what_this_mac_is_and_reads(cx: &mut TestAppContext) {
    // Goal: This Mac answers each fact with its reading, one it lacks as missing and never as
    // zero, and a dashboard without the module answers none.
    // Method: record three seconds of every reading, whose facts name no chip, and read the
    // module on Everything and then on the Memory dashboard.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let facts = harness.driver.page()["board"]["this_mac"].clone();

    harness.driver.result("navigate memory-dashboard");

    let facts = facts.as_array().unwrap();
    for fact in [
        json!({"name": "Model", "reading": "Mac17,8"}),
        json!({"name": "Chip", "reading": "No reading"}),
        json!({"name": "Swap", "reading": "0.7 of 2.0 GB"}),
        json!({"name": "Battery", "reading": "75%, charging"}),
    ] {
        assert!(facts.contains(&fact), "{fact} is not among {facts:?}");
    }
    assert_eq!(harness.driver.page()["board"]["this_mac"], json!(null));
    harness.teardown();
}

#[gpui::test]
fn chart_answers_every_point_a_chart_draws_across_its_range(cx: &mut TestAppContext) {
    // Goal: one command answers each point a chart draws, with the seconds it stands for and
    // each line's reading there, so the shape of a line is read without the screen.
    // Method: record three seconds whose twelve Performance CPUs are 25% busy and six Super
    // CPUs 70%, 7.2 cores' work of the eighteen, the first of them a run's first tick, which has
    // no rate, and send chart with the processor chart's name.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let chart = harness.driver.result("chart board-cpu");

    assert_eq!(chart["title"], "Processor");
    assert_eq!(
        chart["lines"],
        json!([
            "Alpha",
            "Every",
            "Other apps",
            "Rest of the Mac",
            "Whole Mac"
        ])
    );
    assert_eq!(
        chart["points"],
        json!([
            {
                "first_second": 9_998,
                "last_second": 9_998,
                "readings": ["No reading", "No reading", "No reading", "No reading", "No reading"],
            },
            {
                "first_second": 9_999,
                "last_second": 9_999,
                "readings": ["0.04%", "0.02%", "0%", "40%", "40%"],
            },
            {
                "first_second": 10_000,
                "last_second": 10_000,
                "readings": ["0.07%", "0.03%", "0%", "40%", "40%"],
            },
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn chart_answers_each_cell_of_a_chart_of_states(cx: &mut TestAppContext) {
    // Goal: the chart command answers a chart of states by the state each second shows, as it
    // answers a line chart by its readings.
    // Method: record three seconds whose memory pressure is critical, open Heat and
    // power, send chart with the name of its states, and read the newest three cells of the range.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("navigate power-dashboard");
    let states = ["Critical", "Trapping", "Slow", "Charging"];

    let chart = harness.driver.result("chart board-states");

    assert_eq!(chart["form"], "states");
    let cells = chart["points"].as_array().unwrap();
    assert_eq!(
        cells[cells.len() - 3..],
        [
            json!({"first_second": 9_998, "last_second": 9_998, "readings": states}),
            json!({"first_second": 9_999, "last_second": 9_999, "readings": states}),
            json!({"first_second": 10_000, "last_second": 10_000, "readings": states}),
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn chart_refuses_a_chart_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: asking for a chart the page lacks fails by name, so a misspelt chart is not read
    // as an empty one.
    // Method: record three seconds, stay on Everything, and send chart with a name no chart
    // has.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("chart board-nothing").unwrap();

    assert_eq!(
        reply,
        r#"{"ok":false,"error":"the page shows no chart board-nothing"}"#
    );
    harness.teardown();
}

/// The most minutes the socket's range word takes, the longest a recording keeps.
const RANGE_MINUTES_MAX: u64 = recording_files::retention::RetentionPeriod::SECONDS_MAX / 60;

macro_rules! range_word_cases {
    ($($name:ident: $minutes:expr => $taken:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the socket's range word takes each length from a minute to the longest a
            // recording keeps, as the picker's custom range reaches, and refuses any other.
            // Method: read the range word of one length at an edge of what it takes.
            let minutes = $minutes.to_string();

            let range = range_word(&["range", &minutes]);

            assert_eq!(range.ok(), $taken);
        }
    )*};
}

range_word_cases! {
    range_refuses_no_minutes: 0 => None;
    range_takes_a_minute: 1 => Some(60);
    range_takes_the_longest_a_recording_keeps:
        RANGE_MINUTES_MAX => Some(RANGE_MINUTES_MAX * 60);
    range_refuses_a_minute_past_the_longest_a_recording_keeps: RANGE_MINUTES_MAX + 1 => None;
}

#[gpui::test]
fn the_window_s_wait_for_commands_ends_once_the_socket_lets_go_of_them(cx: &mut TestAppContext) {
    // Goal: the task that waits for the socket's commands wakes and ends once the socket's end of
    // them is gone, rather than sleeping for as long as the window lives.
    // Method: wait for the next command on a task and run it until it sleeps, let go of the
    // socket's end, and run the task again.
    let (commands, receiver) = command_channel();
    let ended = Rc::new(Cell::new(false));
    let task_ended = Rc::clone(&ended);
    cx.spawn(async move |_| {
        task_ended.set(receiver.next().await.is_none());
    })
    .detach();
    cx.run_until_parked();

    drop(commands);
    cx.run_until_parked();

    assert!(ended.get());
}

macro_rules! menu_bar_refusal_cases {
    ($($name:ident: $line:expr, $error:expr;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: menu-bar refuses a request it cannot carry out before it puts the item in
            // the menu bar, and says what it takes.
            // Method: send the request and read the reply.
            let mut harness = ControlHarness::setup(cx);

            let reply = harness.driver.send($line);

            assert_eq!(reply, Some(failure($error)));
            harness.teardown();
        }
    )*};
}

menu_bar_refusal_cases! {
    menu_bar_refuses_a_pick_with_no_title: "menu-bar pick", "menu-bar pick needs an item's title";
    menu_bar_refuses_what_it_does_not_take:
        "menu-bar wave",
        "menu-bar takes click, pick TITLE, choice, choose JSON, color #RRGGBB, capture \
         [dark|light] PATH or popover, not \"wave\"";
    menu_bar_refuses_a_choice_that_is_no_json:
        "menu-bar choose bars",
        "menu-bar choose needs JSON: expected value at line 1 column 2";
    menu_bar_refuses_a_color_it_cannot_read:
        "menu-bar color blue", "menu-bar color needs a color such as #5b9bff";
    menu_bar_refuses_a_picture_with_no_path: "menu-bar capture", "menu-bar capture needs a path";
    menu_bar_refuses_to_drive_a_closed_popover:
        "menu-bar popover move 10 10", "the popover is closed; open it with menu-bar click";
}

#[gpui::test]
fn sort_apps_sorts_the_table_by_a_column(cx: &mut TestAppContext) {
    // Goal: sort-apps sorts the table as a press on the column's heading does, so a second press
    // on the column it is sorted by lists the least first.
    // Method: record three seconds of two Apps, Alpha twice as busy, which Everything lists by CPU
    // with the busiest first, send sort-apps cpu, and read the order.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("sort-apps cpu");

    let table = harness.driver.page()["board"]["apps"].clone();
    assert_eq!(table["sorted_by"], "CPU");
    assert_eq!(table["ascending"], true);
    assert_eq!(table["rows"][0]["name"], "Every");
    assert_eq!(table["rows"][1]["name"], "Alpha");
    harness.teardown();
}

#[gpui::test]
fn sort_apps_refuses_a_page_without_the_table(cx: &mut TestAppContext) {
    // Goal: sort-apps refuses while the page shows no heading to press.
    // Method: open Simple, which has no table, send sort-apps, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate simple");

    let reply = harness.driver.send("sort-apps cpu");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the page shown has no table of Apps"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn search_apps_lists_only_the_apps_its_text_names(cx: &mut TestAppContext) {
    // Goal: search-apps types its text into the table's search field, so it lists only the Apps
    // whose name contains it.
    // Method: record three seconds of Alpha and Every, send search-apps with part of Every's name,
    // and read the search and the Apps.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("search-apps ver");

    let table = harness.driver.page()["board"]["apps"].clone();
    assert_eq!(table["find"], "ver");
    let rows = table["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "Every");
    harness.teardown();
}

#[gpui::test]
fn open_app_refuses_an_app_the_table_does_not_list(cx: &mut TestAppContext) {
    // Goal: open-app refuses a key no row of the table has, since no press reaches such an App.
    // Method: record three seconds of two Apps, send open-app with a key of neither, and read the
    // reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("open-app bundle:00");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the board lists no App bundle:00"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn chart_refuses_a_chart_only_another_dashboard_shows(cx: &mut TestAppContext) {
    // Goal: chart refuses a chart Flightdeck knows and the page does not show, so it answers only
    // what a person at the window can read.
    // Method: record three seconds of every reading, stay on Everything, and send chart with a
    // graph only the Memory dashboard shows.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("chart board-memory-kinds");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the page shows no chart board-memory-kinds"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn table_opens_the_data_table_of_a_chart(cx: &mut TestAppContext) {
    // Goal: table opens a chart's Data table, as a press on the chart's title does, and page then
    // answers it: its chart, its headings and a row for each line, with the second its highest
    // reading was read at.
    // Method: record three seconds of every reading, whose processor reads the same at the last
    // two, so the earlier of them is its highest, send table with the chart's id, and read the
    // table from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("table board-cpu");

    let table = harness.driver.page()["table"].clone();
    assert_eq!(table["chart"], "board-cpu");
    assert_eq!(table["headings"][3], "Highest");
    // The whole is what the rest is read against, so it stands first.
    let whole = &table["rows"][0];
    assert_eq!(whole["cells"][0], "Whole Mac");
    assert_eq!(whole["cells"][3], "40%");
    assert_eq!(table["unit"], json!(null));
    assert_eq!(whole["highest_second"], 9_999);
    assert_eq!(whole["highest_tick"]["second"], 9_999);
    harness.teardown();
}

#[gpui::test]
fn the_data_table_says_zero_for_other_apps_where_every_app_is_drawn(cx: &mut TestAppContext) {
    // Goal: a zero never reads as a missing reading.
    // Method: record two Apps, both drawn by name, and read the row of the others.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("table board-cpu");

    let table = harness.driver.page()["table"].clone();
    let rows = table["rows"].as_array().unwrap();
    let other = rows.iter().find(|row| row["cells"][0] == "Other apps");
    assert_eq!(
        other.unwrap()["cells"],
        json!(["Other apps", "0%", "0%", "0%", ""])
    );
    // Every row is without the same reading, so the table says it once.
    let notes = table["notes"].as_array().unwrap();
    assert!(notes.contains(&json!("1 of the 3 readings is missing.")));
    harness.teardown();
}

#[gpui::test]
fn table_closes_the_open_data_table(cx: &mut TestAppContext) {
    // Goal: table none closes the open Data table, as a press on its Close button does.
    // Method: record three seconds of every reading, open the processor chart's
    // Data table,
    // send table none, and read from page that no table is open.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("table board-cpu");

    harness.driver.result("table none");

    assert_eq!(harness.driver.page()["table"], json!(null));
    harness.teardown();
}

#[gpui::test]
fn hold_highest_holds_the_highest_reading_of_a_row_of_the_data_table(cx: &mut TestAppContext) {
    // Goal: hold-highest holds the second a row's highest reading was read at and closes the
    // table, as a press on the time in the row does.
    // Method: record three seconds of every reading, open the processor chart's
    // Data table,
    // send hold-highest with the name of its last row, and read the held second and the table
    // from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("table board-cpu");
    let name = harness.driver.page()["table"]["rows"][4]["cells"][0].clone();

    harness
        .driver
        .result(&format!("hold-highest {}", name.as_str().unwrap()));

    let page = harness.driver.page();
    assert_eq!(page["held_second"], 9_999);
    assert_eq!(page["table"], json!(null));
    harness.teardown();
}

#[gpui::test]
fn hold_highest_refuses_while_no_data_table_is_open(cx: &mut TestAppContext) {
    // Goal: hold-highest refuses while the page shows no Data table, and says how to open one.
    // Method: record three seconds of every reading, send hold-highest, and read the
    // reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("hold-highest Total");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"no Data table is open; open one with table PANEL_ID"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn settings_opens_settings_and_page_answers_what_it_shows(cx: &mut TestAppContext) {
    // Goal: settings opens Settings, as a press on its button in the bar does, and page then
    // answers each setting the page shows, which it leaves null while Settings is closed.
    // Method: open a window over a recording that keeps the default period, read that page
    // answers no settings, send settings, and read the settings from page.
    let mut harness = ControlHarness::setup(cx);
    let closed = harness.driver.page()["settings"].clone();

    harness.driver.result("settings");

    let settings = harness.driver.page()["settings"].clone();
    assert_eq!(closed, json!(null));
    assert_eq!(
        settings["retention"],
        json!({
            "period": "1 day",
            "amount": 1,
            "unit": "Days",
            "changeable": true,
            "says": "Older readings are deleted, and cannot be brought back.",
            "question": null,
            "notice": null,
            "cleanup": null,
        })
    );
    assert_eq!(
        settings["version"],
        crate::live_settings::version(),
        "{settings}"
    );
    assert!(
        settings["space"]
            .as_str()
            .is_some_and(|space| space.ends_with(" KB") || space.ends_with(" MB")),
        "{settings}"
    );
    harness.teardown();
}

#[gpui::test]
fn state_reports_the_plot_edges_and_value_limits(cx: &mut TestAppContext) {
    // Read the seconds the charts of a minute show, and the axis of the graphics chart over its
    // highest reading, which is 12.5%.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("range 1");

    let state = harness.driver.result("state");

    let plots = &state["plots"];
    assert_eq!(
        plots["charts"]["board-graphics"]["limits"],
        json!([0.0, 20.0])
    );
    let point = plots["charts"]["board-graphics"]["point_seconds"].to_string();
    let edge = &plots["edges"][&point];
    assert_eq!(edge["left"], json!(9_941.0));
    assert_eq!(edge["right"], json!(10_001.0));
    harness.teardown();
}

#[gpui::test]
fn reduced_motion_leaves_the_readings_available(cx: &mut TestAppContext) {
    // Compare the same chart with animation suppressed and with the system preference restored.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let chart = harness.driver.result("chart board-cpu");

    harness.driver.result("reduce-motion on");

    let state = harness.driver.result("state");
    assert_eq!(state["reduce_motion"], true);
    let edges = state["plots"]["edges"].as_object().unwrap();
    assert!(!edges.is_empty());
    assert!(edges.values().all(|edge| edge["glides"] == false));
    assert_eq!(harness.driver.result("chart board-cpu"), chart);
    harness.driver.result("reduce-motion off");
    harness.teardown();
}

#[gpui::test]
fn retention_keeps_readings_for_longer(cx: &mut TestAppContext) {
    // Goal: retention more adds one to the period's amount and saves it to the recording, as a
    // press on the control after the amount does, and the page says what a day more keeps.
    // Method: open Settings over a recording that keeps the default period of a day, send
    // retention more, leave Settings and open it again, which reads the period the recording
    // holds, and read the period from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");

    harness.driver.result("retention more");

    harness.driver.result("navigate everything");
    harness.driver.result("settings");
    let retention = harness.driver.page()["settings"]["retention"].clone();
    assert_eq!(retention["period"], "2 days");
    assert_eq!(retention["amount"], 2);
    let says = retention["says"].as_str().unwrap();
    assert!(
        says.starts_with("Every second for a day, then ten-second averages and peaks."),
        "{says}"
    );
    harness.teardown();
}

#[gpui::test]
fn retention_keeps_readings_for_less(cx: &mut TestAppContext) {
    // Goal: retention less takes one from the period's amount, as a press on the control before
    // the amount does, and retention delete answers what the page then asks.
    // Method: open Settings, lengthen the default period of a day to two, send retention less,
    // and read the period and the question from page, before retention delete and after it.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");
    harness.driver.result("retention more");

    harness.driver.result("retention less");
    let asked = harness.driver.page()["settings"]["retention"].clone();
    harness.driver.result("retention delete");

    let answered = harness.driver.page()["settings"]["retention"].clone();
    assert_eq!(asked["period"], "1 day");
    assert_eq!(
        asked["question"],
        "This deletes every reading older than 1 day."
    );
    assert_eq!(answered["period"], "1 day");
    assert_eq!(answered["question"], json!(null));
    harness.teardown();
}

#[gpui::test]
fn retention_answers_only_a_question_the_page_asks(cx: &mut TestAppContext) {
    // Goal: an answer never lands on a question the user has not seen.
    // Method: open Settings, which asks nothing, send retention delete, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");

    let reply = harness.driver.send("retention delete");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"Settings asks nothing that delete answers"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn retention_states_the_period_in_a_unit(cx: &mut TestAppContext) {
    // Goal: retention with a unit states the same period in that unit, as a press on the unit's
    // control does.
    // Method: open Settings over a recording that keeps the default period of a day, send
    // retention hours, and read the period from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");

    harness.driver.result("retention hours");

    assert_eq!(
        harness.driver.page()["settings"]["retention"],
        json!({
            "period": "24 hours",
            "amount": 24,
            "unit": "Hours",
            "changeable": true,
            "says": "Older readings are deleted, and cannot be brought back.",
            "question": null,
            "notice": null,
            "cleanup": null,
        })
    );
    harness.teardown();
}

#[gpui::test]
fn updates_sets_how_often_the_window_updates(cx: &mut TestAppContext) {
    // Goal: a check sets the rate, and one with a rate no control offers fails there.
    // Method: ask for a rate, then for one there is not, and read what the page kept.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");

    harness.driver.result("updates 4");
    let refused = harness.driver.send("updates 3");

    let says = "{\"ok\":false,\"error\":\"updates takes 1, 2 or 4, not 3\"}";
    assert_eq!(refused.as_deref(), Some(says));
    assert_eq!(harness.driver.page()["updates"]["per_second"], 4);
    harness.teardown();
}

#[gpui::test]
fn retention_refuses_a_press_the_page_has_no_control_for(cx: &mut TestAppContext) {
    // Goal: retention refuses a word that names none of the period's controls, and names them.
    // Method: open Settings, send retention weeks, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");

    let reply = harness.driver.send("retention weeks");

    assert_eq!(
        reply.as_deref(),
        Some(
            "{\"ok\":false,\"error\":\"retention takes less, more, minutes, hours, days, \
             delete or keep, not weeks\"}"
        )
    );
    harness.teardown();
}

#[gpui::test]
fn retention_refuses_while_settings_is_closed(cx: &mut TestAppContext) {
    // Goal: retention refuses while the window shows a page other than Settings, and leaves the
    // recording's period as it was.
    // Method: open a window on Everything, send retention more, read the reply, then open
    // Settings and read the period from page.
    let mut harness = ControlHarness::setup(cx);

    let reply = harness.driver.send("retention more");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"Settings is closed; open it with settings"}"#)
    );
    harness.driver.result("settings");
    assert_eq!(
        harness.driver.page()["settings"]["retention"]["period"],
        "1 day"
    );
    harness.teardown();
}

#[gpui::test]
fn retention_refuses_the_period_of_an_opened_recording(cx: &mut TestAppContext) {
    // Goal: retention refuses while the window shows a recording the user opened, whose period
    // Settings shows and gives no control to change.
    // Method: open another recording in the window, open Settings, send retention more, and
    // read the reply and the period from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.open_recording("control-opened-retention");
    harness.driver.result("settings");

    let reply = harness.driver.send("retention more");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"Settings changes nothing in a recording Flightdeck opened"}"#)
    );
    assert_eq!(
        harness.driver.page()["settings"]["retention"],
        json!({
            "period": "1 day",
            "amount": 1,
            "unit": "Days",
            "changeable": false,
            "says": "The opened recording's own setting, which Flightdeck never changes.",
            "question": null,
            "notice": null,
            "cleanup": null,
        })
    );
    harness.teardown();
}

#[gpui::test]
fn hover_shows_the_readings_of_a_second_of_a_chart(cx: &mut TestAppContext) {
    // Goal: hover shows the readings of a second on every chart, as the pointer over that second
    // of the chart does, without holding it.
    // Method: record three seconds of every reading, whose processor chart has no reading at the
    // first, send hover with the chart's id and the first second, and read the second and the
    // chart's reading from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("hover board-cpu 9998");

    let page = harness.driver.page();
    assert_eq!(page["hover_second"], 9_998);
    assert_eq!(page["held_second"], json!(null));
    assert_eq!(harness.driver.graph("board-cpu")["reading"], "No reading");
    harness.teardown();
}

#[gpui::test]
fn the_hover_card_puts_first_the_app_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: the first line of the hover card says what the user points at.
    // Method: record two Apps that use next to nothing under 7.2 cores no App used, hover the
    // processor chart in the middle of that layer, then above the stack.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("range 1");
    driver.draw_frame();

    driver.result("hover board-cpu 10000 5");
    let low = driver.page()["hover_card"].clone();
    driver.result("hover board-cpu 10000 99");
    let high = driver.page()["hover_card"].clone();
    assert_eq!(driver.page()["hover_card_unit"], json!(null));

    let [whole, others, unnamed] = ["Whole Mac 40%", "Other apps 0.10%", "Rest of the Mac 40%"];
    assert_eq!(low, json!([unnamed, whole, others]));
    assert_eq!(high, json!([whole, others, unnamed]));
    harness.teardown();
}

#[gpui::test]
fn the_page_reports_the_highest_reading_the_hover_card_names(cx: &mut TestAppContext) {
    // Goal: a command reads the line of the hover card that names a point's highest reading.
    // Method: record three seconds of every reading, show the hour they end, whose points stand
    // for many seconds, and hover the processor chart.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("range 60");
    driver.draw_frame();

    driver.result("hover board-cpu 9999");

    let highest = driver.page()["hover_highest"].clone();
    let time = clock(9_999, true);
    assert_eq!(highest, format!("Whole Mac reached 40% at {time}"));
    harness.teardown();
}

#[gpui::test]
fn hover_reaches_a_chart_of_states(cx: &mut TestAppContext) {
    // Goal: a chart of states takes a hover as a chart of lines does.
    // Method: record three seconds of every reading, open Heat and power, and hover its states.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("navigate power-dashboard");
    driver.draw_frame();

    driver.result("hover board-states 9999");

    assert_eq!(driver.page()["hover_second"], 9_999);
    harness.teardown();
}

#[gpui::test]
fn hover_uses_the_axis_drawn_before_the_latest_read(cx: &mut TestAppContext) {
    // Let Live advance between drawing a frame and moving the pointer over it.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.draw_frame();
    let recording = Recording::open(&driver.recording).unwrap();
    append_every_reading_of_apps(&recording, [2; 16], 10_001, 2);
    driver.clock_second.set(10_004);

    driver.context.update(|window, cx| {
        driver.view.update(cx, |page, cx| {
            let before = page.view_window().unwrap();
            page.files_chart_hidden();
            page.prepare_show(cx);
            assert_eq!(page.view_window().unwrap().first, before.first + 3);
        });
        let unseen =
            super::actions::execute(&["hover", "board-cpu", "10003"], &driver.view, window, cx);
        assert_eq!(
            unseen.unwrap_err(),
            "the chart board-cpu does not show second 10003"
        );
        super::actions::execute(&["hover", "board-cpu", "9999"], &driver.view, window, cx).unwrap();
        assert_eq!(driver.view.read(cx).reading_target().unwrap().second, 9_999);
    });
    harness.teardown();
}

#[gpui::test]
fn hover_leaves_the_chart(cx: &mut TestAppContext) {
    // Goal: hover none ends the hover, as the pointer leaving the chart does, so the page shows
    // the newest second's readings again.
    // Method: record three seconds of every reading, hover the processor chart's first second,
    // send hover none, and read the second and the chart's reading from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("hover board-cpu 9998");

    harness.driver.result("hover none");

    assert_eq!(harness.driver.page()["hover_second"], json!(null));
    let graph = harness.driver.graph("board-cpu");
    assert_eq!(graph["reading"], "40% now");
    harness.teardown();
}

#[gpui::test]
fn hover_refuses_a_second_the_chart_does_not_show(cx: &mut TestAppContext) {
    // Goal: hover refuses a second outside the range the charts show, and names that range.
    // Method: record three seconds of every reading, whose charts show the fifteen
    // minutes up to second 10,000, send hover with a later second, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("hover board-cpu 10001");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the charts show seconds 9101 to 10000, not 10001"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn hover_refuses_a_chart_below_what_the_window_shows(cx: &mut TestAppContext) {
    // Goal: hover refuses a chart below what the window shows, since the pointer reaches no plot
    // there, and says how to reach it.
    // Method: record three seconds of every reading, make the window too short for the last graphs
    // of Everything, send hover with one of them, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness
        .driver
        .context
        .simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(400.0)));

    let reply = harness.driver.send("hover board-swap 9999");

    assert_eq!(
        reply.as_deref(),
        Some(
            r#"{"ok":false,"error":"the window does not draw the chart board-swap; scroll to it"}"#
        )
    );
    harness.teardown();
}

#[gpui::test]
fn hover_reaches_a_chart_scrolled_into_view(cx: &mut TestAppContext) {
    // Goal: hover reaches a chart once the page is scrolled to it.
    // Method: record three seconds of every reading, make the window too short for the last graphs
    // of Everything, scroll down to them, send hover with one, and read the hovered second.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness
        .driver
        .context
        .simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(400.0)));
    harness.driver.result("scroll 600 300 800");

    harness.driver.result("hover board-swap 9999");

    assert_eq!(harness.driver.page()["hover_second"], 9_999);
    harness.teardown();
}

#[gpui::test]
fn hover_refuses_a_chart_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: hover refuses a chart the page does not show.
    // Method: record three seconds of every reading, stay on Everything, send hover with the id
    // of a graph of the Memory dashboard, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("hover board-memory-kinds 9999");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the page shows no chart board-memory-kinds"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn hold_holds_a_second_on_every_page(cx: &mut TestAppContext) {
    // Goal: hold holds a second, as a click on that second of a chart does, so every page shows
    // its readings until the latest reading lets go.
    // Method: record three seconds of every reading, whose processor chart has no reading at the
    // first, send hold with the first second, open Heat and power, and read the held second and
    // the processor chart's reading from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("hold 9998");

    harness.driver.result("navigate power-dashboard");
    assert_eq!(harness.driver.page()["held_second"], 9_998);
    assert_eq!(harness.driver.graph("board-cpu")["reading"], "No reading");
    harness.teardown();
}

#[gpui::test]
fn hold_refuses_a_second_the_charts_do_not_show(cx: &mut TestAppContext) {
    // Goal: hold refuses a second outside the range the charts show, which no click reaches.
    // Method: record three seconds of every reading, whose charts show the fifteen minutes up
    // to second 10,000, send hold with an earlier second, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("hold 9100");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the charts show seconds 9101 to 10000, not 9100"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn drag_range_shows_the_stretch_dragged_over_a_chart(cx: &mut TestAppContext) {
    // Goal: drag-range shows the seconds between two seconds of a chart, as a drag from one to
    // the other over the chart does.
    // Method: record three seconds of every reading, send drag-range with the processor chart's
    // id and two seconds a hundred apart, and read the range's seconds from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("drag-range board-cpu 9800 9900");

    let page = harness.driver.page();
    assert_eq!(page["first_second"], 9_800);
    assert_eq!(page["last_second"], 9_900);
    harness.teardown();
}

#[gpui::test]
fn a_drag_half_done_marks_its_stretch_on_every_graph_wherever_the_pointer_goes(
    cx: &mut TestAppContext,
) {
    // Goal: while the user picks a stretch, every graph marks it, the card says its times and
    // length, no graph shows the second under the pointer, and leaving the graph's edge or crossing
    // into another one goes on with the drag.
    // Method: hold a drag over the processor's graph at a seventh of a second a point, move it
    // under the window's edge and over the memory's, read what the page says, and let it go.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.draw_frame();
    let plot = driver.context.debug_bounds("board-cpu-plot").unwrap();
    let memory = driver.context.debug_bounds("board-memory-plot").unwrap();
    let (from, y) = (f32::from(plot.center().x), f32::from(plot.center().y));

    driver.result(&format!("drag {from} {y} {} {y} hold", from + 60.0));
    let near = driver.page()["selecting"].clone();
    let below = f32::from(memory.center().y);
    driver.result(&format!("drag-on {} {below}", from + 120.0));
    let far = driver.page();
    let marked = ["chart-band:board-cpu", "chart-band:board-memory"]
        .map(|band| driver.context.debug_bounds(band).is_some());
    driver.result("drag-on 2 2");
    let edge = driver.page()["selecting"].clone();
    driver.result("release 2 2");
    let picked = driver.page();

    assert!(near[0].is_string());
    assert_ne!(near, far["selecting"]);
    let length = far["selecting"][1].as_str().unwrap();
    assert_eq!(length, "2 min 16 s");
    assert_ne!(far["selecting"], edge);
    assert!(far["hover_second"].is_null());
    assert_eq!(marked, [true, true]);
    assert!(picked["selecting"].is_null());
    assert_ne!(picked["last_second"], far["last_second"]);
    harness.teardown();
}

#[gpui::test]
fn a_drag_goes_no_further_with_a_word_it_does_not_know(cx: &mut TestAppContext) {
    // Goal: a drag misspelled never leaves the button down. Method: send one with another word.
    let mut harness = ControlHarness::setup(cx);

    let reply = harness.driver.send("drag 1 1 2 2 held");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"drag takes hold after its points, not held"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn a_drag_over_a_time_says_what_the_page_drew_under_it(cx: &mut TestAppContext) {
    // Goal: a check can tell how a page keeps up with a hand, whose moves wait for no frame, where
    // every other command waits for the frame it changed.
    // Method: hold the range on the strip, move it over 80 milliseconds, look for the reply
    // halfway, and read what the reply says and where the charts stand at the end.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    {
        let recording = Recording::open(&driver.recording).unwrap();
        append_every_reading_of_apps(&recording, [3; 16], 170_998, 2);
    }
    driver.draw_every_reading_to(172_799);
    driver.result("navigate everything");
    driver.result("range 5");
    driver.view.update(&mut driver.context, LiveDashboard::tick);
    driver.context.run_until_parked();
    let page = driver.page();
    let (strip, first) = (&page["strip"], page["first_second"].as_u64());
    let number = |value: &serde_json::Value| value.as_f64().unwrap();
    let (band, shown) = (&strip["band"], &strip["shown"]);
    let x = number(&band["x"]) + number(&band["width"]) - number(&shown["range_width"]) / 2.0;
    let y = number(&band["y"]) + number(&band["height"]) / 2.0;
    driver.result(&format!("drag {x} {y} {} {y} hold", x - 10.0));

    let reply = driver.send_pending(&format!("drag-on {} {y} over 80", x - 50.0));
    let wait = |milliseconds| {
        let executor = driver.context.executor();
        executor.advance_clock(Duration::from_millis(milliseconds));
        driver.context.run_until_parked();
        reply.try_recv()
    };
    let halfway = wait(40);
    let answer = wait(40).unwrap();

    assert_eq!(halfway, Err(mpsc::TryRecvError::Empty));
    let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(answer["result"]["moves"], 10, "{answer}");
    assert!(answer["result"]["frames"].as_u64() >= Some(10), "{answer}");
    assert!(answer["result"]["graphs"].as_u64() > Some(0), "{answer}");
    assert!(
        answer["result"]["graphs_ms_max"].as_u64() >= Some(8),
        "{answer}"
    );
    driver.result(&format!("release {} {y}", x - 50.0));
    assert!(driver.page()["first_second"].as_u64() < first);
    harness.teardown();
}

#[gpui::test]
fn a_drag_over_a_time_takes_a_time_a_hand_would(cx: &mut TestAppContext) {
    // Goal: a drag over no time, or over more than a command may wait for its reply, is refused and
    // moves nothing.
    // Method: send one over none, one a moment too long and one over an hour.
    let mut harness = ControlHarness::setup(cx);

    let replies = ["0", "20001", "3600000"].map(|time| {
        let line = format!("drag-on 1 1 over {time}");
        harness.driver.send(&line).unwrap()
    });

    let refused = r#"{"ok":false,"error":"a drag takes 1 to 20000 milliseconds"}"#;
    assert_eq!(replies, [refused; 3]);
    harness.teardown();
}

#[gpui::test]
fn a_drag_over_a_time_needs_one_that_is_held(cx: &mut TestAppContext) {
    // Goal: a pointer that moves nothing never passes for a page that kept up with a drag.
    // Method: send one with no drag held, and one after the drag held was let go.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.draw_frame();
    let plot = driver.context.debug_bounds("board-cpu-plot").unwrap();
    let (x, y) = (f32::from(plot.center().x), f32::from(plot.center().y));

    let none = driver.send(&format!("drag-on {x} {y} over 80")).unwrap();
    driver.result(&format!("drag {x} {y} {} {y} hold", x + 60.0));
    driver.result(&format!("release {} {y}", x + 60.0));
    let released = driver.send(&format!("drag-on {x} {y} over 80")).unwrap();

    let refused = r#"{"ok":false,"error":"no drag is held; send drag with hold first"}"#;
    assert_eq!([none, released], [refused, refused]);
    harness.teardown();
}

#[gpui::test]
fn edit_holds_still_when_there_is_a_range_to_go_back_to(cx: &mut TestAppContext) {
    // Goal: the button that begins an edit stays under the pointer when a zoom brings Back beside
    // it.
    // Method: read where Edit stands before a drag over a chart and after it.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.draw_frame();
    let before = driver.context.debug_bounds("board-edit").unwrap();
    assert!(driver.context.debug_bounds("board-back").is_none());

    driver.result("drag-range board-cpu 9800 9900");
    driver.draw_frame();

    assert!(driver.context.debug_bounds("board-back").is_some());
    assert_eq!(driver.context.debug_bounds("board-edit"), Some(before));
    harness.teardown();
}

#[gpui::test]
fn drag_range_refuses_a_stretch_too_short_to_show(cx: &mut TestAppContext) {
    // Goal: drag-range refuses a stretch shorter than the shortest range, which a drag over a
    // chart leaves as it was, and says how short a range may be.
    // Method: record three seconds of every reading, send drag-range over four
    // seconds, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("drag-range board-cpu 9800 9803");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"a range shows at least 5 seconds, not 4"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn step_holds_the_second_beside_the_one_shown(cx: &mut TestAppContext) {
    // Goal: step back holds the second before the one the charts show, as a Left arrow on a
    // chart does, and step forward the one after it.
    // Method: record three seconds of every reading, whose processor chart has no reading at the
    // first, send step back twice and step forward once, and read the held second and the
    // chart's reading from page after each.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("step back");
    harness.driver.result("step back");
    let back = harness.driver.page();
    let back_reading = harness.driver.graph("board-cpu")["reading"].clone();
    harness.driver.result("step forward");
    let forward = harness.driver.page();

    assert_eq!(back["held_second"], 9_998);
    assert!(back["hover_second"].is_null());
    assert_eq!(back_reading, "No reading");
    assert_eq!(forward["held_second"], 9_999);
    harness.teardown();
}

#[gpui::test]
fn step_refuses_a_window_that_draws_no_chart(cx: &mut TestAppContext) {
    // Goal: step back refuses while the window draws no chart to step along.
    // Method: record three seconds of every reading, show a dashboard of the table of Apps alone,
    // send step back, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let apps_alone = json!({
        "graphs": [],
        "modules": [{"show": "apps", "column": 0, "row": 0, "columns": 12, "rows": 12}],
    });
    let described = harness.driver.recording.with_extension("json");
    std::fs::write(&described, apps_alone.to_string()).unwrap();
    harness
        .driver
        .result(&format!("dashboard {}", described.display()));

    let reply = harness.driver.send("step back");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the window draws no chart to step along"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn step_refuses_a_word_that_names_no_step(cx: &mut TestAppContext) {
    // Goal: step refuses a word that names no step, and says which words do.
    // Method: record three seconds of every reading, send step with another word, and read the
    // reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("step sideways");

    assert_eq!(
        reply.as_deref(),
        Some("{\"ok\":false,\"error\":\"unknown step \\\"sideways\\\"; use back or forward\"}")
    );
    harness.teardown();
}

#[gpui::test]
fn a_narrow_window_over_a_day_leaves_room_to_resume_live(cx: &mut TestAppContext) {
    // Goal: the way back to the newest second stays in reach however narrow the window is.
    // Method: hold a second of a day in a window at its narrowest, and look for the control.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(179_999);
    driver.result("range 1440");
    driver.result("hold 179998");

    driver
        .context
        .simulate_resize(gpui::size(gpui::px(560.0), gpui::px(600.0)));

    let follow = driver.context.debug_bounds("board-follow").unwrap();
    assert!(follow.right() <= gpui::px(560.0), "{follow:?}");
    harness.teardown();
}

#[gpui::test]
fn a_typed_time_past_the_newest_second_is_still_to_come(cx: &mut TestAppContext) {
    // Goal: a chart of ten-second spans offers no second after the last tick, though its last span
    // ends seven seconds after it.
    // Method: over the last hour, type the second after the last tick, then the oldest one kept.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_802);
    driver.result("range 60");
    driver.type_time(172_803);
    assert_eq!(driver.time_error(), "That time is still to come.");
    assert_eq!(driver.page()["held_second"], json!(null));

    driver.type_time(86_403);

    assert_eq!(driver.page()["held_second"], 86_403);
    harness.teardown();
}

#[gpui::test]
fn a_day_ends_at_the_last_tick_inside_a_partial_minute(cx: &mut TestAppContext) {
    // Goal: a long range follows the newest second itself, not the end of its minute.
    // Method: record a day that ends three seconds into its last minute, and show it all.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_802);

    driver.result("range 1440");

    assert_eq!(driver.page()["last_second"], 172_802);
    assert_eq!(driver.page()["first_second"], 86_403);
    harness.teardown();
}

#[gpui::test]
fn a_range_in_the_past_stays_across_dashboards(cx: &mut TestAppContext) {
    // Goal: another dashboard shows the stretch the user moved to, readings before its last hour
    // included.
    // Method: record a run that ends well before the newest, move six hours back to it, open Heat
    // and power, and read the stretch and the first point of its processor chart.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    {
        let recording = Recording::open(&driver.recording).unwrap();
        append_every_reading_of_apps(&recording, [2; 16], 130_800, 2);
    }
    driver.draw_every_reading_to(172_799);
    driver.result("range 360");
    driver.result("range earlier");
    driver.result("range earlier");
    let moved = driver.page();

    driver.result("navigate power-dashboard");

    let page = driver.page();
    assert_eq!(page["first_second"], 129_600);
    assert_eq!(page["first_second"], moved["first_second"]);
    assert_eq!(page["last_second"], moved["last_second"]);
    let chart = driver.result("chart board-cpu");
    assert_eq!(chart["points"][0]["first_second"], 130_800);
    harness.teardown();
}

#[gpui::test]
fn a_week_request_stops_at_the_recordings_day(cx: &mut TestAppContext) {
    // Ask for a week over files kept for one day.
    // The last tick falls on the final second of a minute.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("range 10080");
    let page = driver.page();
    assert_eq!(page["error"], serde_json::Value::Null);
    assert_eq!(page["range_minutes"], 1440);
    assert_eq!(page["first_second"], 86_400);
    assert_eq!(page["last_second"], 172_799);
    harness.teardown();
}

#[gpui::test]
fn the_list_of_ranges_closes_and_refuses_hidden_or_oversized_input(cx: &mut TestAppContext) {
    // Goal: the list closes by Escape and by a second press, takes no line longer than its field,
    // and stands on no page without it.
    // Method: open the list by its control, send an oversized line, close it each way, then ask
    // for it and for a range over the process search, over Settings and where nothing follows one.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    let trigger = driver.context.debug_bounds("time-range").unwrap().center();
    for dismiss in ["escape", "click"] {
        driver
            .context
            .simulate_click(trigger, gpui::Modifiers::none());
        driver.context.run_until_parked();
        assert!(driver.context.debug_bounds("board-ranges").is_some());
        let long = format!("range input {}", "9".repeat(129));
        assert!(driver.send(&long).unwrap().contains("too long"));
        if dismiss == "escape" {
            driver.result("key escape");
        } else {
            driver
                .context
                .simulate_click(trigger, gpui::Modifiers::none());
        }
        driver.context.run_until_parked();
        assert!(driver.context.debug_bounds("board-ranges").is_none());
    }
    for without in ["process find", "settings", "navigate repeats-dashboard"] {
        driver.result(without);
        for asked in ["range menu", "range 5"] {
            let refused = driver.send(asked).unwrap();
            assert!(refused.contains("no time picker"), "{asked}: {refused}");
        }
    }
    // The last of them is a board, whose range nothing on it follows.
    let page = driver.result("page");
    assert_eq!(page["range_moves"], json!([]));
    harness.teardown();
}

#[gpui::test]
fn the_range_list_says_what_the_typed_words_mean(cx: &mut TestAppContext) {
    // Goal: the reader sees what Return will show before pressing it, and never a mark on a range
    // the words do not name.
    // Method: open the list, type words that name a range of their own, one the list has, the
    // start of one it has and nothing, and read its rows after each.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("range menu");
    let mut typed = |words: &str| {
        driver.result(&format!("range input {words}"));
        driver.result("range menu")
    };

    let times = format!("{} – now", crate::chart_axes::clock(172_800 - 7_200, false));
    let own = typed("2h");
    assert_eq!(own["choices"][0][0], "Last 2 hours");
    let own_times = own["choices"][0][1].as_str().unwrap();
    assert!(own_times.ends_with(&times), "{own_times}");
    assert_eq!(own["chosen"], 0);

    let known = typed("5m");
    assert_eq!(known["choices"], json!([["Last 5 minutes", "5m"]]));
    let begun = typed("30");
    assert_eq!(begun["choices"], json!([["Last 30 minutes", "30m"]]));
    assert!(begun["hint"].is_null());
    let nothing = typed("soonish");
    assert_eq!(nothing["choices"], json!([]));
    assert!(nothing["hint"].as_str().unwrap().starts_with("Try 2h"));
    assert!(nothing["error"].is_null());
    harness.teardown();
}

#[gpui::test]
fn the_list_names_the_days_a_recording_holds(cx: &mut TestAppContext) {
    // Goal: a recording kept for days is looked at by the day without typing a range.
    // Method: keep readings for five days, four of which the recording holds, and open the list.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.result("settings");
    for _ in 0..4 {
        driver.result("retention more");
    }
    driver.result("navigate everything");
    let earlier = Recording::open(&driver.recording).unwrap();
    append_every_reading_of_apps(&earlier, [2; 16], 172_797, 2);
    drop(earlier);
    driver.draw_every_reading_to(172_799 + 4 * 86_400);

    let choices = driver.result("range menu")["choices"].clone();

    let choices = choices.as_array().unwrap();
    assert_eq!(
        choices[6..],
        [
            json!(["Last 12 hours", "12h"]),
            json!(["Last day", "1d"]),
            json!(["Last 3 days", "3d"]),
            json!(["Whole recording", "all"]),
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn the_arrow_keys_choose_a_range_from_the_list(cx: &mut TestAppContext) {
    // Goal: the keyboard alone reaches every range the list names.
    // Method: show five minutes, open the list, move down past it, back over the top to the last
    // row, and take the one above the first again with Return.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("range 5");
    driver.result("key t");
    let chosen = |driver: &mut ControlDriver| {
        let list = driver.result("range menu");
        let chosen = usize::try_from(list["chosen"].as_u64().unwrap()).unwrap();
        list["choices"][chosen][0].as_str().unwrap().to_owned()
    };

    assert_eq!(chosen(driver), "Last 5 minutes");
    driver.result("key down");
    assert_eq!(chosen(driver), "Last 15 minutes");
    for _ in 0..3 {
        driver.result("key up");
    }
    assert_eq!(chosen(driver), "Whole recording");
    driver.result("key down");
    driver.result("key enter");

    assert!(driver.context.debug_bounds("board-ranges").is_none());
    assert_eq!(driver.page()["range"], "Last minute");
    harness.teardown();
}

#[gpui::test]
fn a_refused_time_keeps_the_hold_and_the_field(cx: &mut TestAppContext) {
    // Goal: a time that names no second says so and changes nothing, and the user corrects it in
    // the same field.
    // Method: hold a second, type three wrong times and then a right one, each ended by Return.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.type_time(151_199);
    driver.result("range menu");
    for invalid in [
        "1970-02-31 00:01:02",
        "1970-01-02 24:00:00",
        "1970-01-💤 12:00:00",
    ] {
        driver.result(&format!("range input {invalid}"));
        driver.result("key enter");
        assert!(driver.result("range menu")["error"].is_string());
        assert_eq!(driver.page()["held_second"], 151_199);
    }

    driver.result(&format!("range input {}", clock_words(120_000)));
    driver.result("key enter");

    assert_eq!(driver.page()["held_second"], 120_000);
    assert!(driver.context.debug_bounds("board-ranges").is_none());
    harness.teardown();
}

#[gpui::test]
fn a_typed_time_finds_an_older_app_across_midnight_and_live_returns(cx: &mut TestAppContext) {
    // Goal: a time from yesterday shows what ran then, on every dashboard, until the user goes
    // back to the newest second.
    // Method: record Alpha just before midnight and not six hours later, type its last second,
    // read the table on two dashboards and zoomed in, then follow the newest second again.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    {
        let recording = Recording::open(&driver.recording).unwrap();
        append_every_reading_of_apps(&recording, [2; 16], 172_797, 2);
    }
    driver.draw_every_reading_of_apps_to(194_399, 1);

    driver.type_time(172_799);

    assert_eq!(driver.page()["held_second"], 172_799);
    assert_eq!(driver.page()["board"]["apps"]["rows"][0]["name"], "Alpha");
    driver.result("navigate memory-dashboard");
    assert_eq!(driver.page()["board"]["apps"]["rows"][0]["name"], "Alpha");
    assert_eq!(driver.page()["shown_second"], 172_799);
    driver.result("range narrower");
    let zoomed = driver.page();
    let first = zoomed["first_second"].as_u64().unwrap();
    let last = zoomed["last_second"].as_u64().unwrap();
    assert_eq!(last - first + 1, 450);
    assert!((first..=last).contains(&172_799));
    driver.result("live");
    let latest = driver.page();
    assert_eq!(latest["held_second"], json!(null));
    assert_eq!(latest["shown_second"], 194_399);
    harness.teardown();
}

#[gpui::test]
fn a_range_stops_at_the_oldest_second_kept(cx: &mut TestAppContext) {
    // Goal: no move and no typed time leads before the oldest second the recording keeps.
    // Method: over a recording that keeps a day, move six hours earlier until it leads nowhere,
    // then type the second before the oldest.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("range 360");
    for _ in 0..6 {
        driver.result("range earlier");
    }
    assert_eq!(driver.page()["first_second"], 86_400);
    let refused = driver.send("range earlier").unwrap();
    assert!(refused.contains("earlier leads nowhere"), "{refused}");

    driver.type_time(86_399);

    let error = driver.time_error();
    assert!(error.starts_with("The recording starts at"), "{error}");
    assert_eq!(driver.page()["first_second"], 86_400);
    harness.teardown();
}

#[gpui::test]
fn process_find_lists_the_processes_of_the_range(cx: &mut TestAppContext) {
    // Goal: process find opens the process search, as the last row of the table's processes does,
    // and page answers what the search shows: what it covers, its controls and the processes it
    // lists, in the colors the table gives their Apps, once wait says the search has ended.
    // Method: record three seconds of every reading, whose two Apps run one process each, send
    // process find and wait, and read the search from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let before = harness.driver.page();

    harness.driver.result("process find");
    harness.driver.result("wait");

    let search = harness.driver.page()["process"].clone();
    let seen = format!("{} – {}", clock(9_998, true), clock(10_000, true));
    assert!(before["process"].is_null());
    let apps = before["board"]["apps"]["rows"].as_array().unwrap();
    let colors: Vec<_> = apps.iter().map(|app| &app["color"]).collect();
    assert_eq!(colors, ["#5fa1f3", "#e6b55d"]);
    assert_eq!(search["search"], "");
    assert_eq!(search["controls"], json!(["apps"]));
    assert_eq!(search["caption"], "2 processes, the busiest first");
    assert_eq!(
        search["results"],
        json!([
            {
                "process": "00000000000000000000000000000001:101",
                "name": "alpha",
                "context": "",
                "cpu_time": "20 ms",
                "memory_highest": "6 MB",
                "seen": seen,
                "color": "#5fa1f3",
                "pid": 101,
                "id": 101,
            },
            {
                "process": "00000000000000000000000000000001:100",
                "name": "every",
                "context": "",
                "cpu_time": "10 ms",
                "memory_highest": "3 MB",
                "seen": seen,
                "color": "#e6b55d",
                "pid": 100,
                "id": 100,
            },
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn process_open_shows_the_counters_of_a_listed_process(cx: &mut TestAppContext) {
    // Goal: process open presses Details of the result with the key page answers, so page
    // answers the process's card beside the list it was picked from, and process results closes
    // the card.
    // Method: record three seconds of every reading, whose process 101 runs on with no exit
    // recorded, open the process search, send process open with that process's key, read the
    // card from page, send process results, and read the list.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("process find");

    harness
        .driver
        .result("process open 00000000000000000000000000000001:101");
    let opened = harness.driver.page()["process"].clone();
    harness.driver.result("process results");
    let listed = harness.driver.page()["process"].clone();

    assert_eq!(opened["controls"], json!(["apps", "graphs", "results"]));
    assert_eq!(opened["results"], listed["results"]);
    let today = today_or(10_000);
    assert_eq!(
        opened["detail"],
        json!({
            "notice": null,
            "title": "alpha · PID 101",
            "owner": "/Applications/Alpha.app",
            "identity": "Kernel ID 101 · Boot 00000000000000000000000000000001",
            "total": "Unavailable",
            "total_exact": null,
            "minimum_reason": null,
            "placement": null,
            "rate": "No recorded exit · 0.06% of the processor · 2 measured · 1 unavailable",
            "started_by": "Not known",
            "seen": format!("{} – {}", clock_dated(9_998, today, true), clock(10_000, true)),
            "cpu_time": "20 ms, 10 ms of it in the kernel",
            "on_fastest": "50% of its CPU time",
            "memory_highest": "6 MB",
            "power": "<0.01 W",
            "disk_read": "10 MB",
            "disk_written": "10 MB",
            "status": "Partial coverage · a complete lifetime cannot be placed in this range",
            "memory": null,
            "network": {
                "received": "10 MB", "sent": "10 MB", "within": null,
                "counted": "What macOS counted between this process and everything outside this \
                            Mac.",
                "partial": false, "external": [10_000_000, 10_000_000], "sockets": null,
            },
            "counters": [
                {
                    "label": "User",
                    "lifetime": "Unavailable",
                    "located": "10000000 ns",
                    "unplaced": "Unavailable",
                },
                {
                    "label": "System",
                    "lifetime": "Unavailable",
                    "located": "10000000 ns",
                    "unplaced": "Unavailable",
                },
            ],
        })
    );
    assert!(listed["detail"].is_null());
    assert_eq!(listed["caption"], "2 processes, the busiest first");
    harness.teardown();
}

#[gpui::test]
fn a_click_reaches_a_control_that_shows_under_the_pointer_alone(cx: &mut TestAppContext) {
    // Goal: click presses what the pointer brings up as it arrives, as a hand does, and not what
    // stood there before. press clicks the control it names the same way.
    // Method: record three seconds of every reading, list their processes, and click where Details
    // of one comes up, which opens its card where its row would leave for the graphs.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("process find");
    driver.result("wait");
    let details = driver
        .context
        .debug_bounds("process-details:alpha:101:1:101");
    let place = details.unwrap().center();

    driver.result(&format!(
        "click {} {}",
        f32::from(place.x),
        f32::from(place.y)
    ));

    assert_eq!(
        driver.page()["process"]["detail"]["title"],
        "alpha · PID 101"
    );
    harness.teardown();
}

#[gpui::test]
fn process_follow_leads_from_the_search_to_the_graphs(cx: &mut TestAppContext) {
    // Goal: process follow presses the row of a listed process and process graphs the button on
    // its card, so page answers no search and names the process its graphs draw alone.
    // Method: record three seconds of every reading, follow one process from the list and the
    // other from its card, and follow a key the list does not hold.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);

    driver.result("process find");
    let refused = driver.send("process follow 1:1");
    driver.result("process follow 00000000000000000000000000000001:101");
    let followed = driver.page();
    driver.result("process find");
    driver.result("process open 00000000000000000000000000000001:100");
    driver.result("process graphs");
    let shown = driver.page();

    let refused = refused.unwrap();
    assert!(refused.contains("lists no process 1:1"), "{refused}");
    assert!(followed["process"].is_null());
    assert_eq!(
        followed["board"]["singled"],
        "00000000000000000000000000000001:101"
    );
    assert!(shown["process"].is_null());
    assert_eq!(
        shown["board"]["singled"],
        "00000000000000000000000000000001:100"
    );
    harness.teardown();
}

#[gpui::test]
fn the_search_keeps_the_colors_of_the_apps_while_the_graphs_draw_one_process(
    cx: &mut TestAppContext,
) {
    // Goal: a result has the color its App has in every graph, also while the graphs draw one
    // process alone and every App beside it in gray.
    // Method: record three seconds of every reading, whose two Apps run one process each, list
    // them, follow one of them, and list them again.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    let colors = |driver: &mut ControlDriver| {
        driver.result("process find");
        driver.result("wait");
        let results = driver.page()["process"]["results"].clone();
        [0, 1].map(|place| results[place]["color"].clone())
    };
    driver.page();
    let before = colors(driver);
    driver.result("process follow 00000000000000000000000000000001:101");
    driver.page();

    let followed = colors(driver);

    assert_eq!(before, ["#5fa1f3", "#e6b55d"]);
    assert_eq!(followed, before);
    harness.teardown();
}

#[gpui::test]
fn a_six_hour_replay_selects_the_old_owner_and_keeps_the_copy_separate(cx: &mut TestAppContext) {
    // Find the send peak from the newest tick, where PID 101 is a replacement.
    // Follow the peak to the processes and return to the newest tick after reading each card.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.load_overnight("overnight-transfer");
    let newest = driver.page();
    assert_eq!(newest["shown_second"], 31_600);
    assert!(newest["held_second"].is_null());

    driver.result("range 1440");
    driver.result("table board-network-directions");
    driver.result("hold-highest Out");
    assert_eq!(driver.page()["held_second"], 10_000);
    driver.result("process find");
    let search = driver.page()["process"].clone();

    assert_eq!(search["results"].as_array().unwrap().len(), 5, "{search}");
    for (id, received, sent, written) in [
        (1001, "100 B", "9000 B", "0 B"),
        (1002, "7000 B", "200 B", "0 B"),
        (1003, "600 B", "600 B", "0 B"),
        (1004, "0 B", "0 B", "8192 B"),
        (1005, "11 B", "22 B", "0 B"),
    ] {
        driver.result(&format!(
            "process open 00000000000000000000000000000001:{id}"
        ));
        let transfer = driver.page()["process"]["detail"]["transfer"].clone();
        assert_eq!(transfer["unattributed_received"], received);
        assert_eq!(transfer["unattributed_sent"], sent);
        assert_eq!(transfer["disk_written"], written);
        driver.result("process results");
    }
    driver.result("live");
    let live = driver.page();
    assert!(live["process"].is_null());
    assert!(live["held_second"].is_null());
    assert_eq!(live["shown_second"], newest["shown_second"]);
    harness.teardown();
}

#[gpui::test]
fn two_images_in_one_tick_keep_the_process_card_without_assigning_traffic(cx: &mut TestAppContext) {
    // At the next tick the replacement execs. Check that the two samples
    // neither erase its CPU card nor inherit the prior owner's traffic.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.open_overnight("overnight-exec", 10_001);

    driver.result("process open 00000000000000000000000000000001:1006");
    let detail = driver.page()["process"]["detail"].clone();

    assert_eq!(detail["title"], "Replacement · PID 101");
    assert_eq!(detail["memory"]["resident"], "–");
    assert_eq!(detail["memory"]["footprint"], "–");
    assert_eq!(detail["network"]["received"], "–");
    assert_eq!(detail["network"]["sent"], "–");
    assert!(detail["counters"].is_array());
    assert!(detail.get("transfer").is_none());
    harness.teardown();
}

#[gpui::test]
fn held_descriptors_keep_paths_and_listeners_out_of_process_replies(cx: &mut TestAppContext) {
    // Read both sources after reopening. Reveal a path locally and compare the public reply.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.open_descriptors("held-descriptors");

    driver.result("process open 00000000000000000000000000000001:1001");
    let before = driver.page()["process"].clone();

    let counts = &before["detail"]["descriptors"];
    assert_eq!(counts["files"]["count"], 1);
    assert_eq!(counts["network"]["listeners"], 1);
    assert_eq!(before["detail"]["transfer"]["connections"], 0);
    assert!(!before.to_string().contains("hidden-path"));
    assert!(!before.to_string().contains("192.0.2."));
    let path = "FD 7 · /hidden-path";
    let listener = "FD 8 · TCP 192.0.2.1:443 · Listening";
    driver.view.update(&mut driver.context, |page, _| {
        assert!(!page.descriptor_shown(path));
        assert!(!page.descriptor_shown(listener));
    });

    driver.click_descriptor("Reveal files");
    assert_eq!(driver.page()["process"], before);
    driver.view.update(&mut driver.context, |page, _| {
        assert!(page.descriptor_shown(path));
        assert!(!page.descriptor_shown(listener));
    });
    driver.click_descriptor("Reveal sockets");
    assert_eq!(driver.page()["process"], before);
    driver.view.update(&mut driver.context, |page, _| {
        assert!(!page.descriptor_shown(path));
        assert!(page.descriptor_shown(listener));
    });
    driver.result("process results");
    driver.result("process open 00000000000000000000000000000001:1001");
    assert!(driver.context.debug_bounds("Reveal sockets").is_some());
    harness.teardown();
}

#[gpui::test]
fn a_descriptor_reveal_rechecks_the_grant(cx: &mut TestAppContext) {
    // Revoke between drawing the control and pressing it. Only files must disappear.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let trial = driver.open_descriptors("descriptor-revocation");
    driver.result("process open 00000000000000000000000000000001:1001");
    revoke_files(&trial);

    driver.click_descriptor("Reveal files");

    let counts = &driver.page()["process"]["detail"]["descriptors"];
    assert_eq!(counts["files"], json!({"status":"Denied"}));
    assert_eq!(counts["network"]["listeners"], 1);
    assert!(driver.context.debug_bounds("Hide files").is_none());
    harness.teardown();
}

#[gpui::test]
fn a_reveal_survives_writer_progress_under_the_same_permission(cx: &mut TestAppContext) {
    // Advance the access record between pressing and releasing the button.
    use recording_files::lifecycle::sensitive::descriptors::{Source, Store};
    use recording_files::retention::RetentionPeriod;
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let trial = driver.open_descriptors("descriptor-progress");
    driver.result("process open 00000000000000000000000000000001:1001");
    let position = driver
        .context
        .debug_bounds("Reveal sockets")
        .unwrap()
        .center();
    driver.context.simulate_event(gpui::MouseDownEvent {
        position,
        button: gpui::MouseButton::Left,
        click_count: 1,
        ..Default::default()
    });
    let now = (trial.clock)().unwrap();
    drop(
        Store::open_minutes(
            &trial.root,
            Source::Network,
            2,
            &now,
            RetentionPeriod::DEFAULT,
        )
        .unwrap(),
    );

    driver.context.simulate_event(gpui::MouseUpEvent {
        position,
        button: gpui::MouseButton::Left,
        click_count: 1,
        ..Default::default()
    });
    driver.view.update(&mut driver.context, |page, _| {
        assert!(page.descriptor_shown("FD 8 · TCP 192.0.2.1:443 · Listening"));
    });
    harness.teardown();
}

#[gpui::test]
fn a_reveal_cannot_follow_a_replaced_recording(cx: &mut TestAppContext) {
    // Substitute another authorized recording at the same path after drawing the button.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let trial = driver.open_descriptors("descriptor-original");
    driver.result("process open 00000000000000000000000000000001:1001");
    let old = recording_path("descriptor-moved");
    std::fs::rename(&trial.root, old).unwrap();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&trial.root)
        .unwrap();
    recording_files::overnight::write(&trial.recording, 10_000).unwrap();
    descriptor_archive(&trial.root, 0);

    driver.click_descriptor("Reveal files");

    driver.view.update(&mut driver.context, |page, _| {
        assert!(!page.descriptor_shown("FD 7 · /hidden-path"));
    });
    harness.teardown();
}

#[gpui::test]
fn opening_another_recording_conceals_the_same_held_process(cx: &mut TestAppContext) {
    // Both recordings have identical process identities, run names and timestamps.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.open_descriptors("private-overnight");
    let open = "process open 00000000000000000000000000000001:1001";
    driver.result(open);
    driver.click_descriptor("Reveal files");
    assert!(driver.context.debug_bounds("Hide files").is_some());

    driver.open_overnight("other-overnight", 10_000);
    driver.result(open);

    let process = &driver.page()["process"];
    assert_eq!(process["detail"]["transfer"]["connections"], 0);
    assert!(process["detail"].get("descriptors").is_none());
    assert!(driver.context.debug_bounds("Reveal files").is_none());
    assert!(driver.context.debug_bounds("Hide files").is_none());
    harness.teardown();
}

#[gpui::test]
fn a_denied_descriptor_leaves_both_lists_partial_and_the_known_file_readable(
    cx: &mut TestAppContext,
) {
    // Archive a file and a listener beside one denied lookup. The missing
    // handle could be a local socket. Reveal the file and recheck all public fields.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.open_descriptors_with_denials("partial-descriptors", 1);
    driver.result("process open 00000000000000000000000000000001:1001");
    let expected = json!({
        "files":{"status":"Partial","count":1,"listed":3,"denied":1,
                 "missed":0,"unsupported":0,"truncated":false},
        "network":{"status":"Partial","count":1,"listed":3,"denied":1,
                   "missed":0,"unsupported":0,"truncated":false,"listeners":1}
    });
    assert_eq!(driver.page()["process"]["detail"]["descriptors"], expected);
    driver.click_descriptor("Reveal files");
    assert_eq!(driver.page()["process"]["detail"]["descriptors"], expected);
    driver.view.update(&mut driver.context, |page, _| {
        assert!(page.descriptor_shown("FD 7 · /hidden-path"));
    });
    harness.teardown();
}

fn descriptor_archive(root: &std::path::Path, denied: u32) {
    use recording_files::lifecycle::sensitive::descriptors::minutes::{
        Interval, Observation, Sample,
    };
    use recording_files::lifecycle::sensitive::descriptors::{
        Coverage, Detail, Source, Store, rows,
    };
    use recording_files::retention::ClockReading;
    let held = upload_flow();
    let now = ClockReading {
        boot: held.place.boot,
        continuous_ns: held.end_ns,
        wall_ns: held.place.wall_ns,
    };
    let file = Detail::File {
        path: b"/hidden-path",
        device: 1,
        inode: 2,
    };
    let listener = Detail::Internet {
        local: held.peer,
        peer: None,
        state: Some(1),
        transport: 6,
    };
    for (source, grant, number, detail) in [
        (Source::Files, 1, 7, file),
        (Source::Network, 2, 8, listener),
    ] {
        let mut store = Store::start_minutes(root, source, grant, &now).unwrap();
        let enrollment = store.enroll().unwrap();
        let mut bytes = Vec::with_capacity(1024);
        assert!(rows::append(&mut bytes, 1024, number, detail));
        let processes = [Observation {
            identity: held.identity,
            count: 1,
            coverage: Coverage {
                listed: 2 + denied,
                denied,
                ..Coverage::default()
            },
            rows: &bytes,
        }];
        let tick = Sample {
            place: held.place,
            sampled_ns: held.end_ns,
            interval: Interval {
                first_ns: held.end_ns,
                last_ns: held.end_ns,
            },
            processes: &processes,
        };
        store.save_minute(&enrollment, &now, &[tick]).unwrap();
        store.stop(&now).unwrap();
    }
}

fn revoke_files(trial: &crate::descriptor_trial::Trial) {
    use recording_files::lifecycle::sensitive::descriptors::{Source, Store};
    use recording_files::retention::RetentionPeriod;
    let mut store = Store::open_minutes(
        &trial.root,
        Source::Files,
        1,
        &(trial.clock)().unwrap(),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    store.revoke().unwrap();
}

#[gpui::test]
fn revoked_descriptors_disappear_from_an_already_revealed_card(cx: &mut TestAppContext) {
    // Withdraw access after the click and read the same card again, without a new search.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let trial = driver.open_descriptors("descriptor-revealed");
    driver.result("process open 00000000000000000000000000000001:1001");
    driver.click_descriptor("Reveal files");
    assert!(driver.context.debug_bounds("Hide files").is_some());

    revoke_files(&trial);

    let counts = &driver.page()["process"]["detail"]["descriptors"];
    assert_eq!(counts["files"], json!({"status":"Denied"}));
    assert_eq!(counts["network"]["listeners"], 1);
    driver.view.update(&mut driver.context, |page, _| {
        assert!(!page.descriptor_shown("FD 7 · /hidden-path"));
    });
    harness.teardown();
}

fn upload_flow() -> recording_files::read::incident::flow::Flow {
    use recording_files::read::incident::flow::{Flow, Interface, Transport};
    Flow {
        place: recording_files::read::Place {
            boot: 1,
            run: [7; 16],
            part: 0,
            tick: 2,
            wall_ns: 10_000_000_000_000,
        },
        identity: recording_files::second::ProcessIdentity {
            pid: 101,
            unique_id: 1001,
            pid_version: 1,
            start_awake_ns: 1,
        },
        token: 1,
        start_ns: 1_000_000_000,
        end_ns: 2_000_000_000,
        transport: Transport::Tcp,
        peer: ([192, 0, 2, 1], 443).into(),
        interface: Interface::Other,
        received: 100,
        sent: 8000,
    }
}

#[gpui::test]
fn a_short_connection_contributes_only_to_its_owner_and_reveals_only_locally(
    cx: &mut TestAppContext,
) {
    // At the incident, provide direct measurements for two connections and
    // an unrelated owner. Reveal in the view and compare the command replies.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.open_overnight("overnight-connections", 10_000);
    let upload = upload_flow();
    let brief = recording_files::read::incident::flow::Flow {
        token: 2,
        start_ns: 1_800_000_000,
        end_ns: 1_820_000_000,
        peer: ([192, 0, 2, 2], 443).into(),
        received: 0,
        sent: 500,
        ..upload
    };
    let mut other = upload;
    other.identity.unique_id = 1006;
    other.token = 3;
    driver.view.update(&mut driver.context, |page, cx| {
        page.set_test_flows(Some(vec![upload, brief, other]), cx);
    });
    let open = "process open 00000000000000000000000000000001:1001";
    driver.result(open);
    let before = driver.page()["process"].clone();
    let transfer = &before["detail"]["transfer"];
    assert_eq!(transfer["unattributed_sent"], "500 B");
    assert_eq!(transfer["unattributed_received"], "0 B");
    assert_eq!(
        transfer,
        &json!({
            "unattributed_sent": "500 B", "unattributed_received": "0 B",
            "disk_written": "0 B", "connections": 2,
        })
    );
    assert!(!before.to_string().contains("192.0.2."));
    let interval = "Other interfaces · 200 ms to 180 ms before sample · Received 0 B · Sent 500 B";
    driver.view.update(&mut driver.context, |page, _| {
        assert!(page.connection_shown(1, "Endpoint hidden", interval));
    });
    let reveal = driver.context.debug_bounds("Reveal endpoints").unwrap();

    driver
        .context
        .simulate_click(reveal.center(), gpui::Modifiers::none());
    assert_eq!(driver.page()["process"], before);
    assert!(driver.context.debug_bounds("Hide endpoints").is_some());
    driver.view.update(&mut driver.context, |page, _| {
        assert!(page.connection_shown(1, "TCP 192.0.2.2:443", interval));
    });
    driver.result("process results");
    driver.result(open);
    assert!(driver.context.debug_bounds("Reveal endpoints").is_some());
    harness.teardown();
}

#[gpui::test]
fn withdrawing_endpoint_access_clears_the_reveal_but_keeps_process_totals(cx: &mut TestAppContext) {
    // Reveal the upload locally, withdraw endpoint access and compare every
    // ordinary process reading before and after, including on reselection.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let mut endpoint = driver.open_overnight_endpoint("withdrawal");
    let day = recording_files::retention::RetentionPeriod::DEFAULT;
    let open = "process open 00000000000000000000000000000001:1001";
    driver.result(open);
    let stale_reveal = driver
        .view
        .update(&mut driver.context, |page, _| page.test_reveal_button());
    let reveal = driver.context.debug_bounds("Reveal endpoints").unwrap();
    driver
        .context
        .simulate_click(reveal.center(), gpui::Modifiers::none());
    let revealed = driver.page();
    assert!(!revealed.to_string().contains("192.0.2."));
    assert!(driver.context.debug_bounds("Hide endpoints").is_some());
    let mut expected = revealed["process"]["detail"].clone();
    expected["transfer"]["connections"] = json!(0);
    expected["transfer"]["unattributed_sent"] = json!("9000 B");
    expected["transfer"]["unattributed_received"] = json!("100 B");

    endpoint.revoke().unwrap();
    assert!(endpoint.read(21_600, day).unwrap().is_none());
    driver.view.update(&mut driver.context, |page, cx| {
        page.set_test_flows(None, cx);
    });

    assert_eq!(driver.page()["process"]["detail"], expected);
    assert!(driver.context.debug_bounds("Hide endpoints").is_none());
    assert!(driver.context.debug_bounds("Reveal endpoints").is_none());
    driver.result("process results");
    driver.result(open);
    assert_eq!(driver.page()["process"]["detail"], expected);
    driver.result("process results");
    let mut fresh = upload_flow();
    fresh.peer = ([192, 0, 2, 9], 9999).into();
    driver.view.update(&mut driver.context, |page, cx| {
        page.set_test_flows(Some(vec![fresh]), cx);
    });
    driver.result(open);
    driver.view.update(&mut driver.context, stale_reveal);
    assert!(driver.context.debug_bounds("Reveal endpoints").is_some());
    harness.teardown();
}

#[gpui::test]
fn endpoint_expiry_cancels_the_held_reveal_and_its_buttons(cx: &mut TestAppContext) {
    // At twelve hours the held page loses its reveal and a delayed click
    // cannot recover the expired observation.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let mut endpoint = driver.open_overnight_endpoint("expiry");
    let day = recording_files::retention::RetentionPeriod::DEFAULT;
    let open = "process open 00000000000000000000000000000001:1001";
    driver.result(open);
    assert!(endpoint.read(43_199, day).unwrap().is_some());
    let reveal = driver
        .view
        .update(&mut driver.context, |page, _| page.test_reveal_button());
    driver.view.update(&mut driver.context, &reveal);
    assert!(driver.context.debug_bounds("Hide endpoints").is_some());

    driver.view.update(&mut driver.context, |page, cx| {
        if endpoint.read(43_200, day).unwrap().is_none() {
            page.set_test_flows(None, cx);
        }
    });
    driver.view.update(&mut driver.context, reveal);

    assert_eq!(
        driver.page()["process"]["detail"]["transfer"]["connections"],
        0
    );
    assert!(driver.context.debug_bounds("Hide endpoints").is_none());
    driver.result("process results");
    driver.result(open);
    assert_eq!(
        driver.page()["process"]["detail"]["transfer"]["connections"],
        0
    );
    harness.teardown();
}

#[gpui::test]
fn an_endpoint_reply_waiting_for_delivery_cannot_cross_a_same_tick_regrant(
    cx: &mut TestAppContext,
) {
    // Run the background reader alone, then replace the grant before the
    // foreground receives the report for the same process and held sample.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.open_overnight("overnight-delivery", 10_000);
    driver.context.update(|window, cx| {
        driver.view.update(cx, |page, cx| {
            page.set_test_flows(Some(vec![upload_flow()]), cx);
            page.process_press("open", "00000000000000000000000000000001:1001", window, cx)
                .unwrap();
            page.tick(cx);
        });
    });
    assert!(cx.dispatcher.tick(true));
    assert!(!cx.dispatcher.tick(true));

    driver.view.update(&mut driver.context, |page, cx| {
        page.set_test_flows(None, cx);
        page.set_test_flows(Some(Vec::new()), cx);
    });
    driver.context.run_until_parked();

    let page = driver.page();
    assert!(!page.to_string().contains("192.0.2."));
    let transfer = &page["process"]["detail"]["transfer"];
    assert_eq!(transfer["connections"], 0);
    assert_eq!(transfer["unattributed_sent"], "9000 B");
    assert!(driver.context.debug_bounds("Reveal endpoints").is_none());
    harness.teardown();
}

#[gpui::test]
fn the_largest_connection_can_be_on_the_second_page(cx: &mut TestAppContext) {
    // Count eight small writes and one large one. Page past the small
    // contributions to the one responsible for most of the upload.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.open_overnight("overnight-paging", 10_000);
    let upload = upload_flow();
    let mut flows = vec![upload; 9];
    for (token, flow) in (2..=9).zip(&mut flows[..8]) {
        flow.token = token;
        flow.received = 0;
        flow.sent = 1;
    }
    driver.view.update(&mut driver.context, |page, cx| {
        page.set_test_flows(Some(flows), cx);
    });
    driver.result("process open 00000000000000000000000000000001:1001");
    let next = driver.context.debug_bounds("Next connections").unwrap();
    let stale_reveal = driver
        .view
        .update(&mut driver.context, |page, _| page.test_reveal_button());

    driver
        .context
        .simulate_click(next.center(), gpui::Modifiers::none());
    driver.view.update(&mut driver.context, stale_reveal);
    let transfer = driver.page()["process"]["detail"]["transfer"].clone();
    assert_eq!(transfer["unattributed_sent"], "992 B");
    assert_eq!(transfer["connections"], 9);
    driver.view.update(&mut driver.context, |page, _| {
        assert!(page.connection_shown(
            0,
            "Endpoint hidden",
            "Other interfaces · 1000 ms to 0 ms before sample · Received 100 B · Sent 8000 B"
        ));
    });
    assert!(
        driver
            .context
            .debug_bounds("Previous connections")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn a_held_process_leaves_unlinked_bytes_unattributed(cx: &mut TestAppContext) {
    // Goal: what a process received and sent counts for no connection and no file where nothing
    // links it to one, and its card then says nothing of connections.
    // Method: hold a second with traffic and a disk write of which no connection is known.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);

    driver.open_held_process(10_000, "00000000000000000000000000000001:101");
    let transfer = driver.page()["process"]["detail"]["transfer"].clone();

    assert_eq!(transfer["unattributed_received"], "909 B");
    assert_eq!(transfer["unattributed_sent"], "1212 B");
    assert_eq!(transfer["disk_written"], "6000000 B");
    assert_eq!(transfer["connections"], 0);
    assert!(
        driver
            .context
            .debug_bounds("Unattributed to a connection · Received 909 B · Sent 1212 B")
            .is_none()
    );
    harness.teardown();
}

#[gpui::test]
fn a_held_process_shows_only_its_own_memory_even_on_the_first_tick(cx: &mut TestAppContext) {
    // Hold the first of two ticks and open two workers of the same App in turn.
    // The second worker has a measured zero and a refused footprint at that tick.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_workers();

    driver.open_held_process(10_000, "00000000000000000000000000000001:501");
    let first = driver.page()["process"]["detail"]["memory"].clone();
    assert_eq!(
        first,
        json!({
            "resident": "128 MB", "resident_bytes": 134_217_728,
            "footprint": "96 MB", "footprint_bytes": 100_663_297,
        })
    );
    assert!(
        driver
            .context
            .debug_bounds("process-memory:128 MB:96 MB")
            .is_some()
    );

    driver.result("process results");
    driver.result("process open 00000000000000000000000000000001:502");
    let other = driver.page()["process"]["detail"]["memory"].clone();
    assert_eq!(
        other,
        json!({
            "resident": "0 KB", "resident_bytes": 0,
            "footprint": "–", "footprint_bytes": null,
        })
    );
    assert!(
        driver
            .context
            .debug_bounds("process-memory:0 KB:–")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn a_held_process_gives_what_it_moved_past_this_mac(cx: &mut TestAppContext) {
    // Goal: the card of a process gives all it received and sent in the second, as the graphs do,
    // and what stayed within the Mac apart from it.
    // Method: hold a second whose sockets counted a part of what the process moved, and compare
    // the reply and the window with both.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let sockets = NetworkBytes {
        loopback_rx: 4_200_000,
        loopback_tx: 30_000,
        other_rx: 101,
        partial: true,
        ..NetworkBytes::default()
    };
    driver.draw_traffic(&[(None, None), (Some([19_000_000, 400_000]), Some(sockets))]);

    driver.open_held_process(10_000, WORKER);
    let network = driver.page()["process"]["detail"]["network"].clone();

    assert_eq!(network["received"], "19 MB");
    assert_eq!(network["sent"], "400 KB");
    assert_eq!(network["within"], "4.2 MB in, 30 KB out");
    assert_eq!(network["external"], json!([19_000_000, 400_000]));
    assert_eq!(network["sockets"]["other"], json!([101, 0]));
    driver.shows("process-network:19 MB:400 KB");
    driver.shows("process-network-within:4.2 MB in, 30 KB out");
    let partial = driver.context.debug_bounds("process-network-partial");
    assert!(partial.is_none());
    harness.teardown();
}

#[gpui::test]
fn a_second_an_older_flightdeck_recorded_gives_what_the_sockets_counted(cx: &mut TestAppContext) {
    // Goal: a second recorded before Flightdeck read all a process moved still gives what it
    // holds, says that some can be missing, and says so where macOS gave no count for some of its
    // connections.
    // Method: hold a second whose six counts at the sockets differ and are marked partial, and
    // compare the reply and the window with them.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let sockets = NetworkBytes {
        loopback_rx: 101,
        loopback_tx: 202,
        other_rx: 303,
        other_tx: 404,
        unknown_rx: 505,
        unknown_tx: 606,
        partial: true,
    };
    driver.draw_traffic(&[(None, None), (None, Some(sockets))]);

    driver.open_held_process(10_000, WORKER);
    let network = driver.page()["process"]["detail"]["network"].clone();

    let counted = network["counted"].as_str().unwrap();
    assert!(counted.ends_with("Some web traffic can be missing."));
    assert_eq!(network["partial"], true);
    assert_eq!(network["external"], serde_json::Value::Null);
    assert_eq!(
        network["sockets"],
        json!({"loopback": [101, 202], "other": [303, 404], "unknown": [505, 606]})
    );
    let shown = "process-network:1 KB, <1 KB within this Mac:1 KB, <1 KB within this Mac";
    driver.shows(shown);
    driver.shows("process-network-partial");
    harness.teardown();
}

#[gpui::test]
fn a_held_process_keeps_measured_zero_network_bytes(cx: &mut TestAppContext) {
    // Goal: a process that moved nothing reads none, which is not a missing count.
    // Method: hold an idle second and read the reply and the window.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_traffic(&[(None, None), (Some([0, 0]), Some(NetworkBytes::default()))]);

    driver.open_held_process(10_000, WORKER);
    let network = driver.page()["process"]["detail"]["network"].clone();

    assert_eq!(network["external"], json!([0, 0]));
    assert_eq!(network["within"], serde_json::Value::Null);
    driver.shows("process-network:0 KB:0 KB");
    harness.teardown();
}

#[gpui::test]
fn a_held_process_without_network_readings_shows_dashes(cx: &mut TestAppContext) {
    // Goal: a process whose traffic macOS gave no count for reads as unknown, not as none.
    // Method: hold a second with CPU readings only, and read the reply and the window.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_traffic(&[(None, None), (None, None)]);

    driver.open_held_process(10_000, WORKER);
    let network = driver.page()["process"]["detail"]["network"].clone();

    assert_eq!(network["external"], serde_json::Value::Null);
    assert_eq!(network["sockets"], serde_json::Value::Null);
    driver.shows("process-network:–:–");
    harness.teardown();
}

#[gpui::test]
fn a_process_gives_what_it_moved_over_a_range_and_since_when(cx: &mut TestAppContext) {
    // Goal: who looks for the program that downloaded a lot reads how much it was over the whole
    // range, and since when where Flightdeck began to record that only later.
    // Method: have a process move bytes in each of its last two seconds, after ten seconds without
    // a reading and then after one more, which is longer than a recorder takes to start.
    let moved = (Some([1_500_000_000, 2_000_000]), None);
    for (unread, since) in [(10, ""), (11, " since ")] {
        let mut harness = ControlHarness::setup(cx);
        let driver = &mut harness.driver;
        let mut traffic = vec![(None, None); unread];
        traffic.extend([moved, moved]);
        driver.draw_traffic(&traffic);

        driver.result("process find");
        driver.result(&format!("process open {WORKER}"));
        let network = driver.page()["process"]["detail"]["network"].clone();

        let since = if since.is_empty() {
            String::new()
        } else {
            format!("{since}{}", clock_dated(9_999, today_or(9_999), false))
        };
        assert_eq!(network["received"], format!("3.0 GB{since}"));
        assert_eq!(network["sent"], format!("4.0 MB{since}"));
        harness.teardown();
    }
}

#[gpui::test]
fn a_range_recorded_before_all_traffic_was_says_nothing_of_it(cx: &mut TestAppContext) {
    // Goal: a range that holds only what the sockets counted gives no total, which would be short.
    // Method: read the card of a process whose sockets counted bytes and nothing else did.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    let sockets = NetworkBytes {
        other_rx: 303,
        ..NetworkBytes::default()
    };
    driver.draw_traffic(&[(None, None), (None, Some(sockets))]);

    driver.result("process find");
    driver.result(&format!("process open {WORKER}"));

    let detail = driver.page()["process"]["detail"].clone();
    assert_eq!(detail["network"], serde_json::Value::Null);
    harness.teardown();
}

#[gpui::test]
fn process_search_lists_the_processes_that_match_a_name(cx: &mut TestAppContext) {
    // Goal: process search leaves the search field holding its words, as typing them there
    // does, so the search lists the processes they match.
    // Method: record three seconds of every reading, whose two Apps run the processes every
    // and alpha, open the process search, send process search alpha, and read the list from
    // page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("process find");

    harness.driver.result("process search alpha");

    let search = harness.driver.page()["process"].clone();
    assert_eq!(search["search"], "alpha");
    assert_eq!(search["caption"], "1 process");
    assert_eq!(search["results"][0]["name"], "alpha");
    harness.teardown();
}

#[gpui::test]
fn process_apps_leaves_the_search_for_the_dashboard(cx: &mut TestAppContext) {
    // Goal: process apps leaves the process search, as Back does, so the page shows the
    // dashboard again.
    // Method: record three seconds of every reading, open the process search, send process
    // apps, and read from page that it shows no search.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("process find");

    harness.driver.result("process apps");

    assert!(harness.driver.page()["process"].is_null());
    harness.teardown();
}

#[gpui::test]
fn process_refuses_a_control_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: process refuses a control the page does not show: Processes away from the table,
    // any control of the search while it is closed, a control the open search does not show,
    // and a result it does not list.
    // Method: record three seconds of every reading, send process find on Simple and
    // process apps on Everything, open the search, send process retry and process open with a key
    // of no result, and read each reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("navigate simple");
    let find = harness.driver.send("process find");
    harness.driver.result("navigate everything");
    let closed = harness.driver.send("process apps");
    harness.driver.result("process find");
    let retry = harness.driver.send("process retry");
    let open = harness.driver.send("process open 1:1");

    assert_eq!(
        find.as_deref(),
        Some(r#"{"ok":false,"error":"the page shown has no table of Apps"}"#)
    );
    assert_eq!(
        closed.as_deref(),
        Some(
            "{\"ok\":false,\"error\":\"the page shows no process search; open it with process \
             find\"}"
        )
    );
    assert_eq!(
        retry.as_deref(),
        Some(r#"{"ok":false,"error":"the search shows no control retry"}"#)
    );
    assert_eq!(
        open.as_deref(),
        Some(r#"{"ok":false,"error":"the search lists no process 1:1"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn process_whole_range_searches_past_the_held_second(cx: &mut TestAppContext) {
    // Goal: the search opened over a held second covers that second alone, and process
    // whole-range has it cover the range the charts showed, as Whole range does.
    // Method: record three seconds of every reading, hold the second before the newest, open
    // the process search, send process whole-range, and read what the search covers from page
    // before and after.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("hold 9999");
    harness.driver.result("process find");
    let held = harness.driver.page()["process"].clone();

    harness.driver.result("process whole-range");

    let whole = harness.driver.page()["process"].clone();
    assert_eq!(held["controls"], json!(["apps", "whole-range"]));
    assert!(held["interval"].as_str().unwrap().starts_with("At "));
    assert_eq!(whole["controls"], json!(["apps"]));
    let interval = whole["interval"].as_str().unwrap();
    assert!(interval.starts_with("From "), "{interval}");
    harness.teardown();
}

#[gpui::test]
fn a_dashboard_leads_from_an_app_to_the_card_of_one_of_its_processes(cx: &mut TestAppContext) {
    // Goal: the table on a dashboard opens an App into its programs and a program into its
    // processes, and a process is drawn alone in the graphs and leads to its card and back.
    // Method: record three seconds of two Apps, open Alpha and its program by the keys page gives
    // their rows, single its process out, read the processor graph, and open and leave the card.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("navigate everything");
    let row = |driver: &mut ControlDriver, name: &str| {
        let rows = driver.page()["board"]["apps"]["rows"].clone();
        let mut rows = rows.as_array().unwrap().iter();
        rows.find(|row| row["name"] == name).unwrap().clone()
    };

    let app = row(driver, "Alpha")["app"].clone();
    driver.result(&format!("open-app {}", app.as_str().unwrap()));
    let program = row(driver, "alpha")["program"].clone();
    driver.result(&format!("open-program {}", program.as_str().unwrap()));
    let process = row(driver, "PID 101");
    let key = process["process"].as_str().unwrap();
    driver.result(&format!("single-out {key}"));
    let singled = driver.page()["board"].clone();
    let lines = driver.result("chart board-cpu")["lines"].clone();
    driver.result("process details");
    let card = driver.page()["process"].clone();
    driver.result("process apps");
    driver.result("single-out none");

    assert_eq!(process["depth"], 2);
    assert_eq!(singled["singled"], key);
    assert_eq!(lines, json!(["alpha 101"]));
    assert_eq!(card["detail"]["title"], "alpha · PID 101");
    assert_eq!(card["search"], "101");
    assert!(driver.page()["process"].is_null());
    assert_eq!(row(driver, "PID 101"), process);
    harness.teardown();
}

#[gpui::test]
fn a_dashboard_of_a_long_range_searches_its_newest_hour(cx: &mut TestAppContext) {
    // Goal: the search says which part of a long range it covers instead of refusing it.
    // Method: show six hours of a dashboard, open the search of every process, and read the
    // stretch it covers and whether it says so.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("navigate everything");
    driver.result("range 360");

    driver.result("process find");

    let search = driver.page()["process"].clone();
    assert_eq!(search["newest_hour_alone"], true);
    let interval = search["interval"].as_str().unwrap();
    let hour = interval_text(&(169_200..172_800));
    assert!(interval.starts_with(&format!("From {hour}")), "{interval}");
    harness.teardown();
}

#[gpui::test]
fn page_answers_no_module_while_settings_stands_in_the_page_s_place(cx: &mut TestAppContext) {
    // Goal: page answers only what the window draws, so no module while Settings stands in the
    // page's place.
    // Method: open Settings over Everything, and read the modules from page before and after.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let before = harness.driver.page();

    harness.driver.result("settings");

    assert!(before["board"].is_object());
    assert_eq!(harness.driver.page()["board"], json!(null));
    harness.teardown();
}

#[gpui::test]
fn page_answers_no_module_while_the_process_search_stands_in_its_place(cx: &mut TestAppContext) {
    // Goal: page answers only what the window draws, so no module while the process search stands
    // in the page's place.
    // Method: open the search over Everything, and read the modules from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    harness.driver.result("process find");

    assert_eq!(harness.driver.page()["board"], json!(null));
    harness.teardown();
}

#[gpui::test]
fn sort_apps_refuses_while_settings_stands_in_the_page_s_place(cx: &mut TestAppContext) {
    // Goal: an action on a control of the page refuses while Settings stands in the page's
    // place, since the window draws no control for a press to reach.
    // Method: record three seconds of every reading, open Settings, send sort-apps with the
    // column the table is sorted by, and read the reply and whether the order turned.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("settings");

    let reply = harness.driver.send("sort-apps cpu");

    assert_eq!(
        reply.as_deref(),
        Some(concat!(
            r#"{"ok":false,"error":"the window shows Settings in the page's place; "#,
            r#"leave it with navigate"}"#
        ))
    );
    harness.driver.result("navigate everything");
    assert_eq!(harness.driver.page()["board"]["apps"]["ascending"], false);
    harness.teardown();
}

#[gpui::test]
fn chart_refuses_while_the_process_search_stands_in_the_page_s_place(cx: &mut TestAppContext) {
    // Goal: chart answers only a chart the window draws, so none while the process search stands
    // in the page's place.
    // Method: open the search over Everything, send chart with its processor chart, and read the
    // reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("process find");

    let reply = harness.driver.send("chart board-cpu");

    assert_eq!(
        reply.as_deref(),
        Some(concat!(
            r#"{"ok":false,"error":"the window shows the process search in the page's place; "#,
            r#"leave it with process apps"}"#
        ))
    );
    harness.teardown();
}

#[gpui::test]
fn retry_recording_refuses_while_the_window_shows_no_retry(cx: &mut TestAppContext) {
    // Goal: retry-recording refuses while the window shows no Retry recording control, which
    // only a recording that stopped shows.
    // Method: open a recording Flightdeck did not record, so no collector runs, send
    // retry-recording, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("retry-recording");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the window shows no Retry recording control"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_window_s_notice(cx: &mut TestAppContext) {
    // Goal: page answers the notice the window draws over its page, such as why a recording did
    // not open, and null once the window draws none, as after one that opened.
    // Method: open a window, then a recording that does not exist and one that does, and read the
    // notice from page after each.
    let mut harness = ControlHarness::setup(cx);
    let before = harness.driver.page()["notice"].clone();
    let missing = recording_path("control-notice-missing");
    harness
        .driver
        .send(&format!("open-recording {}", missing.display()));
    let refused = harness.driver.page()["notice"].clone();

    harness.driver.open_recording("control-notice-opened");

    assert_eq!(before, json!(null));
    assert!(refused.is_string());
    assert_eq!(harness.driver.page()["notice"], json!(null));
    harness.teardown();
}

#[gpui::test]
fn open_recording_opens_the_recording_at_a_path(cx: &mut TestAppContext) {
    // Goal: open-recording opens the recording at a path, as the user's choice of that folder
    // in the Open panel does, so the pages show that recording from its newest second.
    // Method: write three seconds of readings to a recording whose path holds spaces, send
    // open-recording with that path, and read the reply and what page then answers.
    let mut harness = ControlHarness::setup(cx);
    let opened = recording_path("control opened by path");
    append_every_reading_of_apps(&Recording::open(&opened).unwrap(), [2; 16], 5_000, 2);

    let reply = harness
        .driver
        .send(&format!("open-recording {}", opened.display()));

    let page = harness.driver.page();
    assert_eq!(reply.as_deref(), Some(r#"{"ok":true,"result":null}"#));
    assert_eq!(page["notice"], json!(null));
    assert_eq!(page["last_second"], json!(5_002));
    harness.teardown();
}

#[gpui::test]
fn open_recording_refuses_a_folder_that_holds_no_recording(cx: &mut TestAppContext) {
    // Goal: open-recording answers why a folder did not open, and the window says the same.
    // Method: send open-recording with the path of a folder that does not exist, and read the
    // reply and the notice page answers.
    let mut harness = ControlHarness::setup(cx);
    let missing = recording_path("control-opened-missing");

    let reply = harness
        .driver
        .send(&format!("open-recording {}", missing.display()));

    let refusal = "Recording unchanged: the folder holds no recording";
    assert_eq!(
        reply,
        Some(json!({"ok": false, "error": refusal}).to_string())
    );
    assert_eq!(harness.driver.page()["notice"], json!(refusal));
    harness.teardown();
}

#[gpui::test]
fn open_recording_refuses_a_path_that_is_not_absolute(cx: &mut TestAppContext) {
    // Goal: open-recording refuses a path the app would resolve from its own working folder,
    // which is not the folder of whoever sent the command, and refuses no path at all.
    // Method: send open-recording with a relative path and with none, and read both replies.
    let mut harness = ControlHarness::setup(cx);

    let relative = harness.driver.send("open-recording recordings/kept");
    let none = harness.driver.send("open-recording");

    let refusal = r#"{"ok":false,"error":"open-recording needs an absolute path"}"#;
    assert_eq!(relative.as_deref(), Some(refusal));
    assert_eq!(none.as_deref(), Some(refusal));
    harness.teardown();
}

#[gpui::test]
fn open_recording_refuses_while_the_open_panel_is_open(cx: &mut TestAppContext) {
    // Goal: open-recording refuses while the Open panel waits for the user's choice, as File >
    // Open Recording does, since that choice would then open over the command's recording.
    // Method: open the Open panel as the menu does, send open-recording with the path of a
    // recording, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    let opened = recording_path("control-opened-over-panel");
    Recording::open(&opened).unwrap();
    harness
        .driver
        .view
        .update(&mut harness.driver.context, LiveDashboard::open_recording);

    let reply = harness
        .driver
        .send(&format!("open-recording {}", opened.display()));

    let refusal = "A recording is already opening. Finish or cancel it before opening another.";
    assert_eq!(
        reply,
        Some(json!({"ok": false, "error": refusal}).to_string())
    );
    harness.teardown();
}

#[gpui::test]
fn a_window_over_a_stated_recording_shows_the_readings_stated(cx: &mut TestAppContext) {
    // Goal: a check names the readings it expects of a driven window, since the window shows
    // what a text stated to the recording's writer and nothing the live Mac read.
    // Method: state three seconds of a slower and a faster CPU, busy 10 and 40 of their 100 ticks
    // and then 20 and 60, write the recording, open it by command and read the graph of the cores.
    let mut harness = ControlHarness::setup(cx);
    let stated = recording_path("control-stated");
    let cpu_stated = |cpu: u32, busy: u32| {
        format!(
            "reading cpu_user_ticks.{cpu} {busy}\nreading cpu_system_ticks.{cpu} 0\n\
             reading cpu_nice_ticks.{cpu} 0\nreading cpu_idle_ticks.{cpu} {}\n",
            100 - busy
        )
    };
    let seconds = [(6_000, [0, 0]), (6_001, [10, 40]), (6_002, [20, 60])]
        .map(|(second, [slower, faster])| {
            let cpus = [cpu_stated(0, slower), cpu_stated(1, faster)].concat();
            format!("second {second}\n{cpus}")
        })
        .concat();
    let text = format!("cpus 1 1\n{seconds}");
    assert_eq!(recording_files::stated::write(&text, &stated), Ok(3));

    harness
        .driver
        .result(&format!("open-recording {}", stated.display()));

    let chart = harness.driver.result("chart board-cores");
    assert_eq!(chart["lines"], json!(["Super 1", "Performance 0"]));
    assert_eq!(
        chart["points"],
        json!([
            {"first_second": 6_000, "last_second": 6_000,
             "readings": ["No reading", "No reading"]},
            {"first_second": 6_001, "last_second": 6_001, "readings": ["40%", "10%"]},
            {"first_second": 6_002, "last_second": 6_002, "readings": ["60%", "20%"]},
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn a_window_over_a_stated_recording_ranks_the_apps_stated(cx: &mut TestAppContext) {
    // Goal: a check names the Apps it expects of a driven window and what each used, since the
    // window ranks the processes a text stated to the recording's writer.
    // Method: state three seconds of a process in an App whose path holds a space, at half a
    // core, and of one outside any App, at a quarter, write the recording, open it by command
    // and read the table of Everything.
    let mut harness = ControlHarness::setup(cx);
    let stated = recording_path("control-stated-apps");
    let seconds = [6_000, 6_001, 6_002]
        .map(|second| {
            format!(
                "second {second}\n\
                 process 100 alpha /Applications/Alpha Two.app\nusage user_ns 500000000\n\
                 process 101 beta\nusage user_ns 250000000\n"
            )
        })
        .concat();
    let text = format!("cpus 1 1\n{seconds}");
    assert_eq!(recording_files::stated::write(&text, &stated), Ok(3));

    harness
        .driver
        .result(&format!("open-recording {}", stated.display()));

    let table = harness.driver.page()["board"]["apps"].clone();
    let listed: Vec<_> = table["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["name"].clone(), row["CPU"].clone()))
        .collect();
    assert_eq!(table["sorted_by"], "CPU");
    assert_eq!(
        listed,
        [
            (json!("Alpha Two"), json!("25%")),
            (json!("beta"), json!("13%"))
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn a_board_moves_through_time_by_command(cx: &mut TestAppContext) {
    // Goal: every move a board's buttons and keys make can be sent, and one that leads nowhere is
    // refused, so no caller takes an unchanged range for a moved one.
    // Method: widen a followed range, move it earlier, go back twice, then forward, and read
    // which moves the page says lead anywhere at both ends.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("navigate everything");
    driver.result("range 1");
    let start = driver.page();
    assert_eq!(start["last_second"], 172_799);
    let refused = driver.send("range later").unwrap();
    assert!(
        refused.contains("later leads nowhere from here"),
        "{refused}"
    );

    driver.result("range wider");
    driver.result("range earlier");

    let moved = driver.page();
    assert_eq!(moved["first_second"], 172_799 - 119 - 60);
    assert_eq!(moved["last_second"], 172_799 - 60);
    driver.result("range back");
    driver.result("range back");
    assert_eq!(driver.page()["first_second"], start["first_second"]);
    driver.result("range forward");
    let forward = driver.page();
    assert_eq!(forward["first_second"], 172_799 - 119);
    let leading = forward["range_moves"].as_array().unwrap();
    assert!(leading.contains(&serde_json::json!("forward")));
    assert!(!leading.contains(&serde_json::json!("later")));
    harness.teardown();
}

#[gpui::test]
fn part_picks_what_the_simple_page_speaks_of(cx: &mut TestAppContext) {
    // Goal: a check can read what the page says of each part, and a part or a page without one
    // is refused by name. Method: send part on Everything, then on Simple with a wrong name and
    // a right one.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("navigate everything");
    assert_eq!(
        driver.send("part memory").as_deref(),
        Some(r#"{"ok":false,"error":"the page shown lists no parts of the Mac"}"#)
    );
    driver.result("navigate simple");

    let refused = driver.send("part fans").unwrap();
    driver.result("part memory");

    assert!(refused.contains("not fans"), "{refused}");
    let simple = driver.page()["board"]["simple"].clone();
    let picked: Vec<_> = simple["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|part| part["picked"] == true)
        .map(|part| part["name"].clone())
        .collect();
    assert_eq!(picked, ["Memory"]);
    assert!(simple["headline"].is_string(), "{simple}");
    harness.teardown();
}

#[gpui::test]
fn the_strip_moves_the_charts_by_command(cx: &mut TestAppContext) {
    // Goal: a check can drag every part of the strip as the pointer does and read where it stands.
    // Method: record two runs half an hour apart, then pick, move, resize and center a range on
    // the strip, and press where another part would take the press.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    {
        let recording = Recording::open(&driver.recording).unwrap();
        append_every_reading_of_apps(&recording, [3; 16], 170_998, 2);
    }
    driver.draw_every_reading_to(172_799);
    driver.result("navigate everything");
    driver.result("range 5");
    driver.view.update(&mut driver.context, LiveDashboard::tick);
    driver.context.run_until_parked();
    let strip = driver.page()["strip"]["shown"].clone();
    let first = strip["first_second"].as_u64().unwrap();
    assert!((170_998..171_001).contains(&first), "{strip}");
    assert_eq!(strip["last_second"], 172_799);
    let stands = |driver: &mut ControlDriver| {
        let page = driver.page();
        let window = (page["first_second"].as_u64(), page["last_second"].as_u64());
        (window.0.unwrap(), window.1.unwrap(), page["status"].clone())
    };

    driver.result("strip pick 171300 171599");
    assert_eq!(stands(driver), (171_300, 171_599, "Paused".into()));

    driver.result("strip move 120");
    assert_eq!(stands(driver), (171_420, 171_719, "Paused".into()));

    driver.result("strip start 171360");
    driver.result("strip end 171899");
    assert_eq!(stands(driver), (171_360, 171_899, "Paused".into()));

    driver.result("strip center 172300");
    let (centered_first, centered_last, _) = stands(driver);
    assert_eq!(centered_last - centered_first + 1, 540);
    assert!((172_029..=172_031).contains(&centered_first));

    let refused = driver.send("strip center 172300").unwrap();
    assert!(refused.contains("takes hold of Range"), "{refused}");
    driver.result("strip move 3600");
    // No collector writes here, so following the newest second waits for one.
    assert_eq!(stands(driver), (172_260, 172_799, "Waiting".into()));

    // The end now stands at the strip's very edge, and the drag starts right on it.
    driver.result("strip end 172599");
    assert_eq!(stands(driver), (172_260, 172_599, "Paused".into()));
    harness.teardown();
}

#[gpui::test]
fn words_typed_by_command_show_their_range(cx: &mut TestAppContext) {
    // Goal: a check can type the words a user would.
    // Method: open the board's ranges, type two hours and press Return.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("navigate everything");

    driver.result("range menu");
    driver.result("range input past 2 hours");
    driver.result("key enter");

    let page = driver.page();
    assert_eq!(page["last_second"], 172_799);
    assert_eq!(page["first_second"], 172_799 - 7_199);
    harness.teardown();
}

#[gpui::test]
fn a_command_of_many_words_keeps_them_all(cx: &mut TestAppContext) {
    // Goal: a long command never does less than it says. Method: type a length of three parts,
    // whose last word is the ninth of the command, and press Return.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("navigate everything");

    driver.result("range menu");
    driver.result("range input past 1 h 1 min 1 sec");
    driver.result("key enter");

    let page = driver.page();
    assert_eq!(page["last_second"], 172_799);
    assert_eq!(page["first_second"], 172_799 - 3_660);
    harness.teardown();
}

struct ControlHarness {
    driver: ControlDriver,
}

impl ControlHarness {
    /// Enable profiling and fill Everything so a wheel over its charts reaches the list.
    fn scrollable(cx: &mut TestAppContext) -> Self {
        let mut harness = Self::setup(cx);
        harness.driver.send("profile-resume");
        harness.driver.draw_readings_to(10_000);
        harness
    }

    /// Opens a window on Everything over the files of a recording that holds nothing yet, its
    /// clock at wall second 10,001, that takes its commands from the driver, as a window
    /// launched with a control socket takes them from the socket.
    fn setup(cx: &mut TestAppContext) -> Self {
        static WINDOWS: AtomicU64 = AtomicU64::new(0);
        let window_number = WINDOWS.fetch_add(1, Ordering::Relaxed);
        let recording = recording_path(&format!("control-{window_number}"));
        Recording::open(&recording).unwrap();
        let clock_second = Rc::new(Cell::new(10_001));
        let clock_read = Rc::clone(&clock_second);
        let clock = Box::new(move || UNIX_EPOCH + Duration::from_secs(clock_read.get()));
        let (commands, receiver) = command_channel();
        let files = recording.clone();
        let window = cx.update(|cx| {
            // Charts that glide trail the clock by the seconds their points need.
            cx.set_reduce_motion(true);
            cx.open_window(WindowOptions::default(), |_, cx| {
                crate::native_workflows::create_dashboard_from_files(
                    "everything".into(),
                    None,
                    files,
                    clock,
                    cx,
                )
            })
            .unwrap()
        });
        cx.update(|cx| install(receiver, cx));
        let view = window.root(cx).unwrap();
        let mut context = VisualTestContext::from_window(window.into(), cx);
        view.update(&mut context, |page, cx| {
            // The recordings hold a few seconds, which a range nobody picked would fill.
            page.set_range(crate::time_range::Range::default(), cx);
        });
        Self {
            driver: ControlDriver {
                commands,
                view,
                context,
                recording,
                clock_second,
            },
        }
    }

    fn teardown(self) {
        drop(self);
    }
}

impl Drop for ControlHarness {
    fn drop(&mut self) {
        crate::live_dashboard::input_tests::close_dashboard_window(
            &mut self.driver.context,
            &self.driver.view,
        );
    }
}

struct ControlDriver {
    commands: CommandSender,
    view: Entity<LiveDashboard>,
    context: VisualTestContext,
    /// The recording whose files the window draws.
    recording: PathBuf,
    /// The wall second the window's clock reads.
    clock_second: Rc<Cell<u64>>,
}

impl ControlDriver {
    /// Types the local time of `second` in the field of the list of ranges and presses Return.
    fn type_time(&mut self, second: u64) {
        self.result("range menu");
        self.result(&format!("range input {}", clock_words(second)));
        self.result("key enter");
    }

    /// What the list of ranges says is wrong with the time typed last.
    fn time_error(&mut self) -> String {
        let error = self.result("range menu")["error"].clone();
        error.as_str().unwrap().to_owned()
    }

    fn load_overnight(&mut self, label: &str) -> PathBuf {
        let root = recording_path(label);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let files = root.join("files");
        recording_files::overnight::write(&files, 10_000).unwrap();
        self.clock_second.set(31_601);
        self.result(&format!("open-recording {}", files.display()));
        files
    }

    fn open_overnight(&mut self, label: &str, second: u64) -> PathBuf {
        let files = self.load_overnight(label);
        self.result(&format!("inspect {second}"));
        self.result("process find");
        files
    }

    fn click_descriptor(&mut self, button: &'static str) {
        let bounds = self.context.debug_bounds(button).unwrap();
        self.context
            .simulate_click(bounds.center(), gpui::Modifiers::none());
    }

    fn open_descriptors(&mut self, label: &str) -> std::sync::Arc<crate::descriptor_trial::Trial> {
        self.open_descriptors_with_denials(label, 0)
    }

    fn open_descriptors_with_denials(
        &mut self,
        label: &str,
        denied: u32,
    ) -> std::sync::Arc<crate::descriptor_trial::Trial> {
        use recording_files::retention::ClockReading;
        use std::sync::Arc;
        let recording = self.open_overnight(label, 10_000);
        let root = recording.parent().unwrap().to_owned();
        descriptor_archive(&root, denied);
        let trial = Arc::new(crate::descriptor_trial::Trial {
            recording,
            root,
            history: crate::descriptor_trial::History {
                seconds: vec![10_000],
                ..Default::default()
            },
            clock: || {
                Ok(ClockReading {
                    boot: 1,
                    wall_ns: 31_600_000_000_000,
                    continuous_ns: 21_602_000_000_000,
                })
            },
            processes: Vec::new(),
            files: Ok(()),
            network: Ok(()),
        });
        self.context
            .update(|_, cx| cx.set_global(super::headless::DescriptorAccess(Arc::clone(&trial))));
        trial
    }

    fn open_overnight_endpoint(
        &mut self,
        label: &str,
    ) -> recording_files::lifecycle::sensitive::Endpoint {
        self.open_overnight(&format!("overnight-{label}"), 10_000);
        let path = recording_path(&format!("peer-{label}"));
        let mut endpoint = recording_files::lifecycle::sensitive::Endpoint::new(&path).unwrap();
        let mut flow = upload_flow();
        let day = recording_files::retention::RetentionPeriod::DEFAULT;
        flow.peer = endpoint.read(21_600, day).unwrap().unwrap();
        self.view.update(&mut self.context, |page, cx| {
            page.set_test_flows(Some(vec![flow]), cx);
        });
        endpoint
    }

    fn open_held_process(&mut self, second: u64, key: &str) {
        self.result(&format!("hold {second}"));
        self.result("process find");
        self.result(&format!("process open {key}"));
    }

    /// Whether the window drew what `selector` names.
    fn shows(&mut self, selector: &'static str) {
        let drawn = self.context.debug_bounds(selector);
        assert!(drawn.is_some(), "{selector}");
    }

    /// Appends the process `WORKER` over the seconds up to 10,000, one for each of `traffic`, which
    /// gives the bytes it received from outside this Mac and sent there, and those its sockets
    /// counted, each none where the second holds no reading of them. The first second has neither,
    /// since no tick before it gives a change.
    fn draw_traffic(&mut self, traffic: &[(Option<[i64; 2]>, Option<NetworkBytes>)]) {
        let recording = Recording::open(&self.recording).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        let mut second = Second::new();
        let first = 10_001 - u64::try_from(traffic.len()).unwrap();
        for (tick, (external, sockets)) in (0..).zip(traffic) {
            tick_at(&mut second, first + tick, tick);
            let mut usage = Usage::read([0; PROCESS_READINGS]);
            for (place, field) in [NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES]
                .into_iter()
                .enumerate()
            {
                match external {
                    Some(bytes) => usage.values[field] = bytes[place],
                    None => usage.withhold(field, Absence::NoBaseline),
                }
            }
            second.processes.push(SecondProcess {
                identity: ProcessIdentity {
                    pid: 101,
                    unique_id: 501,
                    pid_version: 1,
                    start_awake_ns: 0,
                },
                program: 0,
                usage,
                attribution: Attribution::App,
            });
            let sockets = sockets.map(|bytes| NetworkRow { row: 0, bytes });
            second.network.extend(sockets);
            let outcome = appender.append(&second, |_| model::programs::Program {
                executable_name: b"worker",
                app_path: Some(b"/Applications/Example.app"),
            });
            assert_eq!(outcome, Outcome::Written);
        }
        appender.close();
        self.clock_second.set(10_001);
        self.view.update(&mut self.context, LiveDashboard::tick);
        self.context.run_until_parked();
    }

    fn draw_workers(&mut self) {
        use recording_files::second::{FOOTPRINT_BYTES, RESIDENT_BYTES};
        let recording = Recording::open(&self.recording).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        let mut second = Second::new();
        for tick in 0..2 {
            cpu_second_at(&mut second, 10_000 + tick, tick);
            for (pid, unique_id) in [(101, 501), (102, 502)] {
                let mut usage = Usage::read([0; PROCESS_READINGS]);
                if tick == 0 && pid == 102 {
                    usage.withhold(FOOTPRINT_BYTES, Absence::Refused);
                } else {
                    usage.values[RESIDENT_BYTES] = 134_217_728;
                    usage.values[FOOTPRINT_BYTES] = 100_663_297;
                }
                second.processes.push(SecondProcess {
                    identity: ProcessIdentity {
                        pid,
                        unique_id,
                        pid_version: 1,
                        start_awake_ns: 0,
                    },
                    program: 0,
                    usage,
                    attribution: Attribution::App,
                });
            }
            let outcome = appender.append(&second, |_| model::programs::Program {
                executable_name: b"worker",
                app_path: Some(b"/Applications/Example.app"),
            });
            assert_eq!(outcome, Outcome::Written);
        }
        appender.close();
        self.clock_second.set(10_002);
        self.view.update(&mut self.context, LiveDashboard::tick);
        self.context.run_until_parked();
    }

    /// Appends the live Mac's readings of the two seconds up to `last_second` to the window's
    /// recording and moves its clock a second past them, as the recording process records them,
    /// and has the window read them at its tick.
    fn draw_readings_to(&mut self, last_second: u64) {
        let recording = Recording::open(&self.recording).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        let mut second = Second::new();
        for (tick, wall_second) in (0..).zip([last_second - 1, last_second]) {
            cpu_second_at(&mut second, wall_second, tick);
            let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
            assert_eq!(outcome, Outcome::Written);
        }
        appender.close();
        self.clock_second.set(last_second + 1);
        self.view.update(&mut self.context, LiveDashboard::tick);
        self.view.update(&mut self.context, |_, cx| cx.notify());
        self.context.run_until_parked();
    }

    fn draw_state_changes(&mut self) {
        use recording_files::machine::{code, detail};
        use recording_files::second::{MachineValue, Series};
        let value = |reading, value| MachineValue {
            series: Series {
                reading,
                instance: 0,
            },
            value,
        };
        let recording = Recording::open(&self.recording).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        let mut second = Second::new();
        for tick in 0..4 {
            cpu_second_at(&mut second, 172_796 + tick, tick);
            let level = i64::from(tick == 1 || tick == 2);
            second.machine.extend([
                value(code("memory_pressure"), level),
                value(code("thermal_state"), i64::from(tick != 0)),
                value(code("thermal_pressure"), if tick == 0 { 0 } else { 4 }),
            ]);
            if tick == 1 || tick == 3 {
                second
                    .machine
                    .push(value(detail::MEMORY_PRESSURE_CHANGED, level));
            }
            if tick == 1 {
                second.machine.extend([
                    value(detail::THERMAL_STATE_CHANGED, 1),
                    value(detail::THERMAL_PRESSURE_CHANGED, 4),
                ]);
            }
            assert_eq!(
                appender.append(&second, |_| unreachable!()),
                Outcome::Written
            );
        }
        appender.close();
        self.clock_second.set(172_800);
        self.view.update(&mut self.context, LiveDashboard::tick);
        self.context.run_until_parked();
    }

    fn draw_smc_temperatures(&mut self) {
        use recording_files::machine::detail::{
            SENSOR_LIST_COMPLETE, TEMPERATURE_AGE_NS, TEMPERATURE_CELSIUS, TEMPERATURE_COUNT,
        };
        use recording_files::second::{MachineValue, Series};
        let value = |reading, instance, value| MachineValue {
            series: Series { reading, instance },
            value,
        };
        let recording = Recording::open(&self.recording).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        let mut second = Second::new();
        cpu_second_at(&mut second, 172_797, 0);
        second.machine.extend([
            value(SENSOR_LIST_COMPLETE, 0, 0),
            value(TEMPERATURE_AGE_NS, 0, 0),
            value(TEMPERATURE_COUNT, 0, 2),
            value(
                TEMPERATURE_CELSIUS,
                u32::from_be_bytes(*b"TA01"),
                i64::from(54.5_f32.to_bits()),
            ),
            value(TEMPERATURE_CELSIUS, 0x5442_00ff, -1),
        ]);
        assert_eq!(
            appender.append(&second, |_| unreachable!()),
            Outcome::Written
        );
        cpu_second_at(&mut second, 172_798, 1);
        assert_eq!(
            appender.append(&second, |_| unreachable!()),
            Outcome::Written
        );
        cpu_second_at(&mut second, 172_799, 2);
        second.machine.extend([
            value(SENSOR_LIST_COMPLETE, 0, 1),
            value(TEMPERATURE_AGE_NS, 0, 1_500_000_000),
            value(TEMPERATURE_COUNT, 0, 257),
        ]);
        for index in 0..=256_u16 {
            let key = u32::from_be_bytes(format!("T{index:03}").as_bytes().try_into().unwrap());
            let celsius = 20.0 + f32::from(index) / 4.0;
            second.machine.push(value(
                TEMPERATURE_CELSIUS,
                key,
                i64::from(celsius.to_bits()),
            ));
        }
        assert_eq!(
            appender.append(&second, |_| unreachable!()),
            Outcome::Written
        );
        appender.close();
        self.clock_second.set(172_800);
        self.view.update(&mut self.context, LiveDashboard::tick);
        self.context.run_until_parked();
    }

    /// Appends three seconds up to `last_second` that hold every reading of the live Mac, and
    /// a process each of Every.app and Alpha.app, Alpha's every reading growing twice as fast,
    /// to the window's recording, moves its clock a second past them and has the window read
    /// them at its tick.
    fn draw_every_reading_to(&mut self, last_second: u64) {
        self.draw_every_reading_of_apps_to(last_second, 2);
    }

    /// Appends three seconds up to `last_second` that hold every reading of the live Mac, and
    /// one process of each of the first `apps` Apps the readings name, to the window's
    /// recording, moves its clock a second past them and has the window read them at its tick.
    fn draw_every_reading_of_apps_to(&mut self, last_second: u64, apps: usize) {
        let recording = Recording::open(&self.recording).unwrap();
        append_every_reading_of_apps(&recording, [1; 16], last_second - 2, apps);
        self.clock_second.set(last_second + 1);
        self.view.update(&mut self.context, LiveDashboard::tick);
        self.view.update(&mut self.context, |_, cx| cx.notify());
        self.context.run_until_parked();
    }

    /// Opens a recording that holds nothing, made for `label`, in the window, as the user's
    /// choice of it in the Open panel does.
    fn open_recording(&mut self, label: &str) {
        let opened = recording_path(label);
        Recording::open(&opened).unwrap();
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.begin_recording(opened, cx).detach();
        });
        self.context.run_until_parked();
    }

    /// Draws one frame of the window, as the frame macOS asks for does, and no frame after it.
    fn draw_frame(&mut self) {
        self.context.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        self.context.run_until_parked();
    }

    /// Hides the window as macOS does when the user minimizes it.
    fn hide(&mut self) {
        self.context
            .simulate_visibility_change(gpui::WindowVisibility::Hidden);
        self.context.run_until_parked();
    }

    /// How many frames of the page the window has drawn.
    fn renders(&mut self) -> u64 {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.renders)
    }

    /// Sends `line` as the socket does, then answers the window's reply once the window has
    /// taken the command, or none while the command still waits.
    fn send(&mut self, line: &str) -> Option<String> {
        match self.send_pending(line).try_recv() {
            Ok(answer) => Some(answer),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => panic!("the window dropped the command"),
        }
    }

    /// What the page shows, as the socket's page command answers it.
    fn page(&mut self) -> serde_json::Value {
        self.result("page")
    }

    /// What the socket answers `line` with, a command it carries out.
    fn result(&mut self, line: &str) -> serde_json::Value {
        let reply = self.send(line).unwrap();
        let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");

        reply["result"].clone()
    }

    /// The graph `id` as the page shows it now.
    fn graph(&mut self, id: &str) -> serde_json::Value {
        let page = self.page();

        let mut graphs = page["board"]["charts"].as_array().unwrap().iter();
        match graphs.find(|graph| graph["id"] == id) {
            Some(graph) => graph.clone(),
            None => panic!("the page shows no graph {id}: {page}"),
        }
    }

    /// Lets the window draw the frames the scroll asks for and reads the first poll's reply.
    fn profile_scroll(&mut self, line: &str) -> String {
        let reply = self.send_pending(line);

        self.context.executor().advance_clock(super::READING_POLL);
        self.context.run_until_parked();

        reply.try_recv().unwrap()
    }

    fn send_pending(&mut self, line: &str) -> mpsc::Receiver<String> {
        let replies = self.commands.ask(line).unwrap();

        self.context.run_until_parked();
        replies
    }
}

#[gpui::test]
fn a_quit_removes_the_socket_the_app_made(cx: &mut TestAppContext) {
    // Goal: a driven app leaves no file behind at the socket path it was given, however often
    // it is started and quit.
    // Method: serve a socket in a scratch directory, install its commands, quit the app, and
    // look for the socket before and after.
    let path = scratch::directory().join("quit.sock");
    let commands = super::serve(&path).unwrap();
    cx.update(|cx| super::install(commands, cx));
    let served = path.exists();

    cx.quit();

    assert!(served);
    assert!(!path.exists());
}

#[test]
fn a_connection_tells_the_app_to_quit_once_the_answer_is_written() {
    // Goal: whoever sends quit is always answered, though the app takes the connection's thread
    // with it as it ends. Answered the other way round, one quit in a few closed the socket first.
    // Method: send quit over a pair of sockets, answer it as the window does, and read what the
    // other end holds at the moment the window hears it may quit.
    let (mut asking, answering) = std::os::unix::net::UnixStream::pair().unwrap();
    asking.set_nonblocking(true).unwrap();
    let (sender, commands) = command_channel();
    let connection = std::thread::spawn(move || super::converse(answering, &sender));
    asking.write_all(b"quit\n").unwrap();

    let Ok(super::Message::Command(command)) = commands.receiver.recv() else {
        panic!("quit reached the window as no command");
    };
    command.reply.send("answered".into()).unwrap();
    let told = commands.receiver.recv().unwrap();
    let mut answer = [0; 9];
    asking.read_exact(&mut answer).unwrap();

    assert!(matches!(told, super::Message::Quit));
    assert_eq!(&answer, b"answered\n");
    drop(asking);
    assert_eq!(connection.join().unwrap(), Ok(()));
}

#[gpui::test]
fn a_quit_leaves_a_socket_another_app_made_at_the_path(cx: &mut TestAppContext) {
    // Goal: an app that quits takes no socket from the app that has since taken over its
    // path, which goes on answering there.
    // Method: serve a socket, replace it with another listener's as a second app does, quit
    // the first app, and look for the socket.
    let path = scratch::directory().join("taken.sock");
    let commands = super::serve(&path).unwrap();
    cx.update(|cx| super::install(commands, cx));
    std::fs::remove_file(&path).unwrap();
    let taken = std::os::unix::net::UnixListener::bind(&path).unwrap();

    cx.quit();

    assert!(path.exists());
    drop(taken);
}

/// The local time of `second` in the words the field of the list of ranges takes.
fn clock_words(second: u64) -> String {
    let parts = crate::chart_axes::local_parts(second).unwrap();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min,
        parts.tm_sec
    )
}
