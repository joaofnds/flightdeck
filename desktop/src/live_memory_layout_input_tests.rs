use gpui::{TestAppContext, px};
use recording_files::lifecycle::Recording;

use super::super::{OPENED_SECOND, append_readings};
use super::{InputDriver, InputHarness};

macro_rules! memory_band_layout_case {
    ($name:ident, $width:literal, $primary:ident, $band:ident) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: the Memory page lays out its cards for the window's width.
            // Method: open Memory over recorded memory readings at the width, and measure where
            // its cards sit.
            let mut harness = InputHarness::setup_memory(cx, $width);

            $primary(&mut harness.driver);
            $band(&mut harness.driver);
            assert_memory_band_order(&mut harness.driver);
            harness.teardown();
        }
    };
}

memory_band_layout_case!(
    memory_swap_paging_band_has_three_columns_at_1100,
    1100.0,
    assert_memory_primary_pair,
    assert_memory_band_three
);
memory_band_layout_case!(
    memory_swap_paging_band_has_two_columns_at_1099,
    1099.0,
    assert_memory_primary_pair,
    assert_memory_band_two
);
memory_band_layout_case!(
    memory_swap_paging_band_has_two_columns_at_840,
    840.0,
    assert_memory_primary_pair,
    assert_memory_band_two
);
memory_band_layout_case!(
    memory_swap_paging_band_has_two_columns_at_640,
    640.0,
    assert_memory_primary_pair,
    assert_memory_band_two
);
memory_band_layout_case!(
    memory_swap_paging_band_has_one_column_at_639,
    639.0,
    assert_memory_primary_stacked,
    assert_memory_band_one
);

#[gpui::test]
fn memory_swap_paging_band_regroups_across_1100_in_one_window(cx: &mut TestAppContext) {
    // Goal: one window regroups the swap and paging cards as it crosses 1100 points either way.
    // Method: open Memory at 1100 points, narrow it to 1099 and widen it back, measuring its
    // cards at each width.
    let mut harness = InputHarness::setup_memory(cx, 1100.0);
    assert_memory_primary_pair(&mut harness.driver);
    assert_memory_band_three(&mut harness.driver);

    harness.driver.resize_memory_band(1099.0);

    assert_memory_primary_pair(&mut harness.driver);
    assert_memory_band_two(&mut harness.driver);

    harness.driver.resize_memory_band(1100.0);

    assert_memory_primary_pair(&mut harness.driver);
    assert_memory_band_three(&mut harness.driver);
    harness.teardown();
}

#[gpui::test]
fn memory_swap_paging_band_hover_keeps_geometry_and_restores_the_exact_selection(
    cx: &mut TestAppContext,
) {
    // Goal: moving over the swap and paging cards shows each hovered second's readings, none
    // for a second that read no memory, and the newest once the pointer leaves, without moving
    // the cards.
    // Method: open Memory 1320 points wide, move over the older recorded second, then the
    // second that read nothing, then leave the chart, reading the cards and their bounds.
    let mut harness = InputHarness::setup_memory(cx, 1320.0);
    let bounds = harness.driver.chart_bounds("live-swap-flow-plot");

    harness
        .driver
        .hover_previous_second_on("live-swap-flow-plot");

    assert_memory_band_historical(&mut harness.driver);
    assert_eq!(harness.driver.chart_bounds("live-swap-flow-plot"), bounds);
    let gap = harness
        .driver
        .second_position("live-swap-flow-plot", 897.5 / 900.0);
    harness.driver.hover_position(gap);
    assert_memory_band_gap(&mut harness.driver);

    assert!(
        harness
            .driver
            .reading_is_visible("chart-reading:live-swap-flow:Unavailable")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:memory-free:Unavailable")
    );
    assert_eq!(harness.driver.chart_bounds("live-swap-flow-plot"), bounds);
    harness
        .driver
        .leave_plot("live-swap-flow-plot", super::super::PlotExit::Sidebar);

    assert_memory_band_current(&mut harness.driver);
    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:memory-free:6.0 GiB")
    );
    assert_eq!(harness.driver.chart_bounds("live-swap-flow-plot"), bounds);
    assert!(!harness.driver.cursor_is_visible("live-swap-flow-plot"));
    assert!(!harness.driver.cursor_is_visible("live-paging-plot"));
    harness.teardown();
}

