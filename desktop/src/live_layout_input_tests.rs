use gpui::{Bounds, Pixels, TestAppContext, px};
use num_traits::ToPrimitive;
use recording_files::lifecycle::Recording;

use super::{InputDriver, InputHarness, OPENED_SECOND, append_readings};

#[path = "live_memory_layout_input_tests.rs"]
mod memory_layout;

macro_rules! overview_context_width_case {
    ($name:ident, $width:literal, $assertion:ident) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Compare installed context card bounds at one independently reported viewport width.
            let mut harness = InputHarness::setup_overview_context(cx);
            harness.driver.resize_overview_context($width);

            harness.driver.$assertion();

            harness.teardown();
        }
    };
}

overview_context_width_case!(
    overview_context_is_one_row_at_1320,
    1320.0,
    assert_overview_context_columns
);
overview_context_width_case!(
    overview_context_is_two_columns_at_640,
    640.0,
    assert_overview_context_two_columns
);
overview_context_width_case!(
    overview_context_is_stacked_at_639,
    639.0,
    assert_overview_context_stacked
);

#[gpui::test]
fn overview_context_follows_exact_hover_and_gap_while_live_acceptance_advances(
    cx: &mut TestAppContext,
) {
    // Goal: the Overview's context cards keep the hovered second's readings while a later second
    // arrives, read none for a second the recording lacks, and read the newest once the pointer
    // leaves.
    // Method: open Overview over two seconds of the SoC, fans and battery, hover the older on the
    // CPU chart, let a later second arrive, hover a second before the recording, then leave.
    let mut harness = InputHarness::setup_overview_context(cx);

    harness.driver.hover_previous_second_on("live-cpu-plot");
    harness.driver.assert_overview_context([
        "overview-context:soc:40.0 °C",
        "overview-context:fan0:1,000 rpm",
        "overview-context:fan1:1,100 rpm",
        "overview-context:charge:80.0%",
    ]);
    harness.driver.collect_later_readings(&[&[
        ("soc_celsius", 0, 70.0),
        ("fan_rpm", 0, 3_000.0),
        ("battery_charge_current", 0, 45.0),
        ("battery_charge_maximum", 0, 100.0),
    ]]);
    harness.driver.assert_overview_context([
        "overview-context:soc:40.0 °C",
        "overview-context:fan0:1,000 rpm",
        "overview-context:fan1:1,100 rpm",
        "overview-context:charge:80.0%",
    ]);
    let gap = harness
        .driver
        .second_position("live-cpu-plot", 896.5 / 900.0);
    harness.driver.hover_position(gap);
    harness.driver.assert_overview_context([
        "overview-context:soc:Unavailable",
        "overview-context:fan0:Unavailable",
        "overview-context:fan1:Unavailable",
        "overview-context:charge:Unavailable",
    ]);
    harness
        .driver
        .leave_plot("live-cpu-plot", super::PlotExit::Sidebar);

    harness.driver.assert_overview_context([
        "overview-context:soc:70.0 °C",
        "overview-context:fan0:3,000 rpm",
        "overview-context:fan1:Unavailable",
        "overview-context:charge:45.0%",
    ]);
    harness.teardown();
}

#[gpui::test]
fn overview_places_primary_status_before_rankings_and_supplemental_context_after(
    cx: &mut TestAppContext,
) {
    // Read the composed 3-by-2 primary grid and the retained contextual plots beneath rankings.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_charts(1320.0);

    harness.driver.assert_overview_primary_grid();

    harness.teardown();
}

