use gpui::{TestAppContext, px, size};
use recording_files::lifecycle::Recording;

use super::resource::battery_readings;
use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit, append_readings_in};
use crate::live_projection::files_projection::tests::macbook_appender;

#[gpui::test]
fn the_hardware_figure_s_battery_reads_the_hovered_second_then_the_newest(cx: &mut TestAppContext) {
    // Goal: the Overview's hardware figure gives the battery of the second the pointer is over on
    // a chart, and the newest second's once the pointer leaves.
    // Method: open Overview over two seconds of the battery, the older at 33% giving 3 W and the
    // newest at 88% taking 8 W. Read the figure's battery, move over the older second on the CPU
    // chart, read it, leave the chart and read it again.
    let mut harness = InputHarness::setup_hardware(
        cx,
        &[
            &battery_readings(33.0, -750.0, 1.0, 4_160.0, 30.0),
            &battery_readings(88.0, 2_000.0, 0.0, 3_960.0, 40.0),
        ],
    );
    let newest = harness.driver.figure_battery();

    harness.driver.hover_previous_second_on("live-cpu-plot");
    let hovered = harness.driver.figure_battery();
    harness
        .driver
        .leave_plot("live-cpu-plot", PlotExit::Sidebar);

    let read = (newest, hovered, harness.driver.figure_battery());
    assert_eq!(
        read,
        (
            [Some(88.0), Some(8.0)],
            [Some(33.0), Some(-3.0)],
            [Some(88.0), Some(8.0)],
        )
    );
    harness.teardown();
}

#[gpui::test]
fn the_hardware_figure_gives_no_battery_for_a_hovered_second_that_read_none(
    cx: &mut TestAppContext,
) {
    // Goal: a hovered second whose battery the Mac did not read shows none in the hardware
    // figure, rather than the newest second's battery.
    // Method: open Overview over a second that read the Mac's power and no battery, then a second
    // of the battery at 88% taking 8 W. Move over the older second on the CPU chart and read the
    // figure's battery.
    let mut harness = InputHarness::setup_hardware(
        cx,
        &[
            &[("power_watts", 0, 10.0)],
            &battery_readings(88.0, 2_000.0, 0.0, 3_960.0, 40.0),
        ],
    );

    harness.driver.hover_previous_second_on("live-cpu-plot");

    assert_eq!(harness.driver.figure_battery(), [None, None]);
    harness.teardown();
}

impl InputHarness {
    /// Opens Overview over `seconds`, the newest one before the window's clock, in a window that
    /// holds the whole page, so the hardware figure under its last section is drawn.
    fn setup_hardware(cx: &mut TestAppContext, seconds: &[&[(&str, u32, f64)]]) -> Self {
        let recording = Self::recording();
        let count = u64::try_from(seconds.len()).unwrap();
        append_readings_in(
            macbook_appender(&Recording::open(&recording).unwrap(), [1; 16]),
            OPENED_SECOND - count,
            seconds,
        );

        let harness = Self::open_over(cx, "overview", recording);
        harness
            .driver
            .context
            .simulate_resize(size(px(1536.0), px(5000.0)));
        harness.driver.context.run_until_parked();
        harness
    }
}

impl InputDriver {
    /// The hardware figure's battery charge and power, after asserting it read them without a
    /// failure.
    fn figure_battery(&self) -> [Option<f32>; 2] {
        let (readings, failures) = self.view.read_with(&self.context, |dashboard, _| {
            dashboard.live_hardware_readings()
        });
        assert_eq!(failures, [None, None]);

        readings.battery
    }
}
