use gpui::{TestAppContext, px, size};
use recording_files::lifecycle::Recording;

use super::{InputHarness, OPENED_SECOND, PlotExit, append_readings};
use crate::live_dashboards::EVERYTHING_ROUTE;

const PLOT: &str = "board-battery-plot";

#[gpui::test]
fn a_battery_hover_shows_the_hovered_second_s_readings_then_restores(cx: &mut TestAppContext) {
    // Goal: every reading of the battery is of the second the pointer is over on the charge
    // graph, and leaving the graph restores the newest second's.
    // Method: open Everything over two seconds of the battery, move over the older, then leave.
    let mut harness = InputHarness::setup_battery(cx);
    let newest = [
        "board-reading:board-battery:88%",
        "board-fact:Battery health:99%",
    ];
    assert_eq!(
        newest.map(|reading| harness.driver.reading_is_visible(reading)),
        [true; 2]
    );

    harness.driver.hover_previous_second_on(PLOT);

    let hovered = [
        "board-reading:board-battery:33%",
        "board-fact:Battery health:104%",
    ];
    assert_eq!(
        hovered.map(|reading| harness.driver.reading_is_visible(reading)),
        [true; 2]
    );
    harness.driver.leave_plot(PLOT, PlotExit::Bar);
    assert_eq!(
        newest.map(|reading| harness.driver.reading_is_visible(reading)),
        [true; 2]
    );
    harness.teardown();
}

#[gpui::test]
fn a_battery_hover_over_a_missed_second_shows_no_reading(cx: &mut TestAppContext) {
    // Goal: a second the Mac did not read shows its battery as missing rather than the readings of
    // the second hovered before it.
    // Method: move over the older of two seconds of the battery, then over the missed second
    // before it.
    let mut harness = InputHarness::setup_battery(cx);
    harness.driver.hover_previous_second_on(PLOT);

    let missed = harness.driver.second_position(PLOT, 897.5 / 900.0);
    harness.driver.hover_position(missed);

    assert!(
        harness
            .driver
            .reading_is_visible("board-reading:board-battery:No reading")
    );
    let (second, reading) = harness.driver.chart_accessibility_reading("board-battery");
    assert_eq!(second, Some(OPENED_SECOND - 3));
    assert!(reading.ends_with("No reading"), "{reading}");
    harness.teardown();
}

impl InputHarness {
    /// Opens Everything, tall enough to show each graph, over the two seconds before the window's
    /// clock, after a second the Mac did not read: the older at 33% and 104% health after 30
    /// cycles, giving 3 W, and the newest at 88% and 99% health after 40 cycles, taking 8 W.
    fn setup_battery(cx: &mut TestAppContext) -> Self {
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 2,
            &[
                &battery_readings(33.0, -750.0, 1.0, 4_160.0, 30.0),
                &battery_readings(88.0, 2_000.0, 0.0, 3_960.0, 40.0),
            ],
        );

        let harness = Self::open_over(cx, EVERYTHING_ROUTE, recording);
        harness
            .driver
            .context
            .simulate_resize(size(px(1536.0), px(3600.0)));
        harness.driver.context.run_until_parked();
        harness
    }
}

/// The readings of a battery at `charge` percent of its maximum of 100, carrying `current_ma`
/// at 4 V, charging where `charging` is 1, holding `full` of its design's 4000 after `cycles`
/// charge cycles.
fn battery_readings(
    charge: f64,
    current_ma: f64,
    charging: f64,
    full: f64,
    cycles: f64,
) -> [(&'static str, u32, f64); 8] {
    [
        ("battery_charge_current", 0, charge),
        ("battery_charge_maximum", 0, 100.0),
        ("battery_current_ma", 0, current_ma),
        ("battery_voltage_mv", 0, 4_000.0),
        ("battery_charging", 0, charging),
        ("battery_full_charge_capacity", 0, full),
        ("battery_design_capacity", 0, 4_000.0),
        ("battery_cycle_count", 0, cycles),
    ]
}
