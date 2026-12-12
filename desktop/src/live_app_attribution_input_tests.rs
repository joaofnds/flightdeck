use super::*;

hovered_top_apps_cases! {
    a_cpu_by_app_hover_ranks_the_hovered_second_and_its_exit_the_newest, "cpu",
        "live-cpu-apps-plot", "ranking:CPU:Steady:50.0%", "ranking:CPU:Surge:200.0%";
    a_power_by_app_hover_ranks_the_hovered_second_and_its_exit_the_newest, "energy",
        "live-power-apps-plot", "ranking:Process power:Steady:500 mW",
        "ranking:Process power:Surge:2 W";
}

macro_rules! chart_by_app_hover_cases {
    ($($name:ident, $route:literal, $panel:literal, $plot:literal, $hovered:literal,
        $newest:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a hover on the page's chart by App reads its Apps at the hovered second, and
            // leaving the chart reads them at the newest second again.
            // Method: open the page over Steady in six seconds and Surge in the newest alone,
            // hover the second before the newest, which Steady alone read, read the chart as
            // macOS's accessibility reads it, then leave for the sidebar and read it again.
            let mut harness = open_ranked(cx, $route, &SURGING_LAST);
            harness.driver.hover_previous_second_on($plot);

            let hovered = harness.driver.chart_accessibility_reading($panel);
            harness.driver.leave_plot($plot, PlotExit::Sidebar);
            let newest = harness.driver.chart_accessibility_reading($panel);

            assert_eq!(hovered.0, Some(OPENED_SECOND - 2));
            assert!(hovered.1.contains($hovered), "{}", hovered.1);
            assert_eq!(newest.0, Some(OPENED_SECOND - 1));
            assert!(newest.1.contains($newest), "{}", newest.1);
            harness.teardown();
        }
    )*};
}

chart_by_app_hover_cases! {
    a_cpu_by_app_hover_reads_the_apps_of_the_hovered_second, "cpu", "live-cpu-apps",
        "live-cpu-apps-plot", "; 50% all Apps", "; 250% all Apps";
    a_power_by_app_hover_reads_the_apps_of_the_hovered_second, "energy", "live-power-apps",
        "live-power-apps-plot", "; 500 mW all Apps", "; 2.5 W all Apps";
}

#[gpui::test]
fn the_process_power_card_reads_the_power_the_apps_spent_at_the_newest_second(
    cx: &mut TestAppContext,
) {
    // Goal: following the newest second, the Energy page's Process power card reads the power
    // the Apps spent at that second, the total of the chart by App beside it.
    // Method: open Energy over Steady at half a watt in six seconds and Surge at two watts in the
    // newest alone, and look for the card's reading.
    let mut harness = open_ranked(cx, "energy", &SURGING_LAST);

    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Process power:2.5 W")
    );
    harness.teardown();
}

#[gpui::test]
fn a_power_by_app_hover_reads_the_hovered_second_in_the_process_power_card(
    cx: &mut TestAppContext,
) {
    // Goal: a hover on the chart of power by App shows the power the Apps spent at the hovered
    // second in the Process power card, and leaving the chart shows the newest second's again.
    // Method: open Energy over Steady at half a watt in six seconds and Surge at two watts in the
    // newest alone, hover the second before the newest, look for the card's reading, then leave
    // for the sidebar and look again.
    let mut harness = open_ranked(cx, "energy", &SURGING_LAST);

    harness
        .driver
        .hover_previous_second_on("live-power-apps-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Process power:500 mW")
    );
    harness
        .driver
        .leave_plot("live-power-apps-plot", PlotExit::Sidebar);
    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Process power:2.5 W")
    );
    harness.teardown();
}

#[gpui::test]
fn a_power_by_app_hover_reads_each_app_of_the_hovered_second_in_its_tooltip(
    cx: &mut TestAppContext,
) {
    // Goal: the tooltip of a hover on the chart of power by App reads each App's power at the
    // hovered second.
    // Method: open Energy over Steady at half a watt in six seconds and Surge at two watts in the
    // newest alone, hover the second before the newest, and look for Steady's row of the tooltip.
    let mut harness = open_ranked(cx, "energy", &SURGING_LAST);

    harness
        .driver
        .hover_previous_second_on("live-power-apps-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("chart-tooltip-row:live-power-apps:1:Steady:500 mW")
    );
    harness.teardown();
}

