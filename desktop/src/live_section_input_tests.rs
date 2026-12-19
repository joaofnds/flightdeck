use gpui::{Modifiers, MouseButton, TestAppContext, px};
use recording_files::lifecycle::Recording;

use super::{InputDriver, InputHarness, OPENED_SECOND, append_readings};

#[path = "live_section_regression_tests.rs"]
mod regressions;

macro_rules! disclosure_case {
    ($name:ident, $route:literal, $section:literal, [$($content:literal),+], $outside:literal) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: preserve prototype boundaries. Method: click each installed disclosure twice.
            let mut harness = InputHarness::setup_sections(cx, $route);
            assert!(harness.driver.reading_is_visible($section));
            $(assert!(harness.driver.reading_is_visible($content));)+
            assert!(harness.driver.reading_is_visible($outside));

            harness.driver.click_section($section);

            $(assert!(!harness.driver.reading_is_visible($content));)+
            assert!(harness.driver.reading_is_visible($outside));
            harness.driver.click_section($section);
            $(assert!(harness.driver.reading_is_visible($content));)+
            harness.teardown();
        }
    };
}

disclosure_case!(
    overview_histories_disclosure_keeps_context_outside,
    "overview",
    "section:overview-histories",
    ["overview-app-history-cards"],
    "overview-context:cooling-battery"
);
disclosure_case!(
    overview_context_disclosure_keeps_primary_pressure_outside,
    "overview",
    "section:overview-context",
    ["live-correlation-plot"],
    "live-memory-pressure-plot"
);
disclosure_case!(
    app_totals_disclosure_keeps_executable_groups_outside,
    "apps",
    "section:app-totals",
    [
        "live-app-cpu-plot",
        "live-app-resident-plot",
        "live-app-power-plot",
        "live-app-disk-plot"
    ],
    "app-column:executables:Disk I/O"
);
disclosure_case!(
    memory_quantities_disclosure_keeps_composition_outside,
    "memory",
    "section:memory-quantities",
    [
        "overview-context:memory-wired:2.8 GiB",
        "overview-context:memory-cached:Unavailable"
    ],
    "live-memory-plot"
);
disclosure_case!(
    computer_reference_disclosure_keeps_model_outside,
    "computer",
    "section:computer-reference",
    [
        "computer-airflow-stop:50 °C",
        "computer-reference-paragraph:1"
    ],
    "computer-specifications"
);

#[gpui::test]
fn overview_disclosures_keep_independent_folds_through_updates_and_hover(cx: &mut TestAppContext) {
    // Goal: redraws retain independent folds. Method: fold one, let later seconds arrive, hover
    // outside the fold, then fold and unfold the other.
    let mut harness = InputHarness::setup_sections(cx, "overview");
    harness.driver.click_section("section:overview-histories");

    harness.driver.collect_three_later_seconds();
    harness.driver.hover_previous_second_on("live-cpu-plot");

    assert!(
        !harness
            .driver
            .reading_is_visible("overview-app-history-cards")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:cooling-battery")
    );
    assert_eq!(
        harness.driver.chart_accessibility_reading("live-cpu").0,
        Some(OPENED_SECOND + 1)
    );
    harness
        .driver
        .leave_plot("live-cpu-plot", super::PlotExit::Sidebar);
    harness.driver.click_section("section:overview-context");
    assert!(
        !harness
            .driver
            .reading_is_visible("overview-app-history-cards")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:cooling-battery")
    );
    harness.driver.click_section("section:overview-histories");
    assert!(
        harness
            .driver
            .reading_is_visible("overview-app-history-cards")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:cooling-battery")
    );
    harness.teardown();
}

