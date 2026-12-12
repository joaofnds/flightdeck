use gpui::{TestAppContext, px, size};
use recording_files::lifecycle::Recording;
use serde_json::{Value, json};

use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit, append_readings};

#[gpui::test]
fn a_battery_hover_shows_the_hovered_second_s_readouts_then_restores(cx: &mut TestAppContext) {
    // Goal: every Battery readout reads the second the pointer is over on the charge chart, and
    // leaving the chart restores the newest second's.
    // Method: open Battery over two seconds of the battery, move over the older, then leave.
    let mut harness = InputHarness::setup_battery(cx);
    assert!(harness.driver.reading_is_visible("summary-card:Charge:88%"));

    harness
        .driver
        .hover_previous_second_on("live-battery-charge-plot");

    for selector in [
        "summary-card:Charge:33%",
        "summary-card:Battery flow:-3 W",
        "summary-card:Health:104%",
        "overview-context:cycles:30",
    ] {
        assert!(harness.driver.reading_is_visible(selector), "{selector}");
    }
    let (second, reading) = harness
        .driver
        .chart_accessibility_reading("live-battery-charging");
    assert_eq!(second, Some(OPENED_SECOND - 2));
    assert!(reading.ends_with("Charging"));
    assert!(
        harness
            .driver
            .reading_is_visible("chart-caption:live-battery-charging:Charging")
    );

    harness
        .driver
        .leave_plot("live-battery-charge-plot", PlotExit::Sidebar);

    assert!(harness.driver.reading_is_visible("summary-card:Charge:88%"));
    assert!(!harness.driver.reading_is_visible("summary-card:Charge:33%"));
    assert!(
        harness
            .driver
            .reading_is_visible("chart-caption:live-battery-charging:Not charging")
    );
    harness.teardown();
}

#[gpui::test]
fn a_battery_hover_over_a_missed_second_shows_no_reading(cx: &mut TestAppContext) {
    // Goal: a second the Mac did not read shows its Battery readouts unavailable rather than
    // the readings of the second hovered before it.
    // Method: move over the older of two seconds of the battery, then over the missed second
    // before it.
    let mut harness = InputHarness::setup_battery(cx);
    harness
        .driver
        .hover_previous_second_on("live-battery-charge-plot");

    let missed = harness
        .driver
        .second_position("live-battery-charge-plot", 897.5 / 900.0);
    harness.driver.hover_position(missed);

    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Charge:Unavailable")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Charging:Unavailable")
    );
    let (second, reading) = harness
        .driver
        .chart_accessibility_reading("live-battery-charging");
    assert_eq!(second, Some(OPENED_SECOND - 3));
    assert!(reading.ends_with("Unavailable"));
    harness.teardown();
}

#[gpui::test]
fn the_charging_chart_paints_a_cell_only_for_each_second_read(cx: &mut TestAppContext) {
    // Goal: the charging chart leaves the seconds the Mac did not read blank, and its caption
    // names the newest second's state.
    // Method: open Battery over two seconds of the battery at twice the pixel density, count the
    // state cells painted, and read the chart's caption.
    let mut harness = InputHarness::setup_battery(cx);
    harness.driver.context.simulate_scale_factor_change(2.0);
    harness.driver.context.run_until_parked();

    let cells = harness
        .driver
        .resource_timeline_cell_count("live-battery-charging-plot");

    assert_eq!(cells, 2);
    assert!(
        harness
            .driver
            .reading_is_visible("chart-caption:live-battery-charging:Not charging")
    );
    harness.teardown();
}

impl InputHarness {
    /// Opens the Battery page, tall enough to show each chart, over the two seconds before the
    /// window's clock, after a second the Mac did not read: the older charging at 33% and 104%
    /// health after 30 cycles, giving 3 W, and the newest not charging at 88% and 99% health
    /// after 40 cycles, taking 8 W.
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

        let harness = Self::open_over(cx, "battery", recording);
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
pub(super) fn battery_readings(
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

impl InputDriver {
    fn resource_timeline_cell_count(&mut self, selector: &'static str) -> usize {
        let plot = self.plot_bounds(selector);
        self.context.update(|window, _| {
            let scale = window.scale_factor();
            let width = (plot.size.width / 900.0).scale(scale).as_f32();
            assert!(width >= 1.0);
            let top = resource_device_pixel(plot.top().scale(scale).as_f32());
            let bottom = resource_device_pixel(plot.bottom().scale(scale).as_f32());
            let left = resource_device_pixel(plot.left().scale(scale).as_f32());
            let right = resource_device_pixel(plot.right().scale(scale).as_f32());
            let cells: Vec<_> = window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    if quad.bounds.size.height != gpui::ScaledPixels(bottom - top) {
                        return false;
                    }
                    if quad.bounds.top() != gpui::ScaledPixels(top) {
                        return false;
                    }
                    if !(width.floor()..=width.ceil()).contains(&quad.bounds.size.width.as_f32()) {
                        return false;
                    }
                    (left..right).contains(&quad.bounds.left().as_f32())
                })
                .collect();
            cells.len()
        })
    }
}

fn resource_device_pixel(value: f32) -> f32 {
    // GPUI snaps both edges with util::round_half_toward_zero before storing scene quads.
    (value.abs() - 0.5).ceil().copysign(value)
}

#[derive(Clone, Copy)]
pub(super) enum ResourceEpoch {
    Historical,
    Current,
}

pub(super) fn resource_devices(epoch: ResourceEpoch) -> Value {
    match epoch {
        ResourceEpoch::Historical => json!([
            {"driver_id":30, "media_id":1, "name":"historical-disk0", "read_bps":1_000_000},
            {"driver_id":31, "media_id":2, "name":"historical-disk1", "read_bps":2_000_000}
        ]),
        ResourceEpoch::Current => json!([
            {"driver_id":40, "media_id":1, "name":"current-disk", "read_bps":8_000_000}
        ]),
    }
}