macro_rules! overview_plot_case {
    ($name:ident, $width:literal, $columns:literal) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Compare time axes under different units and state labels in each column.
            let mut harness = InputHarness::setup_route(cx, "overview");
            let driver = &mut harness.driver;
            driver.resize_charts($width);
            let columns = $columns;
            let plots = [
                "live-cpu-plot",
                "live-gpu-activity-plot",
                "live-memory-plot",
                "live-power-plot",
                "live-storage-throughput-plot",
                "live-network-plot",
                "live-memory-pressure-plot",
                "live-thermal-plot",
            ]
            .map(|selector| driver.plot_bounds(selector));
            for (index, plot) in plots.iter().enumerate().skip(columns) {
                let first = plots[index % columns];
                assert_eq!(plot.left(), first.left(), "plot {index}");
                assert_eq!(plot.right(), first.right(), "plot {index}");
            }
            harness.teardown();
        }
    };
}

overview_plot_case!(overview_plots_align_in_three_columns, 1320.0, 3);
overview_plot_case!(overview_plots_align_in_two_columns, 640.0, 2);
overview_plot_case!(overview_plots_align_in_one_column, 639.0, 1);

#[gpui::test]
fn chart_cards_use_reference_padding_and_eight_pixel_column_gaps(cx: &mut TestAppContext) {
    // Compare production card edges, headline bounds and Data controls in a real chart row.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_charts(1320.0);
    let card = harness.driver.chart_bounds("chart-card:live-cpu");
    let adjacent = harness.driver.chart_bounds("chart-card:live-gpu-activity");
    let next_row = harness.driver.chart_bounds("chart-card:live-power");
    let headline = harness.driver.chart_bounds("chart-reading:live-cpu:40%");
    let data = harness.driver.chart_bounds("chart-data:live-cpu");

    assert_eq!(adjacent.left() - card.right(), px(8.0));
    assert_eq!(next_row.top() - card.bottom(), px(8.0));
    assert_eq!(headline.left() - card.left(), px(13.0));
    assert_eq!(card.right() - headline.right(), px(13.0));
    assert_eq!(data.top() - card.top(), px(9.0));
    harness.teardown();
}

#[gpui::test]
fn overview_top_apps_are_a_two_by_two_grid_in_the_prototype_order(cx: &mut TestAppContext) {
    // Goal: the Overview lists top apps as four compact cards, two to a row, in the
    // prototype's order without the Network and GPU cards Flightdeck records no readings for.
    // Method: read the installed card bounds at the wide layout, then their readings.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_overview_context(1320.0);

    let cards = [
        "ranking-card:CPU",
        "ranking-card:Memory",
        "ranking-card:Disk",
        "ranking-card:Energy",
    ]
    .map(|selector| harness.driver.chart_bounds(selector));

    for row in cards.chunks(2) {
        assert_eq!(row[0].top(), row[1].top());
        assert_eq!(row[1].left() - row[0].right(), px(12.0));
    }
    assert_eq!(cards[2].top() - cards[0].bottom(), px(12.0));
    assert!(harness.driver.reading_is_visible("ranking:CPU:Every:0.6%"));
    harness.teardown();
}

#[gpui::test]
fn the_energy_page_s_fan_readings_span_the_cooling_charts_above_them(cx: &mut TestAppContext) {
    // Goal: the card of the fans' readings at the selected time spans the row of the fan and
    // thermal charts above it, so no empty half stands beside it now that the area maxima chart
    // that shared its row is gone.
    // Method: open Energy at the wide layout and compare the card's edges with the charts'.
    let mut harness = InputHarness::setup_route(cx, "energy");
    harness
        .driver
        .context
        .simulate_resize(gpui::size(px(1320.0), px(6000.0)));
    harness.driver.context.run_until_parked();

    let fans = harness.driver.chart_bounds("chart-card:live-fans");
    let thermal = harness.driver.chart_bounds("chart-card:live-thermal");
    let readings = harness.driver.chart_bounds("overview-context:fan-readings");

    assert_eq!(readings.left(), fans.left());
    assert_eq!(readings.right(), thermal.right());
    harness.teardown();
}