#[gpui::test]
fn overview_primary_context_precedes_rankings_and_survives_supplemental_folds(
    cx: &mut TestAppContext,
) {
    // v30 keeps primary pressure, thermal and cooling context above rankings and outside folds.
    let mut harness = InputHarness::setup_sections(cx, "overview");

    harness.driver.click_section("section:overview-histories");
    harness.driver.click_section("section:overview-context");

    for selector in [
        "live-memory-pressure-plot",
        "live-thermal-plot",
        "overview-context:cooling-battery",
    ] {
        let bounds = harness.driver.chart_bounds(selector);
        let rankings = harness.driver.chart_bounds("Top apps at the selected time");
        assert!(
            bounds.bottom() < rankings.top(),
            "{selector} must precede rankings"
        );
    }
    harness.teardown();
}

#[gpui::test]
fn disclosure_navigation_resets_folds_only_when_the_route_changes(cx: &mut TestAppContext) {
    // Goal: match v30 navigation lifetime. Method: revisit the same route, then leave and return.
    let mut harness = InputHarness::setup_sections(cx, "overview");
    harness.driver.click_section("section:overview-histories");

    harness.driver.click_section("navigation:overview");

    assert!(
        !harness
            .driver
            .reading_is_visible("overview-app-history-cards")
    );
    harness.driver.click_section("navigation:cpu");
    harness.driver.click_section("navigation:overview");
    assert!(
        harness
            .driver
            .reading_is_visible("overview-app-history-cards")
    );
    harness.teardown();
}

#[gpui::test]
fn disclosure_keeps_keyboard_focus_and_toggles_with_enter_and_space(cx: &mut TestAppContext) {
    // Goal: operate the disclosure without a pointer. Method: retain click focus across key input.
    let mut harness = InputHarness::setup_sections(cx, "energy");
    harness.driver.click_section("section:energy-context");
    assert!(
        !harness
            .driver
            .reading_is_visible("live-soc-temperature-plot")
    );

    harness.driver.press("enter");

    assert!(
        harness
            .driver
            .reading_is_visible("live-soc-temperature-plot")
    );
    harness.driver.press("space");
    assert!(
        !harness
            .driver
            .reading_is_visible("live-soc-temperature-plot")
    );
    harness.driver.press("left");
    assert!(
        !harness
            .driver
            .reading_is_visible("live-soc-temperature-plot")
    );
    harness.teardown();
}

#[gpui::test]
fn disclosure_folding_keeps_the_scrolled_header_in_place(cx: &mut TestAppContext) {
    // Goal: folding does not jump to the top. Method: fold a disclosure in a scrolled viewport.
    let mut harness = InputHarness::setup_sections(cx, "overview");
    harness.driver.scroll_to_section();
    let before = harness.driver.chart_bounds("section:overview-histories");

    harness.driver.click_section("section:overview-histories");

    assert_eq!(
        harness
            .driver
            .chart_bounds("section:overview-histories")
            .top(),
        before.top()
    );
    assert!(
        harness
            .driver
            .reading_is_visible("section:overview-context")
    );
    harness.teardown();
}

#[gpui::test]
fn memory_disclosure_keeps_the_hovered_observation_when_reopened_from_the_keyboard(
    cx: &mut TestAppContext,
) {
    // Goal: a local fold retains inspected data. Method: open Memory over a second with 2 GiB
    // free and a newer one with 4 GiB, fold its quantities, hover the older second on the memory
    // chart, and unfold them from the keyboard.
    let mut harness = InputHarness::setup_free_memory(cx);
    harness.driver.click_section("section:memory-quantities");
    harness.driver.hover_previous_second_on("live-memory-plot");

    harness.driver.press("enter");

    assert!(
        harness
            .driver
            .reading_is_visible("overview-context:memory-free:2.0 GiB")
    );
    assert_eq!(
        harness.driver.chart_accessibility_reading("live-memory").0,
        Some(OPENED_SECOND - 2)
    );
    harness.teardown();
}

