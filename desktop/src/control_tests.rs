use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, UNIX_EPOCH};

use gpui::{Entity, TestAppContext, VisualTestContext, WindowOptions};
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::Second;
use serde_json::json;

use super::{
    CommandSender, HOLD_UNCHARTED, MEASUREMENTS_OFF, SCROLL_UNMOVED, command_channel, failure,
    install, range_word,
};
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::files_projection::tests::{
    append_every_reading_of_apps, appender_start, cpu_second_at, recording_path,
};

#[path = "control_edit_tests.rs"]
mod edit;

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
    "profile-navigate cpu"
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
    let bounds = crate::charts::plot_bounds(driver.context.debug_bounds("live-cpu-plot").unwrap());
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
    // Goal: `show` shows the window as a click on the menu bar icon does, so its epoch begins as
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
fn profile_scroll_waits_for_the_chart_a_held_wheel_brings_into_view(cx: &mut TestAppContext) {
    // Goal: a chart first seen after releasing the wheel must draw its readings before the
    // sample ends. Method: wheel down a short Overview after a rebuild and count all three
    // frames, the rebuilt rows, the scroll and the newly read charts.
    let mut harness = ControlHarness::scrollable(cx);
    let driver = &mut harness.driver;
    driver
        .context
        .simulate_resize(gpui::size(gpui::px(1320.0), gpui::px(500.0)));
    driver.draw_frame();
    assert!(driver.context.debug_bounds("live-power-plot").is_none());
    driver
        .view
        .update(&mut driver.context, |page, _| page.rebuild());

    let reply = driver.profile_scroll("profile-scroll 600 300 300");

    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["sample"]["frames"], 3);
    assert!(driver.context.debug_bounds("live-power-plot").is_some());
    harness.teardown();
}

#[gpui::test]
fn profile_scroll_counts_the_frame_that_releases_the_wheel_before_the_scrolled_frame(
    cx: &mut TestAppContext,
) {
    // Goal: a wheel held while the list draws its new rows is timed from dispatch through the
    // frame that shows the scroll. Method: rebuild Overview before sending a small scroll, then
    // count the frames in the reply and check where the wheel left the list.
    let mut harness = ControlHarness::scrollable(cx);
    let driver = &mut harness.driver;
    driver.draw_frame();
    driver
        .view
        .update(&mut driver.context, |page, _| page.rebuild());

    let reply = driver.profile_scroll("profile-scroll 600 300 24");

    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["sample"]["frames"], 2);
    let top = driver
        .view
        .read_with(&driver.context, |page, _| page.list.logical_scroll_top());
    assert_eq!(top.offset_in_item, gpui::px(24.0));
    harness.teardown();
}

#[gpui::test]
fn profile_scroll_measures_an_immediate_wheel_to_its_first_frame(cx: &mut TestAppContext) {
    // Goal: a wheel that needs no hold or new readings takes one frame. Method: draw
    // Overview and scroll a short distance with its rows unchanged.
    let mut harness = ControlHarness::scrollable(cx);
    let driver = &mut harness.driver;
    driver.draw_frame();

    let reply = driver.profile_scroll("profile-scroll 600 300 24");

    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["sample"]["frames"], 1);
    harness.teardown();
}