#[gpui::test]
fn chart_tooltips_stay_in_the_window_beside_the_pointer_at_both_plot_edges(
    cx: &mut TestAppContext,
) {
    // Goal: a hover tooltip floats beside the pointer and flips at the window's edge, as Grafana
    // and Datadog place theirs, so it neither covers the pointer nor leaves the window. Method:
    // hover a 900-second plot near its left edge, middle and right edge, and compare the
    // tooltip's bounds with the pointer and the window.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_charts(1320.0);
    let viewport = harness
        .driver
        .context
        .update(|window, _| window.viewport_size());

    for fraction in [0.01, 0.3, 0.7, 0.99] {
        let position = harness.driver.second_position("live-power-plot", fraction);
        harness.driver.hover_position(position);
        harness.driver.context.run_until_parked();
        let tooltip = harness.driver.chart_bounds("chart-tooltip:live-power");

        assert!(
            !tooltip.contains(&position),
            "{fraction}: {tooltip:?} {position:?}"
        );
        assert!(tooltip.left() >= px(0.0), "{fraction}: {tooltip:?}");
        assert!(
            tooltip.right() <= viewport.width,
            "{fraction}: {tooltip:?} {viewport:?}"
        );
    }
    harness.teardown();
}

#[gpui::test]
fn the_pressure_tooltip_names_the_state(cx: &mut TestAppContext) {
    // Goal: the pressure tooltip reads as macOS's verdict, never as its stored code.
    // Method: open Overview over two seconds recorded at normal pressure, hover the older and
    // read the tooltip row.
    let recording = InputHarness::recording();
    let normal = [("memory_pressure", 0, 0.0)];
    append_readings(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        OPENED_SECOND - 2,
        &[&normal, &normal],
    );
    let mut harness = InputHarness::open_over(cx, "overview", recording);
    harness.driver.resize_charts(1320.0);

    harness
        .driver
        .hover_previous_second_on("live-memory-pressure-plot");
    harness.driver.context.run_until_parked();

    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-memory-pressure:0:Memory pressure:Normal")
    );
    harness.teardown();
}

#[gpui::test]
fn memory_charts_and_attribution_precede_the_full_quantity_table(cx: &mut TestAppContext) {
    // Measure the installed page order at both chart layouts.
    let mut harness = InputHarness::setup_route(cx, "memory");

    for width in [1320.0, 600.0] {
        harness
            .driver
            .context
            .simulate_resize(gpui::size(px(width), px(4000.0)));
        harness.driver.context.run_until_parked();
        let quantities = harness
            .driver
            .chart_bounds("overview-context:memory-pressure:Critical");
        let ranking = harness
            .driver
            .chart_bounds("ranking-heading:Resident memory");
        let history = harness
            .driver
            .chart_bounds("chart-card:live-memory-app-resident");
        let rank_card = harness.driver.chart_bounds("memory-attribution-ranking");

        assert!(harness.driver.chart_bounds("live-memory-plot").bottom() < quantities.top());
        assert!(harness.driver.chart_bounds("live-swap-flow-plot").bottom() < ranking.top());
        assert!(ranking.bottom() < quantities.top());
        if width >= 640.0 {
            assert_eq!(rank_card.left() - history.right(), px(8.0));
        } else {
            assert_eq!(rank_card.top() - history.bottom(), px(8.0));
        }
    }
    harness.teardown();
}

#[gpui::test]
fn overview_charts_reflow_when_the_same_window_crosses_both_breakpoints(cx: &mut TestAppContext) {
    // Render one window over the files while resizing through the approved 3/2/1 layout.
    let mut harness = InputHarness::setup_route(cx, "overview");

    harness.driver.resize_charts(1320.0);
    harness.driver.assert_overview_columns(3);
    harness.driver.resize_charts(1100.0);
    harness.driver.assert_overview_columns(3);
    harness.driver.resize_charts(1099.0);
    harness.driver.assert_overview_columns(2);
    harness.driver.resize_charts(840.0);
    harness.driver.assert_overview_columns(2);
    harness.driver.resize_charts(640.0);
    harness.driver.assert_overview_columns(2);
    harness.driver.resize_charts(639.0);
    harness.driver.assert_overview_columns(1);
    harness.driver.resize_charts(600.0);
    harness.driver.assert_overview_columns(1);
    harness.driver.resize_charts(1320.0);

    harness.driver.assert_overview_columns(3);
    harness.teardown();
}