#[gpui::test]
fn the_energy_details_and_cooling_charts_share_time_axes(cx: &mut TestAppContext) {
    // Compare each expanded chart with its neighbour below the disclosure.
    let mut harness = InputHarness::setup_sections(cx, "energy");
    for (upper, lower) in [
        ("live-power-breakdown-plot", "live-fans-plot"),
        ("live-soc-temperature-plot", "live-thermal-plot"),
    ] {
        let a = harness.driver.plot_bounds(upper);
        let b = harness.driver.plot_bounds(lower);
        assert_eq!((a.left(), a.right()), (b.left(), b.right()));
    }
    harness.teardown();
}

#[gpui::test]
fn energy_disclosure_hides_thermal_context_and_keeps_cooling_visible(cx: &mut TestAppContext) {
    // Goal: fold only prototype details. Method: click the rendered Energy disclosure.
    let mut harness = InputHarness::setup_sections(cx, "energy");
    assert!(
        harness
            .driver
            .reading_is_visible("live-soc-temperature-plot")
    );
    assert!(harness.driver.reading_is_visible("live-fans-plot"));
    assert!(
        harness
            .driver
            .reading_is_visible("live-power-breakdown-plot")
    );
    assert!(harness.driver.reading_is_visible("section:energy-context"));

    harness.driver.click_section("section:energy-context");

    assert!(
        !harness
            .driver
            .reading_is_visible("live-soc-temperature-plot")
    );
    assert!(harness.driver.reading_is_visible("live-fans-plot"));
    assert!(
        !harness
            .driver
            .reading_is_visible("live-power-breakdown-plot")
    );
    assert!(
        harness
            .driver
            .reading_is_visible("Cooling and temperatures")
    );
    harness.teardown();
}

impl InputDriver {
    fn assert_energy_breakdown(&mut self, expected: &BreakdownReading) {
        let (second, _) = self.chart_accessibility_reading("live-power-breakdown");
        assert_eq!(second, Some(expected.second));
        assert!(self.reading_is_visible(expected.headline));
        assert!(self.reading_is_visible(expected.remainder_legend));
        assert!(self.reading_is_visible(expected.gpu_legend));
    }

    fn scroll_to_section(&mut self) {
        self.context
            .simulate_resize(gpui::size(px(1320.0), px(700.0)));
        self.context.run_until_parked();
        self.view.update(&mut self.context, |dashboard, cx| {
            let index = dashboard
                .rows
                .iter()
                .position(|row| {
                    matches!(
                        row,
                        crate::live_dashboard::Row::Disclosure(
                            crate::live_sections::Section::OverviewHistories
                        )
                    )
                })
                .unwrap();
            dashboard.list.scroll_to(gpui::ListOffset {
                item_ix: index,
                offset_in_item: px(0.0),
            });
            cx.notify();
        });
        self.context.run_until_parked();
    }

    fn click_section(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).unwrap();
        self.context
            .simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::none());
        self.context
            .simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::none());
        self.context.run_until_parked();
    }
}

struct BreakdownReading {
    second: u64,
    headline: &'static str,
    remainder_legend: &'static str,
    gpu_legend: &'static str,
}