#[gpui::test]
fn profile_scroll_refuses_a_held_wheel_clamped_at_the_bottom(cx: &mut TestAppContext) {
    // Goal: a wheel held at the end of the list answers that it moved nothing at the first
    // poll. Method: draw the end of Overview, rebuild its rows and wheel farther down.
    let mut harness = ControlHarness::scrollable(cx);
    let driver = &mut harness.driver;
    driver
        .view
        .read_with(&driver.context, |page, _| page.list.scroll_to_end());
    driver.draw_frame();
    driver
        .view
        .update(&mut driver.context, |page, _| page.rebuild());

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
fn page_answers_each_row_with_the_readings_the_window_shows(cx: &mut TestAppContext) {
    // Goal: the socket answers what a page shows as data, each row in the window's order with the
    // readings its view draws, so reading a chart takes no screenshot. Method: record two seconds
    // whose second tick reads CPU 0 busy 10% and CPU 1 busy 20% and no temperature, send page,
    // and read Overview's first two rows.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_readings_to(10_000);

    let page = harness.driver.page();

    assert_eq!(page["route"], "overview");
    assert_eq!(page["shown_second"], 10_000);
    let summary = &page["rows"][0];
    assert_eq!(summary["key"], "summary");
    assert_eq!(summary["kind"], "summary");
    assert_eq!(
        summary["cards"][0],
        json!({"label": "CPU", "reading": "Unavailable", "note": "1 missing"})
    );
    let charts = &page["rows"][1];
    assert_eq!(charts["key"], "charts-live-cpu");
    assert_eq!(charts["kind"], "charts");
    let chart = &charts["charts"][0];
    assert_eq!(chart["id"], "live-cpu");
    assert_eq!(chart["title"], "CPU activity");
    assert_eq!(chart["reading"], "15%");
    assert_eq!(
        chart["lines"],
        json!([
            {"name": "All cores", "reading": "15%", "hidden": false},
            {"name": "Performance", "reading": "10%", "hidden": false},
            {"name": "Super", "reading": "20%", "hidden": false},
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn page_shows_the_gpu_driver_s_three_utilizations_apart_from_busy(cx: &mut TestAppContext) {
    // Goal: distinguish the driver readings from the GPU's active time.
    // Method: record three different percentages and read both charts on the GPU page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.page_row("gpu", "charts");

    let activity = harness.driver.chart_card("live-gpu-activity");
    let driver = harness.driver.chart_card("live-gpu-driver");

    assert_eq!(activity["lines"][0]["name"], "Busy");
    assert_eq!(
        driver["lines"],
        json!([
            {"name": "Device", "reading": "42%", "hidden": false},
            {"name": "Renderer", "reading": "27%", "hidden": false},
            {"name": "Tiler", "reading": "18%", "hidden": false},
        ])
    );
    harness.teardown();
}

macro_rules! page_readings_case {
    ($name:ident, $route:expr, $kind:expr, $readings:expr) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a card of labelled readings answers each label with its reading at the shown
            // second, so no reading of a page takes the screen to read.
            // Method: record three seconds of every reading, open the route, send page, and read
            // the labelled readings of the route's first row of the kind.
            let mut harness = ControlHarness::setup(cx);
            harness.driver.draw_every_reading_to(10_000);

            let row = harness.driver.page_row($route, $kind);

            assert_eq!(row["readings"], $readings);
            harness.teardown();
        }
    };
}

page_readings_case!(
    page_answers_overview_s_cooling_and_battery_readings,
    "overview",
    "overview-status",
    json!([
        {"label": "SoC temperature", "reading": "44.2 °C"},
        {"label": "Fan channel 0", "reading": "1,000 rpm"},
        {"label": "Fan channel 1", "reading": "1,400 rpm"},
        {"label": "Battery charge", "reading": "75.0%"},
    ])
);
page_readings_case!(
    page_answers_the_cpu_sensor_s_temperature,
    "cpu",
    "temperature",
    json!([{"label": "CPU core sensor", "reading": "61.5 °C"}])
);
page_readings_case!(
    page_answers_the_gpu_sensor_s_temperature,
    "gpu",
    "temperature",
    json!([{"label": "GPU sensor", "reading": "52.2 °C"}])
);
page_readings_case!(
    page_answers_the_gpu_driver_details_with_the_reported_counts_and_raw_values,
    "gpu",
    "gpu-driver-details",
    json!([
        {"label": "Driver memory in use", "reading": "32 MiB"},
        {"label": "Tiled scene memory", "reading": "2 MiB"},
        {"label": "Allocated PB size (raw)", "reading": "4096"},
        {"label": "Split scenes", "reading": "Unavailable"},
        {"label": "Recoveries", "reading": "0"},
        {"label": "Last recovery time (raw)", "reading": "16777217"},
    ])
);
page_readings_case!(
    page_answers_the_mac_s_uptime,
    "cpu",
    "system-context",
    json!([{"label": "Uptime", "reading": "Unavailable"}])
);
page_readings_case!(
    page_answers_the_memory_quantities,
    "memory",
    "memory-quantities",
    json!([
        {"label": "App memory", "reading": "7.5 GiB"},
        {"label": "Wired", "reading": "2.8 GiB"},
        {"label": "Compressed", "reading": "1.4 GiB"},
        {"label": "Cached", "reading": "Unavailable"},
        {"label": "Free", "reading": "Unavailable"},
        {"label": "Memory pressure", "reading": "Critical"},
    ])
);
page_readings_case!(
    page_answers_each_fan_s_speed,
    "energy",
    "energy-cooling",
    json!([
        {"label": "Fan channel 0", "reading": "1,000 rpm"},
        {"label": "Fan channel 1", "reading": "1,400 rpm"},
    ])
);
page_readings_case!(
    page_answers_the_battery_s_details,
    "battery",
    "battery-state",
    json!([
        {"label": "Health", "reading": "Unavailable"},
        {"label": "Cycles", "reading": "Unavailable"},
        {"label": "Adapter rating", "reading": "Unavailable"},
    ])
);

#[gpui::test]
fn energy_shows_every_smc_temperature_hottest_first(cx: &mut TestAppContext) {
    // Goal: a long sensor list reaches the window in full, hottest first.
    // Method: record 257 keys in the opposite order and reveal the last row by its page key.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_smc_temperatures();

    let summary = driver.page_row("energy", "smc-temperature-summary");
    let rows = driver.rows("smc-temperatures");

    assert_eq!(
        summary["note"],
        "257 of 257 measured · Hottest first · Sample age 1.5 s"
    );
    assert_eq!(summary["age_ns"], 1_500_000_000);
    assert_eq!(summary["complete"], true);
    let readings: Vec<_> = rows
        .iter()
        .flat_map(|row| row["readings"].as_array().unwrap())
        .collect();
    assert_eq!(readings.len(), 257);
    assert_eq!(readings[0]["label"], "T256");
    assert_eq!(readings[0]["reading"], "84.0 °C");
    let last = rows.last().unwrap()["key"].as_str().unwrap();
    driver.result(&format!("reveal {last}"));
    assert!(driver.context.debug_bounds("smc:T000:20.0 °C").is_some());
    harness.teardown();
}

#[gpui::test]
fn held_smc_temperatures_report_partial_coverage_inside_a_long_range(cx: &mut TestAppContext) {
    // Goal: a summary chart still inspects the exact second and names unread sensors.
    // Method: switch to a day and hold a partial survey two seconds before the full one.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_smc_temperatures();
    driver.result("navigate energy");
    driver.result("range 1440");

    driver.result("hold 172797");
    let summary = &driver.rows("smc-temperature-summary")[0];
    let rows = driver.rows("smc-temperatures");

    assert_eq!(summary["complete"], false);
    assert_eq!(
        summary["note"],
        "Partial sensor list · 1 of 2 measured · Hottest first"
    );
    assert_eq!(
        rows[0]["readings"],
        json!([
            {"label":"TA01", "reading":"54.5 °C", "celsius":54.5},
            {"label":"0x544200FF", "reading":"Unavailable", "celsius":null},
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn pausing_at_the_latest_second_keeps_the_sensor_rows(cx: &mut TestAppContext) {
    // Goal: a selection change that reads identical data keeps every temperature on screen.
    // Method: pause at the newest tick on a day chart with a long list already displayed.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_smc_temperatures();
    driver.result("navigate energy");
    driver.result("range 1440");
    let before = driver.rows("smc-temperatures");
    assert!(!before.is_empty());

    driver.result("hold 172799");

    assert_eq!(driver.rows("smc-temperatures"), before);
    harness.teardown();
}

#[gpui::test]
fn a_hold_without_smc_temperatures_clears_the_live_list(cx: &mut TestAppContext) {
    // Goal: a missing sample cannot inherit the last visible temperatures.
    // Method: start at a full sample and step back to a tick with no survey.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_smc_temperatures();
    driver.result("navigate energy");
    assert!(!driver.rows("smc-temperatures").is_empty());

    driver.result("hold 172798");

    assert!(driver.rows("smc-temperatures").is_empty());
    assert_eq!(
        driver.rows("smc-temperature-summary")[0]["age_ns"],
        json!(null)
    );
    harness.teardown();
}

#[gpui::test]
fn energy_marks_smc_temperatures_unavailable_without_a_sample(cx: &mut TestAppContext) {
    // Goal: a recording with only peak temperatures cannot supply individual sensors.
    // Method: open Energy on a file with the peaks and ask for the temperature section.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("energy", "smc-temperature-summary");

    assert_eq!(row["note"], "Unavailable at the selected time");
    assert!(harness.driver.rows("smc-temperatures").is_empty());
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
    let sensors = |driver: &mut ControlDriver| driver.page()["rows"][0]["sensors"].clone();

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
fn page_answers_the_charts_a_card_row_draws(cx: &mut TestAppContext) {
    // Goal: a row that sets charts beside a card answers those charts too, so the state a
    // timeline shows is read with the card's readings.
    // Method: record three seconds of every reading, whose memory pressure is critical, send
    // page, and read the charts of Overview's status row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("overview", "overview-status");

    assert_eq!(row["charts"][0]["id"], "live-memory-pressure");
    assert_eq!(row["charts"][0]["reading"], "Critical");
    assert_eq!(row["charts"][1]["id"], "live-thermal");
    harness.teardown();
}

#[gpui::test]
fn pressure_at_a_held_second_can_differ_from_the_worst_in_its_span(cx: &mut TestAppContext) {
    // Goal: the timeline and the change list describe the same second.
    // Method: hold the nominal tick of a minute that also contains Sleeping.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_state_changes();
    driver.result("range 1440");
    driver.result("hold 172796");

    let rows = driver.rows("overview-status");
    let chart = &rows[0]["charts"][1];

    assert_eq!(rows[0]["states"][2]["reading"], "Nominal");
    assert_eq!(chart["reading"], "Nominal");
    assert_eq!(chart["lines"][0]["reading"], "Nominal");
    harness.teardown();
}

#[gpui::test]
fn energy_explains_a_missing_foundation_reading(cx: &mut TestAppContext) {
    // Goal: thermal pressure does not stand in for Foundation's missing verdict.
    // Method: inspect Energy on a tick with thermal pressure alone.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("energy", "summary");
    let thermal = &row["cards"][3];

    assert_eq!(thermal["label"], "Thermal state");
    assert_eq!(thermal["reading"], "Unavailable");
    assert_eq!(thermal["note"], "1 missing");
    harness.teardown();
}

#[gpui::test]
fn overview_marks_only_the_changes_recorded_at_the_held_second(cx: &mut TestAppContext) {
    // Goal: a change belongs to its tick even when the previous tick is outside the read.
    // Method: hold a simultaneous change, a steady tick and a return to zero in reverse order.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_state_changes();

    driver.result("hold 172799");
    let cooled = driver.rows("overview-status");
    driver.result("hold 172798");
    let steady = driver.rows("overview-status");
    driver.result("hold 172797");
    let hot = driver.rows("overview-status");

    assert_eq!(
        hot[0]["states"],
        json!([
            {"label":"Memory pressure","reading":"Warning","changed":true},
            {"label":"Thermal state","reading":"Fair","changed":true},
            {"label":"Thermal pressure","reading":"Sleeping","changed":true}
        ])
    );
    assert_eq!(hot[0]["charts"][1]["reading"], "Sleeping");
    assert_eq!(
        steady[0]["states"],
        json!([
            {"label":"Memory pressure","reading":"Warning","changed":false},
            {"label":"Thermal state","reading":"Fair","changed":false},
            {"label":"Thermal pressure","reading":"Sleeping","changed":false}
        ])
    );
    assert_eq!(
        cooled[0]["states"],
        json!([
            {"label":"Memory pressure","reading":"Normal","changed":true},
            {"label":"Thermal state","reading":"Fair","changed":false},
            {"label":"Thermal pressure","reading":"Sleeping","changed":false}
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_apps_a_ranking_card_lists(cx: &mut TestAppContext) {
    // Goal: a ranking card answers each App it lists with its reading, in the card's order.
    // Method: record three seconds in which Alpha uses twice the CPU time of Every, 1.2% of a
    // core against 0.6%, send page, and read Overview's CPU ranking.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("overview", "overview-rankings");

    let ranking = &row["rankings"][0];
    assert_eq!(ranking["measure"], "CPU");
    assert_eq!(ranking["notice"], json!(null));
    let entries: Vec<_> = ranking["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["app"].clone(), entry["reading"].clone()))
        .collect();
    assert_eq!(
        entries,
        [
            (json!("Alpha"), json!("1.2%")),
            (json!("Every"), json!("0.6%"))
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_share_in_use_of_each_resource(cx: &mut TestAppContext) {
    // Goal: the utilization panel answers each resource's share in use and macOS's verdicts.
    // Method: record three seconds whose Performance CPUs are 25% busy and Super CPUs 70%,
    // with 12.5 of 34.4 GB of memory and 0.7 of 2.1 GB of swap in use, send page, and read
    // Overview's analysis row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("overview", "overview-analysis");

    assert_eq!(
        row["utilization"],
        json!([
            {"name": "Performance cores", "reading": "25%"},
            {"name": "Super cores", "reading": "70%"},
            {"name": "GPU", "reading": "12%"},
            {"name": "Memory", "reading": "36%"},
            {"name": "Swap", "reading": "33%"},
        ])
    );
    assert_eq!(row["memory_pressure"], "Critical");
    assert_eq!(row["thermal_state"], "Unavailable");
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_chart_and_the_ranking_of_an_attribution_row(cx: &mut TestAppContext) {
    // Goal: a row that sets a chart by App beside its ranking answers both.
    // Method: record three seconds of two Apps, open CPU, send page, and read its CPU by app
    // row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("cpu", "app-attribution");

    assert_eq!(row["charts"][0]["id"], "live-cpu-apps");
    assert_eq!(row["charts"][0]["notice"], json!(null));
    assert_eq!(row["rankings"][0]["measure"], "CPU");
    assert_eq!(row["rankings"][0]["entries"][0]["app"], "Alpha");
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_ranking_of_the_memory_by_app_row(cx: &mut TestAppContext) {
    // Goal: Memory's row of memory by App answers the ranking card it shows.
    // Method: record three seconds of two Apps, open Memory, send page, and read the row's
    // ranking.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("memory", "memory-attribution");

    assert_eq!(row["rankings"][0]["measure"], "Memory");
    assert_eq!(row["rankings"].as_array().map(Vec::len), Some(1));
    harness.teardown();
}

#[gpui::test]
fn page_answers_each_logical_cpu_at_the_shown_second(cx: &mut TestAppContext) {
    // Goal: the CPU page's cores answer each logical CPU's busy share and the core level it
    // belongs to, and its heatmap answers how many CPUs it draws.
    // Method: record three seconds of twelve Performance CPUs 25% busy and six Super CPUs 70%
    // busy, open CPU, send page, and read its top row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("cpu", "cpu-top");

    assert_eq!(row["charts"][0]["id"], "live-cpu");
    assert_eq!(row["cores"]["notice"], json!(null));
    assert_eq!(
        row["cores"]["groups"],
        json!([
            {"title": "Performance cores · 12", "cpus": 12},
            {"title": "Super cores · 6", "cpus": 6},
        ])
    );
    assert_eq!(row["cores"]["cpus"].as_array().unwrap().len(), 18);
    assert_eq!(
        row["cores"]["cpus"][0],
        json!({"cpu": 0, "busy_percent": 25.0})
    );
    assert_eq!(
        row["cores"]["cpus"][17],
        json!({"cpu": 17, "busy_percent": 70.0})
    );
    assert_eq!(row["history"]["notice"], json!(null));
    assert_eq!(row["history"]["cpus"], 18);
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_callouts_of_the_hardware_figure(cx: &mut TestAppContext) {
    // Goal: the MacBook figure answers each callout it writes beside a component, and macOS's
    // thermal state above them.
    // Method: record three seconds whose fan 0 turns at 1,000.5 rpm and whose CPU sensor reads
    // 61.5 °C, with 12.5 billion bytes in use on a 32 GiB Mac. Read Overview's hardware row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("overview", "hardware");

    assert_eq!(row["thermal_state"], "Unavailable");
    assert_eq!(
        row["callouts"][0],
        json!({"title": "FAN 0", "reading": "1,000 rpm", "note": "Running"})
    );
    assert_eq!(row["callouts"][2]["title"], "CPU");
    assert_eq!(row["callouts"][2]["reading"], "61.5 °C");
    assert_eq!(
        row["callouts"][4],
        json!({"title": "MEMORY", "reading": "11.6 GiB in use", "note": "32 GiB installed"})
    );
    assert_eq!(row["failures"], json!([]));
    let reference = harness.driver.page_row("computer", "disclosure");
    assert_eq!(reference["section"], "computer-reference");
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_app_the_apps_page_shows(cx: &mut TestAppContext) {
    // Goal: the App picker's row answers the App the page shows, the line beside the picker,
    // that the picker is closed and that Find process shows beside it.
    // Method: record three seconds of two Apps, open Apps, which shows the busier Alpha, send
    // page, and read the picker's row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("apps", "app-selector");

    assert_eq!(row["label"], "Alpha");
    assert_eq!(row["open"], false);
    assert_eq!(row["find_process"], true);
    let context = row["context"].as_str().unwrap();
    assert!(context.starts_with("1 process group at "), "{context}");
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_headings_of_the_process_group_table(cx: &mut TestAppContext) {
    // Goal: the process group table's heading row answers each column's heading in order.
    // Method: record three seconds of two Apps, open Apps, send page, and read the heading row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("apps", "executable-columns");

    assert_eq!(
        row["headings"],
        json!([
            "Process group",
            "Instances",
            "CPU",
            "Resident",
            "Footprint",
            "Disk I/O",
            "Power",
            "Wakeups/s",
            "Threads",
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn page_answers_each_process_group_of_the_app(cx: &mut TestAppContext) {
    // Goal: a row of the process group table answers the group's name, how many processes it
    // stands for, whether the histories show it and each column's reading.
    // Method: record three seconds in which Alpha runs one process, alpha, whose every reading
    // of the third second is six million, so it reads and writes six megabytes each, open Apps,
    // send page, and read the table's first row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("apps", "executable");

    assert_eq!(row["name"], "alpha");
    assert_eq!(row["instances"], 1);
    assert_eq!(row["selected"], false);
    assert_eq!(
        row["readings"],
        json!([
            {"label": "CPU", "reading": "1.2%"},
            {"label": "Resident", "reading": "5.7 MiB"},
            {"label": "Footprint", "reading": "5.7 MiB"},
            {"label": "Disk I/O", "reading": "12.0 MB/s"},
            {"label": "Power", "reading": "6 mW"},
            {"label": "Wakeups/s", "reading": "6,000,000.0"},
            {"label": "Threads", "reading": "6,000,000"},
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn a_held_process_group_keeps_small_memory_readings_distinct_from_zero(cx: &mut TestAppContext) {
    // Hold the middle second, when Alpha's one process has four million bytes in both
    // memory columns. Writing either in hundredths of a GiB would show zero.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");

    harness.driver.result("hold 9999");
    let groups = harness.driver.rows("executable");

    assert_eq!(groups[0]["name"], "alpha");
    assert_eq!(groups[0]["readings"][1]["reading"], "3.8 MiB");
    assert_eq!(groups[0]["readings"][2]["reading"], "3.8 MiB");
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_process_group_the_histories_show(cx: &mut TestAppContext) {
    // Goal: the Process group picker's row answers the group the histories show, the line
    // beside the picker and that the picker is closed.
    // Method: record three seconds of two Apps, open Apps, where no group is picked, send page,
    // and read the picker's row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("apps", "process-group-bar");

    assert_eq!(row["selected"], "All process groups");
    assert_eq!(row["state"], "Process histories · grouped by name, not PID");
    assert_eq!(row["open"], false);
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_note_on_process_grouping(cx: &mut TestAppContext) {
    // Goal: the control under the process group table answers its label and the note it shows,
    // which says how much of the App the groups cover.
    // Method: record three seconds in which Alpha runs one process, open Apps, send page, and
    // read the control's row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let row = harness.driver.page_row("apps", "process-grouping-about");

    assert_eq!(row["label"], "About process grouping and snapshot coverage");
    assert_eq!(
        row["help"],
        "Process groups gather the selected App's processes by executable name, so a row may \
         stand for several processes and is not a PID. * marks a subtotal when readings are \
         incomplete. At this second the recording holds 1 process of the App, of which the table \
         covers 1."
    );
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_mac_the_computer_page_describes(cx: &mut TestAppContext) {
    // Goal: the Computer page's card answers the Mac it describes and each specification.
    // Method: record two seconds whose facts name no model, chip or memory. Ask both pages
    // about the hardware and check that Computer still shows each unavailable specification.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_readings_to(10_000);

    harness.driver.page_row("overview", "summary");
    let overview = harness.driver.page();
    assert!(
        overview["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["kind"] != "hardware" && row["title"] != "MacBook")
    );
    let row = harness.driver.page_row("computer", "inventory");
    assert_eq!(harness.driver.page()["rows"].as_array().unwrap().len(), 1);

    assert_eq!(row["title"], "This Mac");
    assert_eq!(row["note"], "Current hardware inventory");
    assert_eq!(
        row["readings"],
        json!([
            {"label": "Model identifier", "reading": "Unavailable"},
            {"label": "Chip", "reading": "Unavailable"},
            {"label": "CPU", "reading": "Unavailable"},
            {"label": "GPU", "reading": "Unavailable"},
            {"label": "Memory", "reading": "Unavailable"},
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn chart_answers_every_point_a_chart_draws_across_its_range(cx: &mut TestAppContext) {
    // Goal: one command answers each point a chart draws, with the seconds it stands for and
    // each line's reading there, so the shape of a line is read without the screen.
    // Method: record three seconds whose twelve Performance CPUs are 25% busy and six Super
    // CPUs 70%, which is 40% of all eighteen, the first of them a run's first tick, which has
    // no rate, and send chart with the CPU chart's name.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let chart = harness.driver.result("chart live-cpu");

    assert_eq!(chart["title"], "CPU activity");
    assert_eq!(chart["lines"], json!(["All cores", "Performance", "Super"]));
    assert_eq!(
        chart["points"],
        json!([
            {
                "first_second": 9_998,
                "last_second": 9_998,
                "readings": ["Unavailable", "Unavailable", "Unavailable"],
            },
            {"first_second": 9_999, "last_second": 9_999, "readings": ["40%", "25%", "70%"]},
            {"first_second": 10_000, "last_second": 10_000, "readings": ["40%", "25%", "70%"]},
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn chart_answers_each_cell_of_a_chart_of_states(cx: &mut TestAppContext) {
    // Goal: the chart command answers a chart of states by the state each second shows, as it
    // answers a line chart by its readings.
    // Method: record three seconds whose memory pressure is critical, send chart with the
    // memory pressure chart's name, and read the newest three cells of the range.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let chart = harness.driver.result("chart live-memory-pressure");

    assert_eq!(chart["kind"], "timeline");
    let cells = chart["points"].as_array().unwrap();
    assert_eq!(
        cells[cells.len() - 3..],
        [
            json!({"first_second": 9_998, "last_second": 9_998, "readings": ["Critical"]}),
            json!({"first_second": 9_999, "last_second": 9_999, "readings": ["Critical"]}),
            json!({"first_second": 10_000, "last_second": 10_000, "readings": ["Critical"]}),
        ]
    );
    harness.teardown();
}

#[gpui::test]
fn chart_refuses_a_chart_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: asking for a chart the page lacks fails by name, so a misspelt chart is not read
    // as an empty one.
    // Method: record three seconds, stay on Overview, and send chart with a name no chart has.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("chart live-nothing").unwrap();

    assert_eq!(
        reply,
        r#"{"ok":false,"error":"the page shows no chart live-nothing"}"#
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
    range_takes_a_minute: 1 => Some(crate::time_range::Range::minutes(1));
    range_takes_the_longest_a_recording_keeps:
        RANGE_MINUTES_MAX => Some(crate::time_range::Range::minutes(RANGE_MINUTES_MAX));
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

#[gpui::test]
fn picker_opens_the_app_picker(cx: &mut TestAppContext) {
    // Goal: picker app opens the App picker, as a press on it does, over a row for each App of
    // the shown second.
    // Method: record three seconds of two Apps, open Apps, send picker app, and read from page
    // that the picker is open and how many Apps it lists.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");

    harness.driver.result("picker app");

    assert_eq!(harness.driver.rows("app-selector")[0]["open"], true);
    assert_eq!(harness.driver.rows("app").len(), 2);
    harness.teardown();
}

#[gpui::test]
fn page_answers_the_search_and_headings_of_the_open_app_picker(cx: &mut TestAppContext) {
    // Goal: the open App picker's heading row answers its search, the line beside it and each
    // heading, the one the Apps are sorted by with its arrow.
    // Method: record three seconds of two Apps, open Apps and its picker, send page, and read
    // the heading row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("picker app");

    let row = &harness.driver.rows("app-columns")[0];

    assert_eq!(row["search"], "");
    assert_eq!(row["count"], "2 Apps");
    assert_eq!(
        row["headings"],
        json!([
            "App",
            "Members",
            "CPU % \u{2193}",
            "Resident",
            "Footprint",
            "Power",
            "Energy",
            "Disk I/O",
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn page_answers_each_app_the_open_picker_lists(cx: &mut TestAppContext) {
    // Goal: each row of the open App picker answers its App's key and name, whether the page
    // shows it, whether Return opens it, and each column's reading, the busiest App first.
    // Method: record three seconds of two Apps, Alpha twice as busy, open Apps and its picker,
    // send page, and read the App rows.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("picker app");

    let rows = harness.driver.rows("app");

    assert_eq!(rows[0]["name"], "Alpha");
    assert_eq!(rows[0]["selected"], true);
    assert_eq!(rows[0]["highlighted"], true);
    assert_eq!(
        rows[0]["readings"][1],
        json!({"label": "CPU %", "reading": "1.2%"})
    );
    assert_eq!(rows[1]["name"], "Every");
    assert_eq!(rows[1]["selected"], false);
    assert_eq!(rows[1]["highlighted"], false);
    assert_eq!(
        rows[1]["readings"][1],
        json!({"label": "CPU %", "reading": "0.6%"})
    );
    harness.teardown();
}

#[gpui::test]
fn picker_closes_the_open_picker(cx: &mut TestAppContext) {
    // Goal: picker none closes the picker that is open, so the page lists no App to choose.
    // Method: record three seconds of two Apps, open Apps and its picker, send picker none, and
    // read from page that the picker is closed and lists no App.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("picker app");

    harness.driver.result("picker none");

    assert_eq!(harness.driver.rows("app-selector")[0]["open"], false);
    assert_eq!(harness.driver.rows("app").len(), 0);
    harness.teardown();
}

#[gpui::test]
fn picker_refuses_a_picker_no_page_has(cx: &mut TestAppContext) {
    // Goal: picker refuses a word that names no picker, and says which words do.
    // Method: send picker with such a word and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("picker range");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"picker must be app, process-group or none, not range"}"#)
    );
    harness.teardown();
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
        "menu-bar wave", "menu-bar takes click or pick TITLE, not \"wave\"";
}

#[gpui::test]
fn picker_opens_the_process_group_picker_over_its_choices(cx: &mut TestAppContext) {
    // Goal: picker process-group opens the Process group picker, and page then answers the
    // choices it lists, every group first and then each group of the App.
    // Method: record three seconds of two Apps, open Apps, which shows Alpha and its one group,
    // send picker process-group, and read the picker's row from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");

    harness.driver.result("picker process-group");

    let row = &harness.driver.rows("process-group-bar")[0];
    assert_eq!(row["open"], true);
    assert_eq!(row["choices"], json!(["All process groups", "alpha"]));
    harness.teardown();
}

#[gpui::test]
fn sort_apps_sorts_the_open_picker_by_a_column(cx: &mut TestAppContext) {
    // Goal: sort-apps sorts the open picker's Apps as a press on the column's heading does, so
    // a second press on the column they are sorted by lists the least first.
    // Method: record three seconds of two Apps, Alpha twice as busy, open Apps and its picker,
    // which lists the busiest first, send sort-apps cpu, and read the headings and Apps.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("picker app");

    harness.driver.result("sort-apps cpu");

    assert_eq!(
        harness.driver.rows("app-columns")[0]["headings"][2],
        "CPU % \u{2191}"
    );
    let rows = harness.driver.rows("app");
    assert_eq!(rows[0]["name"], "Every");
    assert_eq!(rows[1]["name"], "Alpha");
    harness.teardown();
}

#[gpui::test]
fn sort_apps_refuses_while_the_app_picker_is_closed(cx: &mut TestAppContext) {
    // Goal: sort-apps refuses while the page shows no heading to press, and says how to show
    // them.
    // Method: record three seconds of two Apps, open Apps, whose picker starts closed, send
    // sort-apps, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");

    let reply = harness.driver.send("sort-apps cpu");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the App picker is closed; open it with picker app"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn search_apps_lists_only_the_apps_its_text_names(cx: &mut TestAppContext) {
    // Goal: search-apps types its text into the open picker's search field, so the picker lists
    // only the Apps whose name contains it and says how many match.
    // Method: record three seconds of Alpha and Every, open Apps and its picker, send
    // search-apps with part of Every's name, and read the search, its count and the Apps.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("picker app");

    harness.driver.result("search-apps ver");

    let columns = &harness.driver.rows("app-columns")[0];
    assert_eq!(columns["search"], "ver");
    assert_eq!(columns["count"], "1 App matches");
    let rows = harness.driver.rows("app");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["name"], "Every");
    harness.teardown();
}

#[gpui::test]
fn open_app_shows_the_app_the_picker_lists_under_a_key(cx: &mut TestAppContext) {
    // Goal: open-app shows the App with its key and closes the picker, as a press on the App's
    // row does.
    // Method: record three seconds of Alpha and Every, open Apps, which shows Alpha, and its
    // picker, send open-app with the key Every's row answers, and read the picker's row.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("picker app");
    let every = harness.driver.rows("app")[1]["app"].clone();

    harness
        .driver
        .result(&format!("open-app {}", every.as_str().unwrap()));

    let selector = &harness.driver.rows("app-selector")[0];
    assert_eq!(selector["label"], "Every");
    assert_eq!(selector["open"], false);
    harness.teardown();
}

#[gpui::test]
fn open_app_refuses_an_app_the_picker_does_not_list(cx: &mut TestAppContext) {
    // Goal: open-app refuses a key no row of the open picker has, since no press reaches such
    // an App.
    // Method: record three seconds of two Apps, open Apps and its picker, send open-app with a
    // key of neither, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("picker app");

    let reply = harness.driver.send("open-app bundle:00");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the App picker lists no App bundle:00"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn pick_process_group_shows_the_histories_of_one_group(cx: &mut TestAppContext) {
    // Goal: pick-process-group shows the histories of the group with its key, as a press on the
    // group's choice does, and its word all shows every group again.
    // Method: record three seconds of two Apps, open Apps, which shows every group of Alpha,
    // send pick-process-group with the key the group's row answers and then with all, and read
    // what the picker names after each.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    let group = harness.driver.rows("executable")[0]["group"].clone();

    harness
        .driver
        .result(&format!("pick-process-group {}", group.as_str().unwrap()));
    let picked = harness.driver.rows("process-group-bar")[0]["selected"].clone();
    harness.driver.result("pick-process-group all");
    let every = harness.driver.rows("process-group-bar")[0]["selected"].clone();

    assert_eq!(picked, "alpha");
    assert_eq!(every, "All process groups");
    harness.teardown();
}

#[gpui::test]
fn pick_process_group_refuses_a_group_the_page_does_not_list(cx: &mut TestAppContext) {
    // Goal: pick-process-group refuses a key no group of the shown App has, since the picker
    // offers no such choice.
    // Method: record three seconds of two Apps, open Apps, send pick-process-group with a key
    // of no group, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");

    let reply = harness.driver.send("pick-process-group no such group");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the page lists no process group no such group"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn section_folds_and_unfolds_a_section_of_the_page(cx: &mut TestAppContext) {
    // Goal: section closes a section and opens it again, as presses on its heading do, so its
    // rows leave the page and come back.
    // Method: record three seconds of every reading, open Memory, whose quantities start
    // unfolded, send section closed and then open, and count the quantities' rows after each.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate memory");

    harness.driver.result("section memory-quantities closed");
    let folded = harness.driver.rows("memory-quantities").len();
    let expanded = harness.driver.rows("disclosure")[0]["expanded"].clone();
    harness.driver.result("section memory-quantities open");
    let unfolded = harness.driver.rows("memory-quantities").len();

    assert_eq!(folded, 0);
    assert_eq!(expanded, false);
    assert_eq!(unfolded, 1);
    harness.teardown();
}

#[gpui::test]
fn section_refuses_a_section_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: section refuses a section whose heading the page does not show, since no press
    // reaches it.
    // Method: record three seconds of every reading, open Memory, send section with a section
    // of the Computer page, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate memory");

    let reply = harness.driver.send("section computer-reference closed");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the page shows no section computer-reference"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn line_hides_and_shows_a_line_of_a_chart(cx: &mut TestAppContext) {
    // Goal: line hides a line of a chart and shows it again, as presses on its legend entry do.
    // Method: record three seconds of every reading, open CPU, send line hidden and then shown
    // with the first line of the CPU chart, and read from page whether the line is hidden after
    // each.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");
    let name = harness.driver.chart_card("live-cpu")["lines"][0]["name"].clone();
    let name = name.as_str().unwrap();

    harness
        .driver
        .result(&format!("line live-cpu hidden {name}"));
    let hidden = harness.driver.chart_card("live-cpu")["lines"][0]["hidden"].clone();
    harness
        .driver
        .result(&format!("line live-cpu shown {name}"));
    let shown = harness.driver.chart_card("live-cpu")["lines"][0]["hidden"].clone();

    assert_eq!(hidden, true);
    assert_eq!(shown, false);
    harness.teardown();
}

#[gpui::test]
fn line_refuses_a_line_the_chart_does_not_draw(cx: &mut TestAppContext) {
    // Goal: line refuses a name no line of the chart has, since its legend has no such entry.
    // Method: record three seconds of every reading, open CPU, send line with such a name, and
    // read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    let reply = harness.driver.send("line live-cpu hidden No such line");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the chart live-cpu draws no line No such line"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn chart_refuses_a_chart_of_a_folded_section(cx: &mut TestAppContext) {
    // Goal: chart refuses a chart the page holds and does not draw, as inside a folded section,
    // so it answers only what a person at the window can read.
    // Method: record three seconds of every reading, open Energy, fold the section that holds
    // the power breakdown, send chart with that chart's id, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate energy");
    harness.driver.result("section energy-context open");
    harness.driver.result("chart live-power-breakdown");
    harness.driver.result("section energy-context closed");

    let reply = harness.driver.send("chart live-power-breakdown");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the page shows no chart live-power-breakdown"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn table_opens_the_data_table_of_a_chart(cx: &mut TestAppContext) {
    // Goal: table opens a chart's Data table, as a press on the chart's Data button does, and
    // page then answers the table: its chart, its headings and a row for each line, with the
    // second its highest reading was read at.
    // Method: record three seconds of every reading, whose CPU chart reads the same at the last
    // two, so the earlier of them is its highest, open CPU, send table with the chart's id, and
    // read the table from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    harness.driver.result("table live-cpu");

    let table = harness.driver.page()["table"].clone();
    assert_eq!(table["chart"], "live-cpu");
    assert_eq!(table["headings"][3], "Peak");
    assert_eq!(table["rows"].as_array().unwrap().len(), 3);
    assert_eq!(table["rows"][0]["cells"][3], "40%");
    assert_eq!(table["rows"][0]["highest_second"], 9_999);
    assert_eq!(table["rows"][0]["highest_tick"]["second"], 9_999);
    let detail = table["rows"][0]["detail"].as_str().unwrap();
    assert!(detail.contains("Latest 40%"), "{detail}");
    harness.teardown();
}

#[gpui::test]
fn the_network_table_describes_the_range_shown(cx: &mut TestAppContext) {
    // Open the table over a day so the default fifteen minutes would mislabel its peaks.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("range 1440");

    driver.result("table live-network");

    let page = driver.page();
    assert_eq!(page["range_minutes"], 1440);
    let help = page["table"]["help"].as_str().unwrap();
    assert!(help.contains("the range shown"), "{help}");
    harness.teardown();
}

#[gpui::test]
fn table_closes_the_open_data_table(cx: &mut TestAppContext) {
    // Goal: table none closes the open Data table, as a press on its Close button does.
    // Method: record three seconds of every reading, open CPU and the CPU chart's Data table,
    // send table none, and read from page that no table is open.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");
    harness.driver.result("table live-cpu");

    harness.driver.result("table none");

    assert_eq!(harness.driver.page()["table"], json!(null));
    harness.teardown();
}

#[gpui::test]
fn hold_highest_holds_the_highest_reading_of_a_row_of_the_data_table(cx: &mut TestAppContext) {
    // Goal: hold-highest holds the second a row's highest reading was read at and closes the
    // table, as a press on the row's Peak time does.
    // Method: record three seconds of every reading, open CPU and the CPU chart's Data table,
    // send hold-highest with the name of its first row, and read the held second and the table
    // from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");
    harness.driver.result("table live-cpu");
    let name = harness.driver.page()["table"]["rows"][0]["cells"][0].clone();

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
    // Method: record three seconds of every reading, open CPU, send hold-highest, and read the
    // reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    let reply = harness.driver.send("hold-highest Total");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"no Data table is open; open one with table PANEL_ID"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn settings_opens_settings_and_page_answers_what_it_shows(cx: &mut TestAppContext) {
    // Goal: settings opens Settings, as a press on its item of the sidebar does, and page then
    // answers each setting the page shows, which it leaves null while Settings is closed.
    // Method: open a window over a recording that keeps the default period, read that page
    // answers no settings, send settings, and read the settings from page.
    let mut harness = ControlHarness::setup(cx);
    let closed = harness.driver.page()["settings"].clone();

    harness.driver.result("settings");

    let settings = harness.driver.page()["settings"].clone();
    assert_eq!(closed, json!(null));
    assert_eq!(
        settings["animate_fans"],
        json!({"reading": "Off", "resets": false, "notice": null})
    );
    assert_eq!(
        settings["retention"],
        json!({
            "period": "1 day",
            "amount": 1,
            "unit": "Days",
            "changeable": true,
            "notice": null,
            "cleanup": null,
        })
    );
    harness.teardown();
}

#[gpui::test]
fn state_reports_the_plot_edges_and_value_limits(cx: &mut TestAppContext) {
    // Locate the CPU plot on a live page and read its fixed percentage axis.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    let state = harness.driver.result("state");

    let plot = &state["plot_axes"]["live-cpu"];
    assert_eq!(plot["limits"]["left"], json!([0.0, 100.0]));
    assert!(plot["left"].as_f64().unwrap() < plot["right"].as_f64().unwrap());
    harness.teardown();
}

#[gpui::test]
fn reduced_motion_leaves_the_readings_available(cx: &mut TestAppContext) {
    // Compare the same chart with animation suppressed and with the system preference restored.
    let mut harness = ControlHarness::setup(cx);
    let chart = harness.driver.result("chart live-cpu");

    harness.driver.result("reduce-motion on");

    let state = harness.driver.result("state");
    assert_eq!(state["reduce_motion"], true);
    assert_eq!(state["sliding_seconds"], serde_json::json!({}));
    assert_eq!(harness.driver.result("chart live-cpu"), chart);
    harness.driver.result("reduce-motion off");
    harness.teardown();
}

#[gpui::test]
fn animate_fans_turns_the_setting_on(cx: &mut TestAppContext) {
    // Goal: animate-fans on leaves the Animate fans switch on, as a press on the switch does,
    // so the control that resets it shows, with the notice of a window that keeps no preferences.
    // Method: open Settings in a window that keeps no preferences, send animate-fans on twice,
    // since the command names a state and a second press would turn the switch off again, and
    // read the setting from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");

    harness.driver.result("animate-fans on");
    harness.driver.result("animate-fans on");

    assert_eq!(
        harness.driver.page()["settings"]["animate_fans"],
        json!({
            "reading": "On",
            "resets": true,
            "notice": "Preferences are unavailable. This change applies to this session only.",
        })
    );
    harness.teardown();
}

#[gpui::test]
fn animate_fans_resets_the_setting(cx: &mut TestAppContext) {
    // Goal: animate-fans reset puts the setting back to its default, as a press on the control
    // that resets it does, after which the page shows no such control.
    // Method: open Settings, turn the fans on, send animate-fans reset, and read the setting
    // from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");
    harness.driver.result("animate-fans on");

    harness.driver.result("animate-fans reset");

    let fans = harness.driver.page()["settings"]["animate_fans"].clone();
    assert_eq!(fans["reading"], "Off");
    assert_eq!(fans["resets"], false);
    harness.teardown();
}

#[gpui::test]
fn animate_fans_refuses_a_reset_the_page_does_not_offer(cx: &mut TestAppContext) {
    // Goal: animate-fans reset refuses while the setting is at its default, since the page
    // shows the control that resets it only away from the default.
    // Method: open Settings, whose fans start at their default, send animate-fans reset, and
    // read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");

    let reply = harness.driver.send("animate-fans reset");

    assert_eq!(
        reply.as_deref(),
        Some(
            r#"{"ok":false,"error":"Animate fans is at its default, so the page shows no reset"}"#
        )
    );
    harness.teardown();
}

#[gpui::test]
fn animate_fans_refuses_while_settings_is_closed(cx: &mut TestAppContext) {
    // Goal: animate-fans refuses while the window shows a page other than Settings, and says
    // how to open it.
    // Method: open a window on Overview, send animate-fans on, and read the reply and that the
    // fans stay still.
    let mut harness = ControlHarness::setup(cx);

    let reply = harness.driver.send("animate-fans on");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"Settings is closed; open it with settings"}"#)
    );
    assert_eq!(harness.driver.result("state")["animate_fans"], false);
    harness.teardown();
}

#[gpui::test]
fn retention_keeps_readings_for_longer(cx: &mut TestAppContext) {
    // Goal: retention more adds one to the period's amount and saves it to the recording, as a
    // press on the control after the amount does.
    // Method: open Settings over a recording that keeps the default period of a day, send
    // retention more, leave Settings and open it again, which reads the period the recording
    // holds, and read the period from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");

    harness.driver.result("retention more");

    harness.driver.result("navigate overview");
    harness.driver.result("settings");
    let retention = harness.driver.page()["settings"]["retention"].clone();
    assert_eq!(retention["period"], "2 days");
    assert_eq!(retention["amount"], 2);
    harness.teardown();
}

#[gpui::test]
fn retention_keeps_readings_for_less(cx: &mut TestAppContext) {
    // Goal: retention less takes one from the period's amount, as a press on the control before
    // the amount does.
    // Method: open Settings, lengthen the default period of a day to two, send retention less,
    // and read the period from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.result("settings");
    harness.driver.result("retention more");

    harness.driver.result("retention less");

    assert_eq!(
        harness.driver.page()["settings"]["retention"]["period"],
        "1 day"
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
            "notice": null,
            "cleanup": null,
        })
    );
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
            "{\"ok\":false,\"error\":\"retention takes less, more, minutes, hours or days, \
             not weeks\"}"
        )
    );
    harness.teardown();
}

#[gpui::test]
fn retention_refuses_while_settings_is_closed(cx: &mut TestAppContext) {
    // Goal: retention refuses while the window shows a page other than Settings, and leaves the
    // recording's period as it was.
    // Method: open a window on Overview, send retention more, read the reply, then open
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
    // Method: record three seconds of every reading, whose CPU chart has no reading at the first,
    // open CPU, send hover with the chart's id and the first second, and read the second and the
    // chart's reading from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    harness.driver.result("hover live-cpu 9998");

    let page = harness.driver.page();
    assert_eq!(page["hover_second"], 9_998);
    assert_eq!(page["held_second"], json!(null));
    let chart = harness.driver.chart_card("live-cpu");
    assert_eq!(chart["lines"][0]["reading"], "Unavailable");
    harness.teardown();
}

#[gpui::test]
fn hover_reaches_the_pressure_timeline(cx: &mut TestAppContext) {
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("reveal overview-status");
    driver.draw_frame();

    driver.result("hover live-memory-pressure 9999");

    assert_eq!(driver.page()["hover_second"], 9_999);
    harness.teardown();
}

#[gpui::test]
fn hover_uses_the_axis_drawn_before_the_latest_read(cx: &mut TestAppContext) {
    // Let Live advance between drawing a frame and moving the pointer over it.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("navigate cpu");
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
            super::actions::execute(&["hover", "live-cpu", "10003"], &driver.view, window, cx);
        assert_eq!(
            unseen.unwrap_err(),
            "the chart live-cpu has not drawn second 10003 yet"
        );
        super::actions::execute(&["hover", "live-cpu", "9999"], &driver.view, window, cx).unwrap();
        assert_eq!(driver.view.read(cx).reading_target().unwrap().second, 9_999);
    });
    harness.teardown();
}

#[gpui::test]
fn hover_leaves_the_chart(cx: &mut TestAppContext) {
    // Goal: hover none ends the hover, as the pointer leaving the chart does, so the page shows
    // the newest second's readings again.
    // Method: record three seconds of every reading, open CPU, hover the CPU chart's first
    // second, send hover none, and read the second and the chart's reading from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");
    harness.driver.result("hover live-cpu 9998");

    harness.driver.result("hover none");

    assert_eq!(harness.driver.page()["hover_second"], json!(null));
    let chart = harness.driver.chart_card("live-cpu");
    assert_eq!(chart["lines"][0]["reading"], "40%");
    harness.teardown();
}

#[gpui::test]
fn hover_refuses_a_second_the_chart_does_not_show(cx: &mut TestAppContext) {
    // Goal: hover refuses a second outside the range the charts show, and names that range.
    // Method: record three seconds of every reading, open CPU, whose charts show the fifteen
    // minutes up to second 10,000, send hover with a later second, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    let reply = harness.driver.send("hover live-cpu 10001");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the charts show seconds 9101 to 10000, not 10001"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn hover_refuses_a_chart_the_window_does_not_draw(cx: &mut TestAppContext) {
    // Goal: hover refuses a chart the page has below what the window draws, since the pointer
    // reaches no plot there, and says how to bring its row into view.
    // Method: record three seconds of every reading, make the window too short to draw the last
    // row of Overview, send hover with that row's chart, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("resize 900 400");

    let reply = harness.driver.send("hover live-correlation 9999");

    assert_eq!(
        reply.as_deref(),
        Some(
            "{\"ok\":false,\"error\":\"the window does not draw the chart live-correlation; \
             bring it into view with reveal overview-analysis\"}"
        )
    );
    harness.teardown();
}

#[gpui::test]
fn hover_reaches_a_chart_brought_into_view(cx: &mut TestAppContext) {
    // Goal: hover reaches a chart once reveal has brought its row into the window.
    // Method: record three seconds of every reading, make the window too short to draw the last
    // row of Overview, reveal that row, send hover with its chart, and read the hovered second
    // from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("resize 900 400");
    harness.driver.result("reveal overview-analysis");

    harness.driver.result("hover live-correlation 9999");

    assert_eq!(harness.driver.page()["hover_second"], 9_999);
    harness.teardown();
}

#[gpui::test]
fn hover_refuses_a_chart_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: hover refuses a chart no row of the page draws.
    // Method: record three seconds of every reading, open CPU, send hover with the id of a
    // chart of the Memory page, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    let reply = harness.driver.send("hover live-memory-quantities 9999");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"the page shows no chart live-memory-quantities"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn hold_holds_a_second_on_every_page(cx: &mut TestAppContext) {
    // Goal: hold holds a second, as a click on that second of a chart does, so every page shows
    // its readings until the latest reading lets go.
    // Method: record three seconds of every reading, whose CPU chart has no reading at the first,
    // open CPU, send hold with the first second, open Overview, and read the held second and
    // the CPU chart's reading from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    harness.driver.result("hold 9998");

    harness.driver.result("navigate overview");
    assert_eq!(harness.driver.page()["held_second"], 9_998);
    let chart = harness.driver.chart_card("live-cpu");
    assert_eq!(chart["lines"][0]["reading"], "Unavailable");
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
    // Method: record three seconds of every reading, open CPU, send drag-range with the CPU
    // chart's id and two seconds a hundred apart, and read the range's seconds from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    harness.driver.result("drag-range live-cpu 9800 9900");

    let page = harness.driver.page();
    assert_eq!(page["first_second"], 9_800);
    assert_eq!(page["last_second"], 9_900);
    harness.teardown();
}

#[gpui::test]
fn drag_range_refuses_a_stretch_too_short_to_show(cx: &mut TestAppContext) {
    // Goal: drag-range refuses a stretch shorter than the shortest range, which a drag over a
    // chart leaves as it was, and says how short a range may be.
    // Method: record three seconds of every reading, open CPU, send drag-range over four
    // seconds, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    let reply = harness.driver.send("drag-range live-cpu 9800 9803");

    assert_eq!(
        reply.as_deref(),
        Some(r#"{"ok":false,"error":"a range shows at least 5 seconds, not 4"}"#)
    );
    harness.teardown();
}

#[gpui::test]
fn step_shows_the_second_beside_the_one_shown(cx: &mut TestAppContext) {
    // Goal: step back shows the second before the one the charts show, as a Left arrow on a
    // chart does, and step forward the one after it.
    // Method: record three seconds of every reading, whose CPU chart has no reading at the first,
    // open CPU, send step back twice and step forward once, and read the stepped second and the
    // chart's reading from page after each.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    harness.driver.result("step back");
    harness.driver.result("step back");
    let back = harness.driver.page();
    let back_reading = harness.driver.chart_card("live-cpu")["lines"][0]["reading"].clone();
    harness.driver.result("step forward");
    let forward = harness.driver.page();

    assert_eq!(back["step_second"], 9_998);
    assert!(back["hover_second"].is_null());
    assert_eq!(back_reading, "Unavailable");
    assert_eq!(forward["step_second"], 9_999);
    harness.teardown();
}

#[gpui::test]
fn step_hold_holds_the_second_a_step_shows(cx: &mut TestAppContext) {
    // Goal: step hold holds the second a step shows, as Enter on a chart does.
    // Method: record three seconds of every reading, open CPU, step back once, send step hold,
    // and read the held second and the stepped second from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");
    harness.driver.result("step back");

    harness.driver.result("step hold");

    let page = harness.driver.page();
    assert_eq!(page["held_second"], 9_999);
    assert!(page["step_second"].is_null());
    harness.teardown();
}

#[gpui::test]
fn step_end_leaves_the_second_a_step_shows(cx: &mut TestAppContext) {
    // Goal: step end leaves the second a step shows, as Escape on a chart does, so the page
    // shows the newest second again and holds none.
    // Method: record three seconds of every reading, open CPU, step back twice to the second
    // the CPU chart has no reading at, send step end, and read page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");
    harness.driver.result("step back");
    harness.driver.result("step back");

    harness.driver.result("step end");

    let page = harness.driver.page();
    assert!(page["step_second"].is_null());
    assert!(page["held_second"].is_null());
    let chart = harness.driver.chart_card("live-cpu");
    assert_eq!(chart["lines"][0]["reading"], "40%");
    harness.teardown();
}

#[gpui::test]
fn step_refuses_to_hold_or_end_a_step_the_charts_do_not_show(cx: &mut TestAppContext) {
    // Goal: step hold and step end refuse while the charts show no step, as Enter and Escape
    // on a chart then do nothing.
    // Method: record three seconds of every reading, open CPU, and read the reply to each
    // command sent with no step before it.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");

    let hold = harness.driver.send("step hold");
    let end = harness.driver.send("step end");

    let refusal = r#"{"ok":false,"error":"the charts show no step"}"#;
    assert_eq!(hold.as_deref(), Some(refusal));
    assert_eq!(end.as_deref(), Some(refusal));
    harness.teardown();
}

#[gpui::test]
fn step_refuses_a_window_that_draws_no_chart(cx: &mut TestAppContext) {
    // Goal: step back refuses while the window draws no chart to step along, as Computer
    // draws none.
    // Method: record three seconds of every reading, open Computer, send step back, and read
    // the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate computer");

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
        Some(
            "{\"ok\":false,\"error\":\"unknown step \\\"sideways\\\"; use back, forward, hold \
             or end\"}"
        )
    );
    harness.teardown();
}

#[gpui::test]
fn both_ends_of_a_day_leave_room_to_resume_live(cx: &mut TestAppContext) {
    // At a narrow width, show an interval crossing local midnight and locate Live.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(179_999);
    driver.result("range 1440");
    driver.result("range at 179998");
    driver
        .context
        .simulate_resize(gpui::size(gpui::px(560.0), gpui::px(600.0)));
    driver.context.run_until_parked();
    let latest = driver.context.debug_bounds("source-follow:Live").unwrap();
    assert!(latest.right() <= gpui::px(560.0), "{latest:?}");
    harness.teardown();
}

#[gpui::test]
fn short_summary_navigation_stops_at_the_newest_recorded_second(cx: &mut TestAppContext) {
    // The last ten-second span ends seven seconds after the last tick.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_802);
    driver.result("navigate apps");
    driver.result("range 60");
    driver
        .context
        .simulate_resize(gpui::size(gpui::px(650.0), gpui::px(3600.0)));
    driver.context.run_until_parked();
    driver.view.update(&mut driver.context, |_, cx| cx.notify());
    driver.context.run_until_parked();
    assert!(
        driver
            .view
            .read_with(&driver.context, |page, _| page.files_read_spans())
    );
    assert!(
        driver
            .send("range at 172803")
            .unwrap()
            .contains("outside the retained range")
    );
    driver.result("range zoom-in");
    assert_eq!(driver.page()["held_second"], 172_802);
    driver.result("range at 86403");
    assert_eq!(driver.page()["held_second"], 86_403);
    harness.teardown();
}

#[gpui::test]
fn a_long_chart_offers_process_search_only_for_a_pinned_reading(cx: &mut TestAppContext) {
    // The incident reader can search an hour or one reading inside a longer chart.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_802);
    driver.result("navigate apps");
    driver.result("range 360");
    assert!(
        driver
            .send("process find")
            .unwrap()
            .contains("no Find process control")
    );
    driver.result("range at 172801");
    driver.result("process find");
    let search = &driver.page()["process"];
    assert_eq!(search["controls"], json!(["apps"]));
    assert_eq!(search["caption"], "2 processes");
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_stop_at_the_last_tick_inside_a_partial_minute(cx: &mut TestAppContext) {
    // The day ends three seconds into the last minute. Its other 57 seconds are future time.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_802);
    driver.result("range 1440");
    assert_eq!(driver.page()["last_second"], 172_802);
    assert!(
        driver
            .send("range at 172803")
            .unwrap()
            .contains("outside the retained range")
    );
    driver.result("range zoom-in");
    assert_eq!(driver.page()["held_second"], 172_802);
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_reset_to_a_short_recording(cx: &mut TestAppContext) {
    // The usual fifteen minutes cannot reach past five minutes of retention.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.keep_seconds(300);
    driver.draw_every_reading_to(172_799);
    driver.result("range 1");
    driver.result("range reset");
    assert_eq!(driver.page()["range_minutes"], 5);
    assert_eq!(driver.page()["first_second"], 172_500);
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_cover_ninety_sparse_days(cx: &mut TestAppContext) {
    // Two distant runs leave a gap between the oldest day and the newest.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.keep_seconds(90 * 86_400);
    {
        let recording = Recording::open(&driver.recording).unwrap();
        append_every_reading_of_apps(&recording, [2; 16], 9_504_000, 2);
    }
    driver.draw_every_reading_to(17_279_999);
    driver.result("range 43200");
    assert_eq!(driver.page()["range_minutes"], 10_080);

    driver.result("range extended");
    for minutes in [360, 1440, 10_080, 43_200, 129_600] {
        driver.result(&format!("range {minutes}"));
        let page = driver.page();
        assert_eq!(page["error"], json!(null));
        assert_eq!(page["range_minutes"], minutes);
    }
    driver.result("navigate cpu");
    driver.result("drag-range live-cpu 9504000 9590399");
    assert_eq!(driver.page()["first_second"], 9_504_000);
    assert_eq!(driver.page()["last_second"], 9_590_399);
    driver.result("range at 9504002");
    assert_eq!(driver.page()["shown_second"], 9_504_002);
    driver.result("table live-cpu-apps");
    assert_eq!(driver.page()["error"], json!(null));
    assert_eq!(driver.page()["table"]["chart"], "live-cpu-apps");
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_keep_a_six_hour_interval_across_pages(cx: &mut TestAppContext) {
    // The only reading on the previous chart lies well before its last hour.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    {
        let recording = Recording::open(&driver.recording).unwrap();
        append_every_reading_of_apps(&recording, [2; 16], 130_800, 2);
    }
    driver.draw_every_reading_to(172_799);
    driver.result("range 360");
    driver.result("range previous");
    driver.result("navigate cpu");
    let chart = driver.result("chart live-cpu");
    assert_eq!(chart["points"][0]["first_second"], 130_800);
    assert_eq!(driver.page()["held_second"], 151_199);
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_allow_a_group_without_requesting_six_hours_of_detail(cx: &mut TestAppContext) {
    // A group on the overview can be narrowed to one exact reading for inspection.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("range 360");
    driver.result("navigate apps");
    let group = driver.rows("executable")[0]["group"].clone();
    driver.result(&format!("pick-process-group {}", group.as_str().unwrap()));
    assert_eq!(driver.page()["error"], json!(null));
    assert_eq!(driver.rows("process-group-bar")[0]["selected"], "alpha");
    driver.result("range at 172799");
    assert_eq!(driver.page()["shown_second"], 172_799);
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
fn extended_ranges_dismiss_the_picker_and_refuse_hidden_or_oversized_input(
    cx: &mut TestAppContext,
) {
    // Open by clicking the picker, then dismiss it both ways before leaving for Computer.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    let trigger = driver.context.debug_bounds("time-range").unwrap().center();
    for dismiss in ["escape", "click"] {
        driver
            .context
            .simulate_click(trigger, gpui::Modifiers::none());
        driver.context.run_until_parked();
        assert!(driver.context.debug_bounds("time-local").is_some());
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
        assert!(driver.context.debug_bounds("time-local").is_none());
    }
    driver.result("navigate computer");
    assert!(
        driver
            .send("range menu")
            .unwrap()
            .contains("no time picker")
    );
    driver.result("settings");
    assert!(
        driver
            .send("range menu")
            .unwrap()
            .contains("no time picker")
    );
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_move_and_zoom_through_the_picker(cx: &mut TestAppContext) {
    // Click through the window, keeping the previous interval's last second while zooming.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    let click = |driver: &mut ControlDriver, selector: &'static str| {
        let bounds = driver
            .context
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector}"));
        driver
            .context
            .simulate_click(bounds.center(), gpui::Modifiers::none());
        driver.context.run_until_parked();
    };
    click(driver, "time-range");
    assert!(driver.context.debug_bounds("Previous interval").is_some());
    assert!(driver.context.debug_bounds("time-local").is_some());
    click(driver, "time-range-360m");
    click(driver, "time-range");
    click(driver, "Previous interval");
    assert_eq!(driver.page()["held_second"], 151_199);
    click(driver, "time-range");
    click(driver, "Zoom in");
    assert_eq!(driver.page()["range_minutes"], 180);
    assert_eq!(driver.page()["held_second"], 151_199);
    click(driver, "time-range");
    click(driver, "Earlier");
    assert_eq!(driver.page()["held_second"], 145_799);
    click(driver, "time-range");
    click(driver, "Later");
    assert_eq!(driver.page()["held_second"], 151_199);
    click(driver, "time-range");
    click(driver, "Zoom out");
    assert_eq!(driver.page()["range_minutes"], 360);
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_refuse_invalid_dates_then_accept_return_in_the_same_field(
    cx: &mut TestAppContext,
) {
    // Keep the hold on a rejected jump. Submit the correction without opening the picker again.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("range at 151199");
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

    let time = crate::live_time_navigation::local_text(120_000).unwrap();
    driver.result(&format!("range input {time}"));
    driver.result("key enter");

    assert_eq!(driver.page()["held_second"], 120_000);
    assert!(driver.context.debug_bounds("time-local").is_none());
    driver.result("range menu");
    driver.result("key escape");
    assert!(driver.context.debug_bounds("time-local").is_none());
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_find_an_older_app_across_midnight_and_return_to_live(cx: &mut TestAppContext) {
    // Alpha led just before midnight and is absent six hours later. Jump from Live,
    // keep the exact second through Apps and zoom, then follow the new run again.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    {
        let recording = Recording::open(&driver.recording).unwrap();
        append_every_reading_of_apps(&recording, [2; 16], 172_797, 2);
    }
    driver.draw_every_reading_of_apps_to(194_399, 1);
    driver.result("range at 172799");
    assert_eq!(driver.page()["held_second"], 172_799);
    let ranking = driver.page_row("overview", "overview-rankings");
    assert_eq!(ranking["rankings"][0]["entries"][0]["app"], "Alpha");
    let app = driver.page_row("apps", "app-selector");
    assert_eq!(app["label"], "Alpha");
    assert_eq!(driver.page()["shown_second"], 172_799);

    driver.result("range zoom-in");
    let zoomed = driver.page();
    assert_eq!(
        zoomed["last_second"].as_u64().unwrap() - zoomed["first_second"].as_u64().unwrap(),
        449
    );
    assert_eq!(zoomed["held_second"], 172_799);
    driver.result("range zoom-out");
    driver.result("live");
    let latest = driver.page();
    assert_eq!(latest["held_second"], json!(null));
    assert_eq!(latest["shown_second"], 194_399);
    harness.teardown();
}

#[gpui::test]
fn a_jump_finds_a_retained_reading_after_the_clock_moves_ahead(cx: &mut TestAppContext) {
    // Find Alpha in the earlier run after the clock jumps past the retention period.
    // Jump to its last reading, switch pages and zoom without losing it.
    let mut harness = ControlHarness::after_clock_jump(cx);
    let driver = &mut harness.driver;

    driver.result("range at 172799");
    let app = driver.page_row("apps", "app-selector");

    assert_eq!(app["label"], "Alpha");
    let page = driver.page();
    assert_eq!(page["shown_second"], 172_799);
    assert_eq!(page["held_second"], 172_799);
    assert_eq!(page["range_minutes"], 15);

    driver.result("range zoom-in");

    let zoomed = driver.page();
    assert_eq!(zoomed["held_second"], 172_799);
    assert_eq!(zoomed["first_second"], 172_799);
    assert_eq!(zoomed["last_second"], 173_248);
    harness.teardown();
}

#[gpui::test]
fn a_pan_between_retained_readings_moves_the_hold_and_the_range(cx: &mut TestAppContext) {
    // Pan back one tick in the run before the clock jump and return to it.
    // Both chart edges must move with the held reading.
    let mut harness = ControlHarness::after_clock_jump(cx);
    let driver = &mut harness.driver;
    driver.result("range at 172799");

    driver.result("range pan -1");
    let earlier = driver.page();
    driver.result("range pan 1");
    let returned = driver.page();

    assert_eq!(earlier["held_second"], 172_798);
    assert_eq!(earlier["first_second"], 172_798);
    assert_eq!(earlier["last_second"], 173_697);
    assert_eq!(returned["held_second"], 172_799);
    assert_eq!(returned["first_second"], 172_799);
    assert_eq!(returned["last_second"], 173_698);
    harness.teardown();
}

#[gpui::test]
fn the_previous_interval_finds_a_retained_tick_before_the_clock_jump(cx: &mut TestAppContext) {
    // Two runs end fifteen minutes apart. Step back from the second run
    // and check that the first run's last tick holds the previous interval.
    let mut harness = ControlHarness::after_clock_jump(cx);
    let driver = &mut harness.driver;
    driver.result("range at 172799");

    driver.result("range previous");

    let page = driver.page();
    assert_eq!(page["held_second"], 171_899);
    assert_eq!(page["first_second"], 171_899);
    assert_eq!(page["last_second"], 172_798);
    harness.teardown();
}

#[gpui::test]
fn a_pan_into_the_clock_jump_leaves_the_last_retained_reading_in_place(cx: &mut TestAppContext) {
    // The second after the earlier run was never read. Pan to it and check
    // that a refusal leaves both the hold and the window in place.
    let mut harness = ControlHarness::after_clock_jump(cx);
    let driver = &mut harness.driver;
    driver.result("range at 172799");

    let reply = driver.send("range pan 1");

    assert_eq!(reply, Some(failure("second outside the retained range")));
    let page = driver.page();
    assert_eq!(page["held_second"], 172_799);
    assert_eq!(page["first_second"], 172_799);
    assert_eq!(page["last_second"], 173_698);
    harness.teardown();
}

#[gpui::test]
fn the_picker_opens_the_second_exactly_one_retention_period_old(cx: &mut TestAppContext) {
    // Keep the tick before a minute's sleep at the inclusive retention cutoff.
    // Click Go and check the held reading and the width of the one-minute chart.
    let mut harness = ControlHarness::at_retention_cutoff(cx);
    let driver = &mut harness.driver;
    driver.result("range menu");
    let time = crate::live_time_navigation::local_text(9_940).unwrap();
    driver.result(&format!("range input {time}"));
    let go = driver.context.debug_bounds("Go").unwrap();

    driver
        .context
        .simulate_click(go.center(), gpui::Modifiers::none());
    driver.context.run_until_parked();

    let page = driver.page();
    assert_eq!(page["held_second"], 9_940);
    assert_eq!(page["first_second"], 9_940);
    assert_eq!(page["last_second"], 9_999);
    assert!(driver.context.debug_bounds("time-local").is_none());
    let sensor = driver.page_row("cpu", "temperature");
    assert_eq!(sensor["readings"][0]["reading"], "50.0 °C");
    harness.teardown();
}

#[gpui::test]
fn a_pan_returns_to_the_tick_exactly_one_retention_period_old(cx: &mut TestAppContext) {
    // Step forward from the cutoff into the ordinary minute, then back.
    // The full minute and the held reading must return together.
    let mut harness = ControlHarness::at_retention_cutoff(cx);
    let driver = &mut harness.driver;
    driver.result("range at 9940");

    driver.result("range pan 1");
    let later = driver.page();
    driver.result("range pan -1");
    let returned = driver.page();

    assert_eq!(later["held_second"], 9_941);
    assert_eq!(later["first_second"], 9_941);
    assert_eq!(later["last_second"], 10_000);
    assert_eq!(returned["held_second"], 9_940);
    assert_eq!(returned["first_second"], 9_940);
    assert_eq!(returned["last_second"], 9_999);
    harness.teardown();
}

#[gpui::test]
fn a_jump_refuses_an_expired_tick_beside_a_retained_one(cx: &mut TestAppContext) {
    // Both ticks are still on disk. Jump one second before the cutoff
    // and check that the view stays on the retained tick.
    let mut harness = ControlHarness::at_retention_cutoff(cx);
    let driver = &mut harness.driver;
    driver.result("range at 9940");

    let reply = driver.send("range at 9939");

    assert_eq!(reply, Some(failure("second outside the retained range")));
    assert_eq!(driver.page()["held_second"], 9_940);
    harness.teardown();
}

#[gpui::test]
fn closing_the_picker_cancels_the_jump_before_the_recording_answers(cx: &mut TestAppContext) {
    // A dismissed picker leaves the view alone. Submit the cutoff and press
    // Escape before letting the worker finish.
    let mut harness = ControlHarness::at_retention_cutoff(cx);
    let driver = &mut harness.driver;
    driver.submit_time(9_940);

    driver.context.update(|window, cx| {
        window.dispatch_keystroke(gpui::Keystroke::parse("escape").unwrap(), cx);
    });
    driver.context.run_until_parked();

    assert!(driver.context.debug_bounds("time-local").is_none());
    assert!(driver.page()["held_second"].is_null());
    harness.teardown();
}

#[gpui::test]
fn a_jump_keeps_a_newer_pin_chosen_before_the_recording_answers(cx: &mut TestAppContext) {
    // Supersede the cutoff lookup with a pin on the chart before the worker
    // can publish. The view must still show the newer pin after the reply.
    let mut harness = ControlHarness::at_retention_cutoff(cx);
    let driver = &mut harness.driver;
    driver.submit_time(9_940);

    driver.view.update(&mut driver.context, |page, cx| {
        page.pin_second(10_000, cx);
    });
    driver.context.run_until_parked();

    assert_eq!(driver.page()["held_second"], 10_000);
    harness.teardown();
}

#[gpui::test]
fn extended_ranges_stop_at_the_oldest_retained_second(cx: &mut TestAppContext) {
    // Step a six-hour chart back exactly one width, then pan to the oldest
    // retained second. A jump before the boundary must leave the view alone.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(172_799);
    driver.result("range 360");
    driver.result("range previous");
    let previous = driver.page();
    assert_eq!(previous["first_second"], 129_600);
    assert_eq!(previous["last_second"], 151_199);
    driver.result("range pan -43200");
    assert_eq!(driver.page()["first_second"], 86_400);
    let reply = driver.send("range at 86399").unwrap();
    assert!(reply.contains("outside the retained range"), "{reply}");
    assert_eq!(driver.page()["first_second"], 86_400);
    driver.result("range pan 1");
    assert_eq!(driver.page()["first_second"], 86_401);
    harness.teardown();
}

#[gpui::test]
fn range_reset_goes_back_to_the_last_fifteen_minutes(cx: &mut TestAppContext) {
    // Goal: range reset shows the last fifteen minutes again, as the control beside the picker
    // does while the page shows another range, and page says whether that control shows.
    // Method: record three seconds of every reading, read the range from page, send range 5 and
    // then range reset, and read the range from page after each.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let first = harness.driver.page();

    harness.driver.result("range 5");
    let picked = harness.driver.page();
    harness.driver.result("range reset");
    let reset = harness.driver.page();

    assert_eq!(first["range_resets"], false);
    assert_eq!(picked["range_resets"], true);
    assert_eq!(picked["range_minutes"], 5);
    assert_eq!(reset["range_resets"], false);
    assert_eq!(reset["range"], first["range"]);
    assert_eq!(reset["range_minutes"], 15);
    harness.teardown();
}

#[gpui::test]
fn range_more_and_less_step_the_minutes_the_picker_reads(cx: &mut TestAppContext) {
    // Goal: range more and range less show a minute more and a minute less than the picker's
    // custom range reads, as its two step controls do.
    // Method: record three seconds of every reading, send range 5, then range more once and
    // range less twice, and read the minutes from page after each direction.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("range 5");

    harness.driver.result("range more");
    let more = harness.driver.page();
    harness.driver.result("range less");
    harness.driver.result("range less");
    let less = harness.driver.page();

    assert_eq!(more["range_minutes"], 6);
    assert_eq!(less["range_minutes"], 4);
    harness.teardown();
}

#[gpui::test]
fn range_less_stops_at_one_minute(cx: &mut TestAppContext) {
    // Goal: range less never shows less than one minute, where the picker's step control stops.
    // Method: record three seconds of every reading, send range 1 and then range less, and read
    // the minutes from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("range 1");

    harness.driver.result("range less");

    assert_eq!(harness.driver.page()["range_minutes"], 1);
    harness.teardown();
}

#[gpui::test]
fn range_reset_refuses_a_page_that_shows_the_last_fifteen_minutes(cx: &mut TestAppContext) {
    // Goal: range reset refuses while the page shows the last fifteen minutes, when the
    // control that resets the range does not show.
    // Method: record three seconds of every reading, send range reset before any other range,
    // and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let reply = harness.driver.send("range reset");

    assert_eq!(
        reply.as_deref(),
        Some(
            "{\"ok\":false,\"error\":\"the page shows the last 15 minutes, with no control to \
             reset\"}"
        )
    );
    harness.teardown();
}

#[gpui::test]
fn process_find_lists_the_processes_of_the_range(cx: &mut TestAppContext) {
    // Goal: process find opens the process search, as Find process on Apps does, and page
    // answers what the search shows: what it covers, its controls and the processes it lists.
    // Method: record three seconds of every reading, whose two Apps run one process each, open
    // Apps, send process find, and read the search from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    let before = harness.driver.page();

    harness.driver.result("process find");

    let search = harness.driver.page()["process"].clone();
    assert!(before["process"].is_null());
    assert_eq!(search["search"], "");
    assert_eq!(search["searched"], "All, with those that ended");
    assert_eq!(search["controls"], json!(["apps"]));
    assert_eq!(search["caption"], "2 processes");
    assert_eq!(
        search["results"],
        json!([
            {
                "process": "00000000000000000000000000000001:100",
                "name": "every",
                "context": "/Applications/Every.app",
                "pid": 100,
                "id": 100,
            },
            {
                "process": "00000000000000000000000000000001:101",
                "name": "alpha",
                "context": "/Applications/Alpha.app",
                "pid": 101,
                "id": 101,
            },
        ])
    );
    harness.teardown();
}

#[gpui::test]
fn process_open_shows_the_counters_of_a_listed_process(cx: &mut TestAppContext) {
    // Goal: process open presses the row of the result with the key page answers, so page
    // answers the process's card, and process results goes back to the list it was picked
    // from.
    // Method: record three seconds of every reading, whose process 101 runs on with no exit
    // recorded, open the process search, send process open with that process's key, read the
    // card from page, send process results, and read the list.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("process find");

    harness
        .driver
        .result("process open 00000000000000000000000000000001:101");
    let opened = harness.driver.page()["process"].clone();
    harness.driver.result("process results");
    let listed = harness.driver.page()["process"].clone();

    assert_eq!(opened["controls"], json!(["apps", "results"]));
    assert_eq!(opened["results"], json!([]));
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
            "rate": "No recorded exit · 1.0% of one core · 2 measured · 1 unavailable",
            "status": "Partial coverage · a complete lifetime cannot be placed in this range",
            "memory": null,
            "network": null,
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
    assert_eq!(listed["caption"], "2 processes");
    harness.teardown();
}

#[gpui::test]
fn a_six_hour_replay_selects_the_old_owner_and_keeps_the_copy_separate(cx: &mut TestAppContext) {
    // Find the send peak from the newest tick, where PID 101 is a replacement.
    // Follow the peak into Apps and return to the newest tick after reading each card.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.load_overnight("overnight-transfer");
    let newest = driver.page();
    assert_eq!(newest["shown_second"], 31_600);
    assert!(newest["held_second"].is_null());

    driver.result("range 1440");
    driver.result("table live-network");
    driver.result("hold-highest Send");
    driver.result("navigate apps");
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
    assert_eq!(detail["memory"]["resident"], "Unavailable");
    assert_eq!(detail["memory"]["footprint"], "Unavailable");
    assert_eq!(detail["network"]["status"], "Unavailable");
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

fn descriptor_archive(label: &str) -> PathBuf {
    use recording_files::lifecycle::sensitive::descriptors::minutes::{
        Interval, Observation, Sample,
    };
    use recording_files::lifecycle::sensitive::descriptors::{
        Coverage, Detail, Source, Store, rows,
    };
    use recording_files::retention::ClockReading;
    use std::os::unix::fs::DirBuilderExt;
    let root = recording_path(&format!("private-{label}"));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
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
        let mut store = Store::start_minutes(&root, source, grant, &now).unwrap();
        let enrollment = store.enroll().unwrap();
        let mut bytes = Vec::with_capacity(1024);
        assert!(rows::append(&mut bytes, 1024, number, detail));
        let processes = [Observation {
            identity: held.identity,
            count: 1,
            coverage: Coverage {
                listed: 2,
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
    root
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
            assert_eq!(page.incident_report()["active"], true);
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
    // Compare the sum of three interface classes with a concurrent disk write.
    // No evidence links those bytes to a particular connection or file.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);

    driver.open_held_process(10_000, "00000000000000000000000000000001:101");
    let transfer = driver.page()["process"]["detail"]["transfer"].clone();

    assert_eq!(transfer["unattributed_received"], "909 B");
    assert_eq!(transfer["unattributed_sent"], "1212 B");
    assert_eq!(transfer["disk_written"], "6000000 B");
    assert_eq!(transfer["connections"], 0);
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
            "resident": "128 MiB", "resident_bytes": 134_217_728,
            "footprint": "96 MiB", "footprint_bytes": 100_663_297,
        })
    );
    assert!(
        driver
            .context
            .debug_bounds("process-memory:128 MiB:96 MiB")
            .is_some()
    );

    driver.result("process results");
    driver.result("process open 00000000000000000000000000000001:502");
    let other = driver.page()["process"]["detail"]["memory"].clone();
    assert_eq!(
        other,
        json!({
            "resident": "0 B", "resident_bytes": 0,
            "footprint": "Unavailable", "footprint_bytes": null,
        })
    );
    assert!(
        driver
            .context
            .debug_bounds("process-memory:0 B:Unavailable")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn a_held_process_shows_partial_network_bytes_by_interface_and_direction(cx: &mut TestAppContext) {
    // Hold Alpha's second with six different counts, then compare the reported
    // readings and the rows the window draws with the recorded bytes.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);

    driver.open_held_process(10_000, "00000000000000000000000000000001:101");
    let network = driver.page()["process"]["detail"]["network"].clone();

    assert_eq!(
        network,
        json!({
            "status": "Partial · Some sockets lack comparable readings.",
            "rows": [
                {"interface": "Loopback", "received": "101 B", "sent": "202 B"},
                {"interface": "Other interfaces", "received": "303 B", "sent": "404 B"},
                {"interface": "Unknown interface", "received": "505 B", "sent": "606 B"},
            ],
        })
    );
    assert!(
        driver
            .context
            .debug_bounds("process-network:Loopback:101 B:202 B")
            .is_some()
    );
    assert!(
        driver
            .context
            .debug_bounds("process-network:Other interfaces:303 B:404 B")
            .is_some()
    );
    assert!(
        driver
            .context
            .debug_bounds("process-network:Unknown interface:505 B:606 B")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn a_held_process_keeps_measured_zero_network_bytes(cx: &mut TestAppContext) {
    // Hold Alpha's idle second before traffic begins and read the measured zeros
    // from both the page reply and the window.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);

    driver.open_held_process(9999, "00000000000000000000000000000001:101");
    let network = driver.page()["process"]["detail"]["network"].clone();

    assert_eq!(
        network,
        json!({
            "status": "Reported sockets only · Some traffic may be missing.",
            "rows": [
                {"interface": "Loopback", "received": "0 B", "sent": "0 B"},
                {"interface": "Other interfaces", "received": "0 B", "sent": "0 B"},
                {"interface": "Unknown interface", "received": "0 B", "sent": "0 B"},
            ],
        })
    );
    assert!(
        driver
            .context
            .debug_bounds("process-network:Reported sockets only · Some traffic may be missing.")
            .is_some()
    );
    assert!(
        driver
            .context
            .debug_bounds("process-network:Loopback:0 B:0 B")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn a_held_process_without_network_readings_shows_unavailable(cx: &mut TestAppContext) {
    // Hold a second with CPU and disk readings only and check that the process card
    // reports the missing network measurement instead of counting zero bytes.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);

    driver.open_held_process(9999, "00000000000000000000000000000001:100");
    let network = driver.page()["process"]["detail"]["network"].clone();

    assert_eq!(network, json!({"status": "Unavailable", "rows": []}));
    assert!(
        driver
            .context
            .debug_bounds("process-network:Unavailable")
            .is_some()
    );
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
    harness.driver.result("navigate apps");
    harness.driver.result("process find");

    harness.driver.result("process search alpha");

    let search = harness.driver.page()["process"].clone();
    assert_eq!(search["search"], "alpha");
    assert_eq!(search["caption"], "1 process");
    assert_eq!(search["results"][0]["name"], "alpha");
    harness.teardown();
}

#[gpui::test]
fn process_apps_leaves_the_search_for_the_apps_page(cx: &mut TestAppContext) {
    // Goal: process apps leaves the process search, as Back to Apps does, so the page shows
    // Apps again.
    // Method: record three seconds of every reading, open the process search, send process
    // apps, and read from page that it shows no search.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("process find");

    harness.driver.result("process apps");

    assert!(harness.driver.page()["process"].is_null());
    harness.teardown();
}

#[gpui::test]
fn process_refuses_a_control_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: process refuses a control the page does not show: Find process away from Apps,
    // any control of the search while it is closed, a control the open search does not show,
    // and a result it does not list.
    // Method: record three seconds of every reading, send process find on Overview and
    // process apps on Apps, open the search, send process retry and process open with a key
    // of no result, and read each reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let find = harness.driver.send("process find");
    harness.driver.result("navigate apps");
    let closed = harness.driver.send("process apps");
    harness.driver.result("process find");
    let retry = harness.driver.send("process retry");
    let open = harness.driver.send("process open 1:1");

    assert_eq!(
        find.as_deref(),
        Some(r#"{"ok":false,"error":"the page shows no Find process control"}"#)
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
    harness.driver.result("navigate apps");
    harness.driver.result("hold 9999");
    harness.driver.result("process find");
    let held = harness.driver.page()["process"].clone();

    harness.driver.result("process whole-range");

    let whole = harness.driver.page()["process"].clone();
    assert_eq!(held["controls"], json!(["apps", "whole-range"]));
    assert!(
        held["interval"]
            .as_str()
            .unwrap()
            .starts_with("Selected reading · ")
    );
    assert_eq!(whole["controls"], json!(["apps"]));
    assert!(whole["interval"].as_str().unwrap().contains(" to "));
    harness.teardown();
}

#[gpui::test]
fn process_all_groups_searches_past_the_picked_group(cx: &mut TestAppContext) {
    // Goal: the search opened over a picked process group covers that group alone, and
    // process all-groups has it cover every App, as Every process does.
    // Method: record three seconds of two Apps, open Apps, which shows Alpha, pick its one
    // group, open the process search, send process all-groups, and read what the search
    // covers and lists from page before and after.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    let group = harness.driver.rows("executable")[0]["group"].clone();
    harness
        .driver
        .result(&format!("pick-process-group {}", group.as_str().unwrap()));
    harness.driver.result("process find");
    let picked = harness.driver.page()["process"].clone();

    harness.driver.result("process all-groups");

    let every = harness.driver.page()["process"].clone();
    assert_eq!(picked["searched"], "alpha in Alpha");
    assert_eq!(picked["controls"], json!(["apps", "all-groups"]));
    assert_eq!(picked["caption"], "1 process");
    assert_eq!(every["searched"], "All, with those that ended");
    assert_eq!(every["controls"], json!(["apps"]));
    assert_eq!(every["caption"], "2 processes");
    harness.teardown();
}

#[gpui::test]
fn a_dashboard_leads_from_an_app_to_the_card_of_one_of_its_processes(cx: &mut TestAppContext) {
    // Goal: the table on a dashboard opens an App into its programs and a program into its
    // processes, and a process leads to its card and back to the dashboard.
    // Method: record three seconds of two Apps, open Alpha, its program and its process by the
    // keys page gives their rows, and leave the card.
    let mut harness = ControlHarness::setup(cx);
    let driver = &mut harness.driver;
    driver.draw_every_reading_to(10_000);
    driver.result("navigate everything");
    let row = |driver: &mut ControlDriver, name: &str| {
        let rows = driver.page()["rows"][0]["apps"]["rows"].clone();
        let mut rows = rows.as_array().unwrap().iter();
        rows.find(|row| row["name"] == name).unwrap().clone()
    };

    let app = row(driver, "Alpha")["app"].clone();
    driver.result(&format!("open-app {}", app.as_str().unwrap()));
    let program = row(driver, "alpha")["program"].clone();
    driver.result(&format!("open-program {}", program.as_str().unwrap()));
    let process = row(driver, "PID 101");
    driver.result(&format!(
        "process of {}",
        process["process"].as_str().unwrap()
    ));
    let card = driver.page()["process"].clone();
    driver.result("process apps");

    assert_eq!(process["depth"], 2);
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
    assert!(
        interval.contains("00:00") && interval.contains("59:59"),
        "{interval}"
    );
    harness.teardown();
}

#[gpui::test]
fn open_ranked_app_opens_an_app_a_ranking_card_lists(cx: &mut TestAppContext) {
    // Goal: open-ranked-app presses the row of the App with its key in a ranking card, so the
    // window shows that App on Apps.
    // Method: record three seconds of two Apps, whose Overview ranks the busier Alpha first
    // and Every second, read Every's key from the first ranking card, send open-ranked-app
    // with it, and read the App the Apps page shows from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let row = harness.driver.page_row("overview", "overview-rankings");
    let every = row["rankings"][0]["entries"][1].clone();

    harness.driver.result(&format!(
        "open-ranked-app {}",
        every["key"].as_str().unwrap()
    ));

    let page = harness.driver.page();
    assert_eq!(every["app"], "Every");
    assert_eq!(page["route"], "apps");
    assert_eq!(harness.driver.rows("app-selector")[0]["label"], "Every");
    harness.teardown();
}

#[gpui::test]
fn open_ranked_app_refuses_an_app_the_page_does_not_rank(cx: &mut TestAppContext) {
    // Goal: open-ranked-app refuses an App no ranking card of the page lists, as on a page
    // with no ranking card.
    // Method: record three seconds of two Apps, read Alpha's key from Overview's first
    // ranking card, open Battery, which ranks no App, send open-ranked-app with the key, and
    // read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let row = harness.driver.page_row("overview", "overview-rankings");
    let key = row["rankings"][0]["entries"][0]["key"].clone();
    harness.driver.result("navigate battery");

    let reply = harness
        .driver
        .send(&format!("open-ranked-app {}", key.as_str().unwrap()));

    assert_eq!(
        reply,
        Some(format!(
            "{{\"ok\":false,\"error\":\"the page ranks no App {}\"}}",
            key.as_str().unwrap()
        ))
    );
    harness.teardown();
}

#[gpui::test]
fn page_lists_no_row_while_settings_stands_in_the_page_s_place(cx: &mut TestAppContext) {
    // Goal: page lists only the rows the window draws, so none while Settings stands in the
    // page's place.
    // Method: record three seconds of every reading, count Overview's rows, open Settings, and
    // count the rows again.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    let before = harness.driver.page();
    harness.driver.result("settings");

    let covered = harness.driver.page();

    assert!(!before["rows"].as_array().unwrap().is_empty());
    assert_eq!(covered["rows"], json!([]));
    harness.teardown();
}

#[gpui::test]
fn page_lists_no_row_while_the_process_search_stands_in_the_page_s_place(cx: &mut TestAppContext) {
    // Goal: page lists only the rows the window draws, so none while the process search stands
    // in the page's place.
    // Method: record three seconds of every reading, open Apps, send process find, and read
    // the rows from page.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("process find");

    let covered = harness.driver.page();

    assert_eq!(covered["rows"], json!([]));
    harness.teardown();
}

#[gpui::test]
fn section_refuses_while_settings_stands_in_the_page_s_place(cx: &mut TestAppContext) {
    // Goal: an action on a control of the page refuses while Settings stands in the page's
    // place, since the window draws no control for a press to reach.
    // Method: record three seconds of every reading, open Memory and then Settings, send
    // section with a section of Memory, and read the reply and whether the section folded.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate memory");
    harness.driver.result("settings");

    let reply = harness.driver.send("section memory-quantities closed");

    assert_eq!(
        reply.as_deref(),
        Some(concat!(
            r#"{"ok":false,"error":"the window shows Settings in the page's place; "#,
            r#"leave it with navigate"}"#
        ))
    );
    harness.driver.result("navigate memory");
    assert_eq!(harness.driver.rows("memory-quantities").len(), 1);
    harness.teardown();
}

#[gpui::test]
fn picker_refuses_while_the_process_search_stands_in_the_page_s_place(cx: &mut TestAppContext) {
    // Goal: an action on a control of the page refuses while the process search stands in the
    // page's place.
    // Method: record three seconds of every reading, open Apps, send process find and then
    // picker app, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate apps");
    harness.driver.result("process find");

    let reply = harness.driver.send("picker app");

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
fn chart_refuses_while_settings_stands_in_the_page_s_place(cx: &mut TestAppContext) {
    // Goal: chart answers only a chart the window draws, so none while Settings stands in the
    // page's place.
    // Method: record three seconds of every reading, open CPU and then Settings, send chart
    // with the CPU chart, and read the reply.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);
    harness.driver.result("navigate cpu");
    harness.driver.result("settings");

    let reply = harness.driver.send("chart live-cpu");

    assert_eq!(
        reply.as_deref(),
        Some(concat!(
            r#"{"ok":false,"error":"the window shows Settings in the page's place; "#,
            r#"leave it with navigate"}"#
        ))
    );
    harness.teardown();
}

#[gpui::test]
fn picker_refuses_a_picker_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: picker refuses to open a picker whose control the page does not show, since no
    // press reaches it.
    // Method: record three seconds of every reading, stay on Overview, which shows neither
    // picker, send picker with each, and read the replies.
    let mut harness = ControlHarness::setup(cx);
    harness.driver.draw_every_reading_to(10_000);

    let app = harness.driver.send("picker app");
    let group = harness.driver.send("picker process-group");

    assert_eq!(
        app.as_deref(),
        Some(r#"{"ok":false,"error":"the page shows no picker app"}"#)
    );
    assert_eq!(
        group.as_deref(),
        Some(r#"{"ok":false,"error":"the page shows no picker process-group"}"#)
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
    // Goal: page answers the notice the window draws over its page, such as that a recording
    // opened, and null while it draws none.
    // Method: open a window, read that page answers no notice, open a recording as the user's
    // choice in the Open panel does, and read the notice from page.
    let mut harness = ControlHarness::setup(cx);
    let before = harness.driver.page()["notice"].clone();

    harness.driver.open_recording("control-notice-opened");

    assert_eq!(before, json!(null));
    assert_eq!(harness.driver.page()["notice"], json!("Recording opened"));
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
    assert_eq!(page["notice"], json!("Recording opened"));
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
    // Method: state three seconds of a slower and a faster CPU, busy 10 and 40 of their 100
    // ticks and then 20 and 60, write the recording, open it by command and read the CPU chart.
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

    let chart = harness.driver.result("chart live-cpu");
    assert_eq!(chart["lines"], json!(["All cores", "Performance", "Super"]));
    assert_eq!(
        chart["points"],
        json!([
            {"first_second": 6_000, "last_second": 6_000,
             "readings": ["Unavailable", "Unavailable", "Unavailable"]},
            {"first_second": 6_001, "last_second": 6_001, "readings": ["25%", "10%", "40%"]},
            {"first_second": 6_002, "last_second": 6_002, "readings": ["40%", "20%", "60%"]},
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
    // and read the CPU ranking of Overview.
    let mut harness = ControlHarness::setup(cx);
    let stated = recording_path("control-stated-apps");
    let text = [6_000, 6_001, 6_002]
        .map(|second| {
            format!(
                "second {second}\n\
                 process 100 alpha /Applications/Alpha Two.app\nusage user_ns 500000000\n\
                 process 101 beta\nusage user_ns 250000000\n"
            )
        })
        .concat();
    assert_eq!(recording_files::stated::write(&text, &stated), Ok(3));

    harness
        .driver
        .result(&format!("open-recording {}", stated.display()));

    let rankings = harness.driver.page_row("overview", "overview-rankings");
    let ranked: Vec<_> = rankings["rankings"][0]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["app"].clone(), entry["reading"].clone()))
        .collect();
    assert_eq!(rankings["rankings"][0]["measure"], "CPU");
    assert_eq!(
        ranked,
        [
            (json!("Alpha Two"), json!("50.0%")),
            (json!("beta"), json!("25.0%"))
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
    let simple = driver.rows("board")[0]["simple"].clone();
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

struct ControlHarness {
    driver: ControlDriver,
}

impl ControlHarness {
    /// Two runs with Alpha fifteen minutes apart, then one without it after
    /// the wall clock moves ahead by more than the retention period.
    fn after_clock_jump(cx: &mut TestAppContext) -> Self {
        let mut harness = Self::setup(cx);
        {
            let recording = Recording::open(&harness.driver.recording).unwrap();
            append_every_reading_of_apps(&recording, [3; 16], 171_897, 2);
            append_every_reading_of_apps(&recording, [2; 16], 172_797, 2);
        }
        harness.driver.draw_every_reading_of_apps_to(17_279_999, 1);
        harness
    }

    /// Two consecutive ticks, then a minute to wake. The second tick is
    /// exactly sixty seconds old on both the retention clock and the wall.
    fn at_retention_cutoff(cx: &mut TestAppContext) -> Self {
        use recording_files::directory::Directory;
        use recording_files::retention::{Clock, ClockReading, RetentionPeriod};

        let mut harness = Self::setup(cx);
        let path = harness.driver.recording.with_extension("cutoff");
        let text = "cpus 1 1
                    second 9939
                    reading cpu_celsius 40
                    second 9940
                    reading cpu_celsius 50
                    wake 10000
                    reading cpu_celsius 70";
        recording_files::stated::write(text, &path).unwrap();
        let root = Directory::open(&path).unwrap();
        RetentionPeriod::from_seconds(60)
            .unwrap()
            .write(&root)
            .unwrap();
        let wake = ClockReading {
            boot: 1,
            continuous_ns: 62_000_000_000,
            wall_ns: 10_000_000_000_000,
        };
        Clock::lost(&wake, 62).write(&root).unwrap();
        harness
            .driver
            .result(&format!("open-recording {}", path.display()));

        harness
    }

    /// Enable profiling and fill Overview so a wheel over its charts reaches the list.
    fn scrollable(cx: &mut TestAppContext) -> Self {
        let mut harness = Self::setup(cx);
        harness.driver.send("profile-resume");
        harness.driver.draw_readings_to(10_000);
        harness
    }

    /// Opens a window on Overview over the files of a recording that holds nothing yet, its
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
            cx.open_window(WindowOptions::default(), |_, cx| {
                crate::native_workflows::create_dashboard_from_files(
                    "overview".into(),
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
        let context = VisualTestContext::from_window(window.into(), cx);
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
    /// Submit the time without advancing the worker that checks it.
    fn submit_time(&mut self, second: u64) {
        self.result("range menu");
        let time = crate::live_time_navigation::local_text(second).unwrap();
        self.result(&format!("range input {time}"));
        self.context.update(|window, cx| {
            window.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx);
        });
    }

    fn load_overnight(&mut self, label: &str) -> PathBuf {
        let root = recording_path(label);
        std::fs::create_dir(&root).unwrap();
        let files = root.join("files");
        recording_files::overnight::write(&files, 10_000).unwrap();
        self.clock_second.set(31_601);
        self.result(&format!("open-recording {}", files.display()));
        files
    }

    fn open_overnight(&mut self, label: &str, second: u64) -> PathBuf {
        let files = self.load_overnight(label);
        self.result("navigate apps");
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
        use recording_files::retention::ClockReading;
        use std::sync::Arc;
        let recording = self.open_overnight(label, 10_000);
        let root = descriptor_archive(label);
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
        self.result("navigate apps");
        self.result(&format!("hold {second}"));
        self.result("process find");
        self.result(&format!("process open {key}"));
    }

    fn draw_workers(&mut self) {
        use recording_files::second::{
            Absence, Attribution, FOOTPRINT_BYTES, ProcessIdentity, RESIDENT_BYTES, SecondProcess,
            Usage,
        };
        let recording = Recording::open(&self.recording).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        let mut second = Second::new();
        for tick in 0..2 {
            cpu_second_at(&mut second, 10_000 + tick, tick);
            for (pid, unique_id) in [(101, 501), (102, 502)] {
                let mut usage = Usage::read([0; recording_files::second::PROCESS_READINGS]);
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
                value(detail::THERMAL_STATE, i64::from(tick != 0)),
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

    fn keep_seconds(&self, seconds: u64) {
        let directory = recording_files::directory::Directory::open(&self.recording).unwrap();
        recording_files::retention::RetentionPeriod::from_seconds(seconds)
            .unwrap()
            .write(&directory)
            .unwrap();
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

    /// The first row of `kind` the page of `route` shows, as the socket's page command answers
    /// it once the window has opened the route.
    fn page_row(&mut self, route: &str, kind: &str) -> serde_json::Value {
        let navigated = self.send(&format!("navigate {route}")).unwrap();
        assert!(navigated.starts_with(r#"{"ok":true"#), "{navigated}");
        let page = self.page();
        let rows = page["rows"].as_array().unwrap();

        match rows.iter().find(|row| row["kind"] == kind) {
            Some(row) => row.clone(),
            None => panic!("{route} shows no {kind} row: {page}"),
        }
    }

    /// Each row of `kind` the page shows now, as the socket's page command answers it.
    fn rows(&mut self, kind: &str) -> Vec<serde_json::Value> {
        let page = self.page();

        let rows = page["rows"].as_array().unwrap().iter();
        rows.filter(|row| row["kind"] == kind).cloned().collect()
    }

    /// The card of the chart `id` as the page shows it now, from the row that draws it.
    fn chart_card(&mut self, id: &str) -> serde_json::Value {
        let page = self.page();

        let rows = page["rows"].as_array().unwrap().iter();
        let mut charts = rows.filter_map(|row| row["charts"].as_array()).flatten();
        match charts.find(|chart| chart["id"] == id) {
            Some(chart) => chart.clone(),
            None => panic!("the page shows no chart {id}: {page}"),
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