#[gpui::test]
fn regrouping_the_third_overview_chart_ends_hover_outside_the_resized_window(
    cx: &mut TestAppContext,
) {
    // Keep the pointer stationary as the hovered third column moves below the first row.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_charts(1320.0);
    harness.driver.hover_previous_second_on("live-memory-plot");
    assert!(harness.driver.cursor_is_visible("live-memory-plot"));
    let pointer = harness.driver.pointer_position();

    harness
        .driver
        .resize_with_retained_pointer(gpui::size(px(840.0), px(2500.0)), pointer);

    assert!(pointer.x > px(840.0));
    assert_eq!(harness.driver.pointer_position(), pointer);
    assert!(!harness.driver.cursor_is_visible("live-memory-plot"));
    assert!(!harness.driver.cursor_is_visible("live-cpu-plot"));
    harness.teardown();
}

#[gpui::test]
fn regrouping_a_hovered_first_plot_recomputes_its_reading_at_the_stationary_pointer(
    cx: &mut TestAppContext,
) {
    // Cross from three columns to two while the pointer stays inside the first plot of a range
    // whose every second reads the CPU busy at its offset from the range's first, modulo 100.
    let mut harness = InputHarness::setup_rolling_cpu(cx);
    harness.driver.resize_charts(1100.0);
    let original = harness.driver.plot_bounds("live-cpu-plot");
    harness.driver.resize_charts(1099.0);
    let resized = harness.driver.plot_bounds("live-cpu-plot");
    let overlap = original.intersect(&resized);
    assert!(overlap.size.height > px(0.0), "{original:?}; {resized:?}");
    let pointer = gpui::point(original.center().x, overlap.center().y);
    assert!(overlap.contains(&pointer));
    harness.driver.resize_charts(1100.0);
    assert_eq!(harness.driver.plot_bounds("live-cpu-plot"), original);
    harness.driver.hover_position(pointer);
    harness
        .driver
        .assert_cpu_inspection(OPENED_SECOND - 900 + 450, "50%");

    harness
        .driver
        .resize_with_retained_pointer(gpui::size(px(1099.0), px(2500.0)), pointer);

    let plot = harness.driver.plot_bounds("live-cpu-plot");
    assert!(plot.contains(&pointer));
    assert_eq!(harness.driver.pointer_position(), pointer);
    let fraction = f32::from(pointer.x - plot.left()) / f32::from(plot.size.width);
    let offset = (fraction * 900.0).floor().to_u64().unwrap();
    assert_eq!(offset, 244);
    harness
        .driver
        .assert_cpu_inspection(OPENED_SECOND - 900 + offset, "44%");
    harness.teardown();
}

macro_rules! temperature_sensor_case {
    ($name:ident, $route:literal, $key:literal, $plot:literal) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a page's temperature card shows the sensor the collector records at the
            // selected second, and Unavailable at a second without a reading.
            // Method: record the sensor at the last two seconds with different readings, then
            // hover the earlier second and a gap on the page's temperature chart.
            let recording = InputHarness::recording();
            append_readings(
                &Recording::open(&recording).unwrap(),
                [1; 16],
                OPENED_SECOND - 2,
                &[&[($key, 0, 40.5)], &[($key, 0, 61.5)]],
            );
            let mut harness = InputHarness::open_over(cx, $route, recording);
            harness.driver.resize_overview_context(1320.0);
            assert!(
                harness
                    .driver
                    .reading_is_visible("overview-context:temperature:61.5 °C")
            );

            harness.driver.hover_previous_second_on($plot);
            assert!(
                harness
                    .driver
                    .reading_is_visible("overview-context:temperature:40.5 °C")
            );

            let gap = harness.driver.second_position($plot, 896.5 / 900.0);
            harness.driver.hover_position(gap);
            assert!(
                harness
                    .driver
                    .reading_is_visible("overview-context:temperature:Unavailable")
            );
            harness.teardown();
        }
    };
}