#[gpui::test]
fn energy_breakdown_inspects_both_components_and_total_then_clears_gaps_and_restores(
    cx: &mut TestAppContext,
) {
    // Goal: the power breakdown reads the hovered second's total and parts, none for a second
    // that read none, and the newest once the pointer leaves, so no readout keeps another
    // second's power.
    // Method: open Energy over the older power, a second that read nothing, the older power
    // again and the newest, and move over the older second, the empty one and out.
    let mut harness = InputHarness::setup_energy_breakdown(cx);
    harness.driver.assert_energy_breakdown(&BreakdownReading {
        second: OPENED_SECOND - 1,
        headline: "chart-reading:live-power-breakdown:15 W",
        remainder_legend: "chart-legend:live-power-breakdown:SoC and rest of system:10 W",
        gpu_legend: "chart-legend:live-power-breakdown:GPU:5 W",
    });

    harness
        .driver
        .hover_previous_second_on("live-power-breakdown-plot");

    harness.driver.assert_energy_breakdown(&BreakdownReading {
        second: OPENED_SECOND - 2,
        headline: "chart-reading:live-power-breakdown:8 W",
        remainder_legend: "chart-legend:live-power-breakdown:SoC and rest of system:6 W",
        gpu_legend: "chart-legend:live-power-breakdown:GPU:2 W",
    });
    let gap = harness
        .driver
        .second_position("live-power-breakdown-plot", 897.5 / 900.0);
    harness.driver.hover_position(gap);
    harness.driver.assert_energy_breakdown(&BreakdownReading {
        second: OPENED_SECOND - 3,
        headline: "chart-reading:live-power-breakdown:Unavailable",
        remainder_legend: "chart-legend:live-power-breakdown:SoC and rest of system:Unavailable",
        gpu_legend: "chart-legend:live-power-breakdown:GPU:Unavailable",
    });
    harness
        .driver
        .leave_plot("live-power-breakdown-plot", super::PlotExit::Sidebar);
    harness.driver.assert_energy_breakdown(&BreakdownReading {
        second: OPENED_SECOND - 1,
        headline: "chart-reading:live-power-breakdown:15 W",
        remainder_legend: "chart-legend:live-power-breakdown:SoC and rest of system:10 W",
        gpu_legend: "chart-legend:live-power-breakdown:GPU:5 W",
    });
    harness.teardown();
}

impl InputHarness {
    /// Opens page `route` over three seconds of every reading, in a window that holds each of its
    /// sections.
    fn setup_sections(cx: &mut TestAppContext, route: &str) -> Self {
        Self::setup_route(cx, route).sections_shown()
    }

    /// Opens Energy, as `setup_sections` does, over four seconds before the window's clock: the
    /// older power, a second that read nothing, the older power again, which by then has a second
    /// before it to give the GPU's, and the newest. The older power is 8 W, 2 W of it the GPU's,
    /// and the newest 15 W, 5 W of it the GPU's.
    fn setup_energy_breakdown(cx: &mut TestAppContext) -> Self {
        const NANOJOULES_A_JOULE: f64 = 1e9;
        let older = [
            ("power_watts", 0, 8.0),
            ("gpu_energy_nj", 0, 2.0 * NANOJOULES_A_JOULE),
        ];
        let newest = [
            ("power_watts", 0, 15.0),
            ("gpu_energy_nj", 0, 5.0 * NANOJOULES_A_JOULE),
        ];

        Self::open_sections_over(
            cx,
            "energy",
            OPENED_SECOND - 4,
            &[&older, &[], &older, &newest],
        )
    }

    /// Opens Memory, as `setup_sections` does, over two seconds before the window's clock, the
    /// older with 2 GiB of 16 free and the newest with 4.
    fn setup_free_memory(cx: &mut TestAppContext) -> Self {
        const GIBIBYTE: f64 = 1_073_741_824.0;
        let free = |gibibytes: f64| {
            [
                ("memory_total_bytes", 0, 16.0 * GIBIBYTE),
                ("memory_free_bytes", 0, gibibytes * GIBIBYTE),
            ]
        };

        Self::open_sections_over(cx, "memory", OPENED_SECOND - 2, &[&free(2.0), &free(4.0)])
    }

    /// Opens page `route`, as `setup_sections` does, over `seconds` from wall second `first`.
    fn open_sections_over(
        cx: &mut TestAppContext,
        route: &str,
        first: u64,
        seconds: &[&[(&str, u32, f64)]],
    ) -> Self {
        let recording = Self::recording();
        append_readings(
            &Recording::open(&recording).unwrap(),
            [1; 16],
            first,
            seconds,
        );

        Self::open_over(cx, route, recording).sections_shown()
    }

    fn sections_shown(self) -> Self {
        self.driver
            .context
            .simulate_resize(gpui::size(px(1320.0), px(6500.0)));
        self.driver.context.run_until_parked();
        self
    }
}