#[gpui::test]
fn a_missed_second_reads_the_process_power_card_unavailable(cx: &mut TestAppContext) {
    // Goal: a hover on a second the collector missed reads the Process power card unavailable,
    // rather than the power of a second beside it.
    // Method: open Energy over Steady in six seconds and Surge in the newest alone, of which the
    // collector missed the fourth, hover that second on the chart of power by App, and look for
    // the card's reading.
    let mut harness = open_ranked_but(cx, "energy", &SURGING_LAST, Some(3));
    let missed = harness
        .driver
        .second_position("live-power-apps-plot", 897.5 / 900.0);

    harness.driver.hover_position(missed);

    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Process power:Unavailable")
    );
    harness.teardown();
}

#[gpui::test]
fn a_missed_second_reads_each_app_of_the_chart_by_app_unavailable(cx: &mut TestAppContext) {
    // Goal: a hover on a second the collector missed reads every App of the CPU chart by App
    // unavailable, rather than the reading of a second beside it.
    // Method: open CPU over Steady in six seconds and Surge in the newest alone, of which the
    // collector missed the fourth, hover that second on the chart by App, and read its legend
    // and the chart as macOS's accessibility reads it.
    let mut harness = open_ranked_but(cx, "cpu", &SURGING_LAST, Some(3));
    let missed = harness
        .driver
        .second_position("live-cpu-apps-plot", 897.5 / 900.0);

    harness.driver.hover_position(missed);

    let legends = [
        "chart-legend:live-cpu-apps:Steady:Unavailable",
        "chart-legend:live-cpu-apps:Surge:Unavailable",
    ]
    .map(|legend| harness.driver.reading_is_visible(legend));
    assert_eq!(legends, [true, true]);
    let (second, reading) = harness.driver.chart_accessibility_reading("live-cpu-apps");
    assert_eq!(second, Some(OPENED_SECOND - 3));
    assert!(reading.contains("; Unavailable;"), "{reading}");
    harness.teardown();
}

#[gpui::test]
fn leaving_a_missed_second_on_the_chart_by_app_removes_its_tooltip(cx: &mut TestAppContext) {
    // Goal: leaving the chart by App from a second the collector missed removes its tooltip and
    // reads the newest second again.
    // Method: open CPU over Steady in six seconds and Surge in the newest alone, of which the
    // collector missed the fourth, hover that second on the chart by App, leave for the sidebar,
    // and look for the tooltip and the chart's reading.
    let mut harness = open_ranked_but(cx, "cpu", &SURGING_LAST, Some(3));
    let missed = harness
        .driver
        .second_position("live-cpu-apps-plot", 897.5 / 900.0);
    harness.driver.hover_position(missed);

    harness
        .driver
        .leave_plot("live-cpu-apps-plot", PlotExit::Sidebar);

    assert!(
        !harness
            .driver
            .reading_is_visible("chart-tooltip:live-cpu-apps")
    );
    let (second, reading) = harness.driver.chart_accessibility_reading("live-cpu-apps");
    assert_eq!(second, Some(OPENED_SECOND - 1));
    assert!(reading.contains("; 250% all Apps"), "{reading}");
    harness.teardown();
}

#[gpui::test]
fn seconds_arriving_during_a_hover_leave_the_hovered_second_and_its_plot_in_place(
    cx: &mut TestAppContext,
) {
    // Goal: seconds the collector writes while the pointer rests on a chart leave the page at the
    // hovered second, and leave the hovered plot where it was, so the reading under the pointer
    // stays put.
    // Method: open CPU over Steady in six seconds and Surge in the newest alone, hover the second
    // before the newest on the temperature chart, below the chart by App, collect three later
    // seconds of a later run, and read the second the temperature chart reads out and where its
    // plot stands.
    let mut harness = open_ranked(cx, "cpu", &SURGING_LAST);
    harness
        .driver
        .hover_previous_second_on("live-cpu-temperature-plot");
    let hovered = harness.driver.chart_bounds("live-cpu-temperature-plot");

    harness.driver.collect_three_later_seconds();

    let (shown, _) = harness
        .driver
        .chart_accessibility_reading("live-cpu-temperature");
    assert_eq!(shown, Some(OPENED_SECOND - 2));
    assert_eq!(
        harness.driver.chart_bounds("live-cpu-temperature-plot"),
        hovered
    );
    harness.teardown();
}