temperature_sensor_case!(
    cpu_temperature_card_follows_the_recorded_core_sensor,
    "cpu",
    "cpu_celsius",
    "live-cpu-temperature-plot"
);
temperature_sensor_case!(
    gpu_temperature_card_follows_the_recorded_gpu_sensor,
    "gpu",
    "gpu_celsius",
    "live-gpu-temperature-plot"
);

macro_rules! energy_context_width_case {
    ($name:ident, $width:literal, $narrow:literal) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Keep all rows mounted to compare one independently reported viewport breakpoint.
            let mut harness = InputHarness::setup(cx);
            harness
                .driver
                .context
                .simulate_resize(gpui::size(px($width), px(3500.0)));
            harness.driver.context.run_until_parked();

            harness.driver.assert_energy_layout($narrow);
            harness.teardown();
        }
    };
}

energy_context_width_case!(energy_context_is_two_columns_at_1320, 1320.0, false);
energy_context_width_case!(energy_context_is_two_columns_at_840, 840.0, false);
energy_context_width_case!(energy_context_is_two_columns_at_640, 640.0, false);
energy_context_width_case!(energy_context_is_one_column_at_639, 639.0, true);
energy_context_width_case!(energy_context_is_one_column_at_600, 600.0, true);

#[gpui::test]
fn narrow_headers_keep_selection_controls_inside_the_content(cx: &mut TestAppContext) {
    // Read the production controls' rendered bounds after resizing a paused Overview.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.select_second(OPENED_SECOND - 2);

    harness.driver.resize_charts(600.0);

    harness
        .driver
        .assert_header_control_visible("reading-title");
    harness
        .driver
        .assert_header_control_visible("reading-controls");
    harness
        .driver
        .assert_header_control_visible("source-follow:Live");
    super::menu_control_bounds(&mut harness.driver.context, "time-menu");
    harness.teardown();
}

impl InputDriver {
    fn resize_overview_context(&mut self, width: f32) {
        self.context
            .simulate_resize(gpui::size(px(width), px(7000.0)));
        self.context.run_until_parked();
    }

    fn assert_overview_context_columns(&mut self) {
        let pressure = self.chart_bounds("chart-card:live-memory-pressure");
        let thermal = self.chart_bounds("chart-card:live-thermal");
        let cooling = self.chart_bounds("overview-context:cooling-battery");
        assert_eq!(pressure.top(), thermal.top());
        assert_eq!(thermal.top(), cooling.top());
        assert_eq!(thermal.left() - pressure.right(), px(8.0));
        assert_eq!(cooling.left() - thermal.right(), px(8.0));
        assert_eq!(pressure.size.height, cooling.size.height);
        self.assert_overview_context_selected();
    }

    fn assert_overview_context_two_columns(&mut self) {
        let pressure = self.chart_bounds("chart-card:live-memory-pressure");
        let thermal = self.chart_bounds("chart-card:live-thermal");
        let cooling = self.chart_bounds("overview-context:cooling-battery");
        assert_eq!(pressure.top(), thermal.top());
        assert_eq!(thermal.left() - pressure.right(), px(8.0));
        assert_eq!(cooling.left(), pressure.left());
        assert_eq!(cooling.top() - pressure.bottom(), px(8.0));
        self.assert_overview_context_selected();
    }