#[gpui::test]
fn memory_pressure_draws_the_prototype_timeline_beside_memory_in_use(cx: &mut TestAppContext) {
    // Goal: the Memory page's pressure is the prototype's full-height labelled timeline, and
    // its caption follows the hovered second.
    // Method: open Memory over a second at normal pressure and a newer one at warning, measure
    // the band, then hover the older second.
    let mut harness = InputHarness::setup_memory(cx, 1320.0);

    let band = harness.driver.chart_bounds("live-memory-pressure-plot");
    assert_eq!(band.size.height, px(173.0));
    assert!(
        harness
            .driver
            .reading_is_visible("chart-caption:live-memory-pressure:Warning")
    );

    harness
        .driver
        .hover_previous_second_on("live-memory-pressure-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("chart-caption:live-memory-pressure:Normal")
    );
    harness.teardown();
}

impl InputHarness {
    /// Opens Memory `width` points wide over four seconds before the window's clock: a second of
    /// the older readings, a second that read nothing, the older readings again, which by then
    /// have a second before them to give their rates, and the newest readings. The older readings
    /// have 2 GiB free, 1 GiB of swap used at normal pressure, swapping 1 MB in and 0.5 MB out,
    /// with 10 page-ins, 4 page-outs, 2 compressions and 1 decompression. The newest have 6 GiB
    /// free, 2 GiB of swap used at warning, swapping 3 MB in and 2 MB out, with 30 page-ins, 12
    /// page-outs, 6 compressions and 3 decompressions. Every second that read memory has 16 GiB
    /// in all, 2 GiB wired, 1 GiB compressed and 4 GiB of swap.
    fn setup_memory(cx: &mut TestAppContext, width: f32) -> Self {
        const GIBIBYTE: f64 = 1_073_741_824.0;
        let every = [
            ("memory_total_bytes", 0, 16.0 * GIBIBYTE),
            ("memory_wired_bytes", 0, 2.0 * GIBIBYTE),
            ("memory_compressed_bytes", 0, GIBIBYTE),
            ("memory_inactive_bytes", 0, GIBIBYTE),
            ("memory_speculative_bytes", 0, 0.0),
            ("memory_anonymous_bytes", 0, 3.0 * GIBIBYTE),
            ("memory_file_backed_bytes", 0, 2.0 * GIBIBYTE),
            ("memory_purgeable_bytes", 0, GIBIBYTE),
            ("swap_total_bytes", 0, 4.0 * GIBIBYTE),
        ];
        let older = [
            every.as_slice(),
            &[
                ("memory_free_bytes", 0, 2.0 * GIBIBYTE),
                ("swap_used_bytes", 0, GIBIBYTE),
                ("swapped_in_bytes", 0, 1_000_000.0),
                ("swapped_out_bytes", 0, 500_000.0),
                ("memory_pageins", 0, 10.0),
                ("memory_pageouts", 0, 4.0),
                ("memory_compressions", 0, 2.0),
                ("memory_decompressions", 0, 1.0),
                ("memory_pressure", 0, 0.0),
            ],
        ]
        .concat();
        let newest = [
            every.as_slice(),
            &[
                ("memory_free_bytes", 0, 6.0 * GIBIBYTE),
                ("swap_used_bytes", 0, 2.0 * GIBIBYTE),
                ("swapped_in_bytes", 0, 3_000_000.0),
                ("swapped_out_bytes", 0, 2_000_000.0),
                ("memory_pageins", 0, 30.0),
                ("memory_pageouts", 0, 12.0),
                ("memory_compressions", 0, 6.0),
                ("memory_decompressions", 0, 3.0),
                ("memory_pressure", 0, 1.0),
            ],
        ]
        .concat();
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 4,
            &[older.as_slice(), &[], &older, &newest],
        );

        let mut harness = Self::open_over(cx, "memory", recording);
        harness.driver.resize_memory_band(width);
        harness
    }
}

impl InputDriver {
    fn resize_memory_band(&mut self, width: f32) {
        self.context
            .simulate_resize(gpui::size(px(width), px(4000.0)));
        self.context.run_until_parked();
    }
}

fn assert_memory_primary_pair(driver: &mut InputDriver) {
    let memory = driver.chart_bounds("chart-card:live-memory");
    let pressure = driver.chart_bounds("chart-card:live-memory-pressure");
    assert_eq!(memory.top(), pressure.top());
    assert_eq!(pressure.left() - memory.right(), px(8.0));
}

fn assert_memory_primary_stacked(driver: &mut InputDriver) {
    let memory = driver.chart_bounds("chart-card:live-memory");
    let pressure = driver.chart_bounds("chart-card:live-memory-pressure");
    assert_eq!(memory.left(), pressure.left());
    assert_eq!(pressure.top() - memory.bottom(), px(8.0));
}