macro_rules! chart_by_app_layout_cases {
    ($($name:ident, $route:literal, $plot:literal, $ranking:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: the chart by App and its Top apps card share a row in a wide window and stack
            // in a narrow one.
            // Method: open the page over Steady in six seconds and Surge in the newest alone,
            // compare the plot with Surge's row at 1320 and at 620 points wide.
            let mut harness = open_ranked(cx, $route, &SURGING_LAST);
            let wide = harness.driver.plot_beside_ranking($plot, $ranking);

            harness.driver.resize_window(620.0, 5000.0);

            assert!(wide);
            assert!(harness.driver.plot_above_ranking($plot, $ranking));
            harness.teardown();
        }
    )*};
}

chart_by_app_layout_cases! {
    the_cpu_chart_by_app_and_its_ranking_share_a_wide_row_and_stack_narrow, "cpu",
        "live-cpu-apps-plot", "ranking:CPU:Surge:200.0%";
    the_power_chart_by_app_and_its_ranking_share_a_wide_row_and_stack_narrow, "energy",
        "live-power-apps-plot", "ranking:Process power:Surge:2 W";
}

#[gpui::test]
fn the_keyboard_switches_a_line_of_the_chart_by_app_off_and_on_in_its_data_table(
    cx: &mut TestAppContext,
) {
    // Goal: Space on a legend switch of the chart by App hides its App, which the chart's Data
    // table then leaves out, and Return shows it again, which the table then lists.
    // Method: open Energy over Steady in six seconds and Surge in the newest alone, release Space
    // on Steady's switch, open the Data table and look for Steady's highest reading, close it,
    // release Return on the switch, and look again.
    let mut harness = open_ranked(cx, "energy", &SURGING_LAST);
    harness
        .driver
        .toggle_legend_with("space", STEADY_POWER_LEGEND);

    harness.driver.click_control("chart-data:live-power-apps");
    let hidden = harness.driver.reading_is_visible(STEADY_POWER_MAXIMUM);
    harness.driver.click_control("chart-data-close");
    // Closing the table leaves the pointer where its button was, which may lie over the plot.
    harness
        .driver
        .leave_plot("live-power-apps-plot", PlotExit::Sidebar);
    harness
        .driver
        .toggle_legend_with("enter", STEADY_POWER_LEGEND);
    harness.driver.click_control("chart-data:live-power-apps");
    let shown = harness.driver.reading_is_visible(STEADY_POWER_MAXIMUM);

    assert_eq!((hidden, shown), (false, true));
    harness.teardown();
}

#[gpui::test]
fn a_step_on_the_chart_by_app_held_by_return_opens_a_ranked_app_at_that_second(
    cx: &mut TestAppContext,
) {
    // Goal: an arrow step on the chart by App held by Return ranks the Apps of the second it
    // stepped to, and a click on a ranked App opens its page at that second.
    // Method: open CPU over Steady in six seconds and Surge in the newest alone, step the chart
    // by App left to the second before the newest, press Return, click Steady's CPU row, and
    // read the page, second and App the window shows.
    let mut harness = open_ranked(cx, "cpu", &SURGING_LAST);
    harness.driver.step_left_on("live-cpu-apps-plot");
    harness.driver.press("enter");

    harness.driver.click_ranked_app("ranking:CPU:Steady:50.0%");

    harness
        .driver
        .assert_app_opened(STEADY.1.unwrap().as_bytes(), OPENED_SECOND - 2);
    harness.teardown();
}

/// The legend switch of Steady's line of the chart of power by App at the newest second.
const STEADY_POWER_LEGEND: &str = "chart-legend:live-power-apps:Steady:500 mW";

/// The control of the Data table of the chart of power by App that holds Steady's highest reading.
const STEADY_POWER_MAXIMUM: &str = "chart-maximum:live-power-apps:Steady";

impl InputDriver {
    /// Focuses the legend switch `selector` and releases `key` on it.
    fn toggle_legend_with(&mut self, key: &str, selector: &'static str) {
        self.focus_resident_legend(selector);
        self.press(key);
        self.release_legend_key(key);
    }

    /// Whether the plot `plot` stands left of the Top apps row `ranking`, beside it.
    fn plot_beside_ranking(&mut self, plot: &'static str, ranking: &'static str) -> bool {
        let plot = self.chart_bounds(plot);
        let ranking = self.context.debug_bounds(ranking).expect(ranking);

        plot.right() <= ranking.left() && ranking.top() < plot.bottom()
    }

    /// Whether the plot `plot` stands above the Top apps row `ranking`.
    fn plot_above_ranking(&mut self, plot: &'static str, ranking: &'static str) -> bool {
        let plot = self.chart_bounds(plot);
        let ranking = self.context.debug_bounds(ranking).expect(ranking);

        plot.bottom() <= ranking.top()
    }
}