    fn assert_overview_context_stacked(&mut self) {
        let pressure = self.chart_bounds("chart-card:live-memory-pressure");
        let thermal = self.chart_bounds("chart-card:live-thermal");
        let cooling = self.chart_bounds("overview-context:cooling-battery");
        assert_eq!(pressure.left(), thermal.left());
        assert_eq!(thermal.left(), cooling.left());
        assert_eq!(thermal.top() - pressure.bottom(), px(8.0));
        assert_eq!(cooling.top() - thermal.bottom(), px(8.0));
        self.assert_overview_context_selected();
    }

    fn assert_overview_context_selected(&mut self) {
        self.assert_overview_context([
            "overview-context:soc:60.0 °C",
            "overview-context:fan0:2,000 rpm",
            "overview-context:fan1:2,100 rpm",
            "overview-context:charge:50.0%",
        ]);
    }

    fn assert_overview_context(&mut self, selectors: [&'static str; 4]) {
        for selector in selectors {
            assert!(self.context.debug_bounds(selector).is_some(), "{selector}");
        }
    }

    fn assert_overview_primary_grid(&mut self) {
        let first = [
            self.chart_bounds("chart-card:live-cpu"),
            self.chart_bounds("chart-card:live-gpu-activity"),
            self.chart_bounds("chart-card:live-memory"),
        ];
        let second = [
            self.chart_bounds("chart-card:live-power"),
            self.chart_bounds("chart-card:live-storage-throughput"),
            self.chart_bounds("chart-card:live-network"),
        ];
        assert_chart_columns(&first, 3);
        assert_chart_columns(&second, 3);
        assert!(first[2].bottom() < second[0].top());
        let ranking = self.context.debug_bounds("ranking-help:CPU").unwrap();
        let pressure = self.chart_bounds("live-memory-pressure-plot");
        let cooling = self.chart_bounds("overview-context:cooling-battery");
        assert!(second[2].bottom() < pressure.top());
        assert!(pressure.bottom() < ranking.top());
        assert!(cooling.bottom() < ranking.top());
        assert!(self.chart_bounds("live-correlation-plot").top() > ranking.bottom());
    }

    fn assert_cpu_inspection(&mut self, second: u64, headline: &'static str) {
        let (observed, accessible) = self.chart_accessibility_reading("live-cpu");
        assert_eq!(observed, Some(second));
        assert!(accessible.contains(&format!("Unix second {second}")));
        assert!(accessible.starts_with(&crate::live_presentation::clock(second, true)));
        assert!(accessible.ends_with(headline));
        assert!(self.context.debug_bounds(headline).is_some());
        let offset = u16::try_from(second - (OPENED_SECOND - 900)).unwrap();
        self.assert_cursor_tracks_fraction("live-cpu-plot", f32::from(offset) / 900.0);
    }

    fn resize_charts(&mut self, width: f32) {
        self.context
            .simulate_resize(gpui::size(px(width), px(4600.0)));
        self.context.run_until_parked();
    }

    fn assert_overview_columns(&mut self, columns: usize) {
        let bounds = [
            self.chart_bounds("chart-card:live-cpu"),
            self.chart_bounds("chart-card:live-gpu-activity"),
            self.chart_bounds("chart-card:live-memory"),
        ];
        assert_chart_columns(&bounds, columns);
    }

    fn assert_energy_layout(&mut self, narrow: bool) {
        let system = self.chart_bounds("chart-card:live-energy");
        let gpu = self.chart_bounds("chart-card:live-gpu-power");
        let attribution = self.chart_bounds("attribution-row:live-power-apps");
        let apps = self.chart_bounds("chart-card:live-power-apps");
        let ranking = self.chart_bounds("attribution-ranking:live-power-apps");
        let breakdown = self.chart_bounds("chart-card:live-power-breakdown");
        let temperature = self.chart_bounds("chart-card:live-soc-temperature");
        let fans = self.chart_bounds("chart-card:live-fans");
        if narrow {
            assert_eq!(gpu.top() - system.bottom(), px(8.0));
            assert_eq!(ranking.top() - apps.bottom(), px(8.0));
            assert_eq!(temperature.top() - breakdown.bottom(), px(8.0));
        } else {
            assert_eq!(system.top(), gpu.top());
            assert_eq!(gpu.left() - system.right(), px(8.0));
            assert_eq!(ranking.left() - apps.right(), px(8.0));
            assert_eq!(temperature.top(), breakdown.top());
            assert_eq!(temperature.left() - breakdown.right(), px(8.0));
        }
        assert!(gpu.bottom() < attribution.top());
        assert!(attribution.bottom() < temperature.top());
        let disclosure = self.chart_bounds("section:energy-context");
        let cooling = self.chart_bounds("Cooling and temperatures");
        assert!(attribution.bottom() < disclosure.top());
        assert!(disclosure.bottom() < temperature.top());
        assert!(temperature.bottom() < cooling.top());
        assert!(cooling.bottom() < fans.top());
    }

    fn assert_header_control_visible(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).expect(selector);
        assert!(bounds.left() >= px(164.0), "{selector}: {bounds:?}");
        assert!(bounds.right() <= px(576.0), "{selector}: {bounds:?}");
        assert!(bounds.size.width > px(0.0), "{selector}: {bounds:?}");
    }
}