fn assert_memory_band_three(driver: &mut InputDriver) {
    let swap = driver.chart_bounds("chart-card:live-swap");
    let traffic = driver.chart_bounds("chart-card:live-swap-flow");
    let paging = driver.chart_bounds("chart-card:live-paging");
    assert_eq!(swap.top(), traffic.top());
    assert_eq!(traffic.top(), paging.top());
    assert_eq!(traffic.left() - swap.right(), px(8.0));
    assert_eq!(paging.left() - traffic.right(), px(8.0));
}

fn assert_memory_band_two(driver: &mut InputDriver) {
    let swap = driver.chart_bounds("chart-card:live-swap");
    let traffic = driver.chart_bounds("chart-card:live-swap-flow");
    let paging = driver.chart_bounds("chart-card:live-paging");
    assert_eq!(swap.top(), traffic.top());
    assert_eq!(traffic.left() - swap.right(), px(8.0));
    assert_eq!(paging.left(), swap.left());
    assert_eq!(paging.size.width, swap.size.width);
    assert_eq!(paging.top() - swap.bottom(), px(8.0));
}

fn assert_memory_band_one(driver: &mut InputDriver) {
    let swap = driver.chart_bounds("chart-card:live-swap");
    let traffic = driver.chart_bounds("chart-card:live-swap-flow");
    let paging = driver.chart_bounds("chart-card:live-paging");
    assert_eq!(swap.left(), traffic.left());
    assert_eq!(traffic.left(), paging.left());
    assert_eq!(traffic.top() - swap.bottom(), px(8.0));
    assert_eq!(paging.top() - traffic.bottom(), px(8.0));
}

fn assert_memory_band_order(driver: &mut InputDriver) {
    let pressure = driver.chart_bounds("chart-card:live-memory-pressure");
    let heading = driver.chart_bounds("Swap and paging");
    let swap = driver.chart_bounds("chart-card:live-swap");
    let paging = driver.chart_bounds("chart-card:live-paging");
    let attribution = driver.chart_bounds("chart-card:live-memory-app-resident");
    let quantities = driver.chart_bounds("overview-context:memory-wired:2.0 GiB");
    assert!(pressure.bottom() < heading.top());
    assert!(heading.bottom() < swap.top());
    assert!(paging.bottom() < attribution.top());
    assert!(attribution.bottom() < quantities.top());
    assert!(driver.reading_is_visible("overview-context:memory-compressed:1.0 GiB"));
    assert!(driver.reading_is_visible("overview-context:memory-pressure:Warning"));
}

fn assert_memory_band_historical(driver: &mut InputDriver) {
    assert_memory_band_reading(driver, OPENED_SECOND - 2, "1 MB/s");
    assert!(driver.reading_is_visible("overview-context:memory-free:2.0 GiB"));
    assert_memory_band_legends(
        driver,
        [
            "chart-legend:live-paging:Page-ins:10 /s",
            "chart-legend:live-paging:Compressed:2 /s",
            "chart-legend:live-paging:Decompressed:1 /s",
        ],
    );
    assert!(driver.cursor_is_visible("live-swap-flow-plot"));
    assert!(driver.cursor_is_visible("live-paging-plot"));
}

fn assert_memory_band_gap(driver: &mut InputDriver) {
    assert_memory_band_legends(
        driver,
        [
            "chart-legend:live-paging:Page-ins:Unavailable",
            "chart-legend:live-paging:Compressed:Unavailable",
            "chart-legend:live-paging:Decompressed:Unavailable",
        ],
    );
    let (second, reading) = driver.chart_accessibility_reading("live-swap-flow");
    assert_eq!(second, Some(OPENED_SECOND - 3));
    assert!(reading.ends_with("Unavailable"));
}

fn assert_memory_band_current(driver: &mut InputDriver) {
    assert_memory_band_reading(driver, OPENED_SECOND - 1, "3 MB/s");
    assert_memory_band_legends(
        driver,
        [
            "chart-legend:live-paging:Page-ins:30 /s",
            "chart-legend:live-paging:Compressed:6 /s",
            "chart-legend:live-paging:Decompressed:3 /s",
        ],
    );
}

fn assert_memory_band_legends(driver: &mut InputDriver, selectors: [&'static str; 3]) {
    for selector in selectors {
        assert!(driver.reading_is_visible(selector), "{selector}");
    }
}

fn assert_memory_band_reading(driver: &InputDriver, second: u64, reading: &str) {
    let (observed, accessible) = driver.chart_accessibility_reading("live-swap-flow");
    assert_eq!(observed, Some(second));
    assert!(accessible.ends_with(reading), "{accessible}");
}