fn assert_chart_columns(bounds: &[Bounds<Pixels>; 3], columns: usize) {
    let first_row = bounds
        .iter()
        .take_while(|chart| chart.top() == bounds[0].top())
        .count();
    assert_eq!(first_row, columns, "Rendered chart bounds: {bounds:?}");
    for adjacent in bounds.windows(2) {
        if adjacent[0].top() == adjacent[1].top() {
            assert!((adjacent[0].size.width - adjacent[1].size.width).abs() <= px(1.0));
            assert!(adjacent[0].right() < adjacent[1].left());
        } else {
            assert!(adjacent[0].bottom() < adjacent[1].top());
        }
    }
}

impl InputHarness {
    /// Opens Overview over two seconds before the window's clock, wide enough for its context
    /// cards to share a row: the older with the chip at 40 °C, fans at 1,000 and 1,100 rpm and the
    /// battery at 80%, and the newest at 60 °C, 2,000 and 2,100 rpm and 50%.
    fn setup_overview_context(cx: &mut TestAppContext) -> Self {
        let context = |celsius, fans: [f64; 2], charge| {
            [
                ("soc_celsius", 0, celsius),
                ("fan_rpm", 0, fans[0]),
                ("fan_rpm", 1, fans[1]),
                ("battery_charge_current", 0, charge),
                ("battery_charge_maximum", 0, 100.0),
            ]
        };
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 2,
            &[
                &context(40.0, [1_000.0, 1_100.0], 80.0),
                &context(60.0, [2_000.0, 2_100.0], 50.0),
            ],
        );

        let mut harness = Self::open_over(cx, "overview", recording);
        harness.driver.resize_overview_context(1320.0);
        harness
    }

    /// Opens Overview over the 900 seconds before the window's clock, its range, each reading two
    /// CPUs busy for the second's offset from the range's first, modulo 100, in percent.
    fn setup_rolling_cpu(cx: &mut TestAppContext) -> Self {
        let seconds: Vec<_> = (0_u32..900)
            .map(|offset| {
                let busy = f64::from(offset % 100);
                [0, 1].map(|cpu| {
                    [
                        ("cpu_user_ticks", cpu, busy),
                        ("cpu_system_ticks", cpu, 0.0),
                        ("cpu_nice_ticks", cpu, 0.0),
                        ("cpu_idle_ticks", cpu, 100.0 - busy),
                    ]
                })
            })
            .map(|cpus| cpus.concat())
            .collect();
        let seconds: Vec<_> = seconds.iter().map(Vec::as_slice).collect();
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            OPENED_SECOND - 900,
            &seconds,
        );

        Self::open_over(cx, "overview", recording)
    }
}
