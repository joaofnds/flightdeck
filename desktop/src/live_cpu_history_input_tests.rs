use gpui::{Modifiers, MouseButton, TestAppContext};
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::Second;

use super::{InputDriver, InputHarness, LiveDashboard, OPENED_SECOND};
use crate::live_projection::files_projection::tests::{appender_start, files_value, tick_at};
use crate::time_range::Range;

#[gpui::test]
fn stacked_cpu_activity_and_core_cells_share_their_time_axis(cx: &mut TestAppContext) {
    // Compare the edges where each plot draws its readings in the stacked CPU layout.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    let driver = &mut harness.driver;
    let wide_activity = driver.plot_bounds("live-cpu-plot");
    let wide_card = driver.chart_bounds("chart-card:live-cpu");
    driver.resize_window(1_000.0, 2_200.0);

    let activity = driver.plot_bounds("live-cpu-plot");
    let cells = driver.cells();
    let card = driver.chart_bounds("chart-card:live-cpu");
    assert!(wide_activity.left() - wide_card.left() < activity.left() - card.left());
    assert_eq!(activity.left(), cells.left());
    assert_eq!(activity.right(), cells.right());
    harness.teardown();
}

#[gpui::test]
fn a_maximum_held_above_the_heatmap_stays_held_while_the_pointer_rests(cx: &mut TestAppContext) {
    // Goal: holding a maximum closes the Data table above the CPU page's heatmap, which puts its
    // cells under a pointer that has not moved. The first frame reports that as a hover, and it
    // must not take the page from the second the user just picked.
    // Method: open the CPU page over two minutes of half busy CPUs in a window whose Data table
    // of the CPU chart sets its maximum's control above the cells, pick the maximum with the
    // pointer left on it, then read the held second and whether the heatmap inspects anything.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    harness.driver.resize_window(1_000.0, 2_200.0);
    harness.driver.click_control("chart-data:live-cpu");
    let control = harness
        .driver
        .context
        .debug_bounds("chart-maximum:live-cpu:All cores")
        .unwrap()
        .center();
    assert!(harness.driver.cells().contains(&control));

    harness
        .driver
        .context
        .simulate_click(control, Modifiers::none());
    harness.driver.context.run_until_parked();

    assert!(harness.driver.pinned_second().is_some());
    assert!(!harness.driver.heatmap_is_inspected());
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_the_heatmap_while_a_second_is_held_shows_the_hovered_second(cx: &mut TestAppContext) {
    // Goal: a hover on the CPU page's heatmap shows the second under it while another second is
    // held, as it does while the page follows the newest second.
    // Method: open the CPU page over two minutes of half busy CPUs, click the cell of the
    // second three before the newest, hover the cell of the second before the newest, and read
    // the second the page shows and the one it holds.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    let held = OPENED_SECOND - 4;
    let hovered = OPENED_SECOND - 2;
    let cell = harness.driver.heatmap_cell(held);
    harness
        .driver
        .context
        .simulate_click(cell, Modifiers::none());
    harness.driver.context.run_until_parked();

    harness.driver.hover_heatmap_cell(hovered);

    assert_eq!(harness.driver.page_shown_second(), Some(hovered));
    assert_eq!(harness.driver.pinned_second(), Some(held));
    harness.teardown();
}

#[gpui::test]
fn a_still_pointer_follows_the_live_heatmap_until_a_click_holds_the_second(
    cx: &mut TestAppContext,
) {
    // Let three readings arrive under a resting pointer, then click at the same spot.
    // The preview advances with the cells and the hold keeps the second the click picked.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    let driver = &mut harness.driver;
    let initial = OPENED_SECOND - 30;
    let position = driver.heatmap_cell(initial);
    driver.hover_heatmap_cell(initial);
    assert_eq!(driver.page_shown_second(), Some(initial));

    driver.collect_three_later_seconds();

    let advanced = initial + 3;
    assert_eq!(driver.heatmap_cell(advanced), position);
    assert_eq!(driver.page_shown_second(), Some(advanced));
    assert_eq!(driver.pinned_second(), None);

    driver.context.simulate_click(position, Modifiers::none());
    driver.context.run_until_parked();
    driver.pass_seconds(3);

    assert_eq!(driver.pinned_second(), Some(advanced));
    assert_eq!(driver.page_shown_second(), Some(advanced));
    harness.teardown();
}

#[gpui::test]
fn the_heatmap_cursor_meets_the_pointer_inside_a_wide_cell(cx: &mut TestAppContext) {
    // At one minute the end of the observation lies several pixels from
    // the pointer inside it. Inspect the centre of the painted cursor.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    let driver = &mut harness.driver;
    driver.show_range(Range::minutes(1));
    driver.hover_cells(0.52);
    let first = driver.page_shown_second();
    let position = driver.cells_point(0.53);

    driver.hover_cells(0.53);

    assert_eq!(driver.page_shown_second(), first);
    let cursor = driver.painted(gpui::rgb(crate::live_cpu_history::view::CURSOR_CORE));
    let expected = driver
        .context
        .update(|window, _| position.x.scale(window.scale_factor()));
    assert_eq!(cursor.len(), 1);
    assert!((cursor[0].bounds.center().x - expected).as_f32().abs() <= 1.0);
    harness.teardown();
}

#[gpui::test]
fn each_move_across_the_heatmap_shows_the_new_second(cx: &mut TestAppContext) {
    // Keep the frame's mouse handler across a refresh with and without new readings.
    // A move before repaint must still reach the cell under the pointer.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    let driver = &mut harness.driver;
    driver.hover_heatmap_cell(OPENED_SECOND - 90);
    let cells = driver.cells();
    for advance in [false, true] {
        let second = OPENED_SECOND - if advance { 30 } else { 60 };
        let position = driver.heatmap_cell(second);
        let history = driver.view.read_with(&driver.context, |page, _| {
            page.painted_cpu_history(page.shown_cpu_history().unwrap())
        });
        if advance {
            driver.collect_three_later_seconds();
        }
        driver
            .view
            .update(&mut driver.context, LiveDashboard::files_chart_wake);
        driver.context.run_until_parked();

        driver.context.update(|window, cx| {
            InputDriver::retain_pointer(window, position, cx);
            driver.view.update(cx, |page, cx| {
                page.cpu_history_hover(&history, cells, position, std::time::Instant::now(), cx);
                assert_eq!(page.reading_target().unwrap().second, second);
            });
        });
        driver.context.run_until_parked();

        let painted = if advance { second + 3 } else { second };
        assert_eq!(driver.page_shown_second(), Some(painted));
    }
    harness.teardown();
}

#[gpui::test]
fn a_move_on_the_previous_heatmap_cannot_select_a_second_after_zoom(cx: &mut TestAppContext) {
    // Keep the old plot across a zoom and deliver a delayed move from its listener.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    let driver = &mut harness.driver;
    let cells = driver.cells();
    let position = driver.heatmap_cell(OPENED_SECOND - 90);
    let history = driver.view.read_with(&driver.context, |page, _| {
        page.painted_cpu_history(page.shown_cpu_history().unwrap())
    });
    driver.show_range(Range::minutes(5));

    driver.view.update(&mut driver.context, |page, cx| {
        page.cpu_history_hover(&history, cells, position, std::time::Instant::now(), cx);
    });
    driver.context.run_until_parked();

    assert!(driver.hovers().is_empty());
    harness.teardown();
}

#[gpui::test]
fn clicking_after_the_last_cpu_sample_stays_inside_the_live_window(cx: &mut TestAppContext) {
    // The last tick ends before the right edge. Click in the remaining blank
    // half second and check that the hold cannot advance into the future.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    let driver = &mut harness.driver;
    driver.show_range(Range::minutes(1));
    let position = driver.cells_point(59.5 / 60.0);
    driver.hover_cells(59.5 / 60.0);

    driver.context.simulate_click(position, Modifiers::none());
    driver.context.run_until_parked();

    assert_eq!(driver.pinned_second(), Some(OPENED_SECOND - 1));
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_a_narrowed_heatmap_shows_the_second_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: once a range narrows the charts, the pointer on the heatmap shows the second drawn
    // under it, and not the one at the same fraction of fifteen minutes, which lies before the
    // recording.
    // Method: open the CPU page over two minutes of half busy CPUs, narrow the range to the ten
    // seconds that end two before the window's clock, hover the middle of the cells, and read
    // the second the page shows, the one whose cell holds the middle of those ten.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    harness.driver.show_range(Range::Between {
        first: OPENED_SECOND - 11,
        last: OPENED_SECOND - 2,
    });

    harness.driver.hover_cells(0.5);

    assert_eq!(harness.driver.page_shown_second(), Some(OPENED_SECOND - 6));
    harness.teardown();
}

#[gpui::test]
fn a_drag_across_the_heatmap_selects_that_stretch_of_time(cx: &mut TestAppContext) {
    // Goal: a drag over the heatmap's cells selects the stretch of time it covers, as a drag
    // over a line chart does.
    // Method: open the CPU page over two minutes of half busy CPUs, press a quarter of the way
    // across the cells, release at three quarters, and read the range, which is the stretch
    // dragging_across_a_chart_zooms_the_charts_to_that_stretch selects with the same drag.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);

    harness.driver.drag_cells(0.25, 0.75);

    assert_eq!(
        harness.driver.range(),
        Range::Between {
            first: OPENED_SECOND - 675,
            last: OPENED_SECOND - 225,
        }
    );
    harness.teardown();
}

#[gpui::test]
fn a_press_on_the_cells_leaves_the_heatmap_unfocused(cx: &mut TestAppContext) {
    // Goal: a press that starts a drag does not focus the heatmap, since a focused heatmap draws
    // its focus ring as a solid fill over the cells.
    // Method: open the CPU page over two minutes of half busy CPUs, press on the middle of the
    // cells, and ask the heatmap's focus handle whether the window focuses it.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);

    harness.driver.press_cells(0.5);

    assert!(!harness.driver.heatmap_is_focused());
    harness.teardown();
}

#[gpui::test]
fn a_hover_on_the_heatmap_of_a_page_opened_again_shows_the_hovered_second(cx: &mut TestAppContext) {
    // Goal: a hover on the heatmap of a CPU page opened again shows the hovered second, as it
    // did before the page was left.
    // Method: open the CPU page over two minutes of half busy CPUs, open Overview and the CPU
    // page again, hover the cell of the second before the newest, and read the second the page
    // shows.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    harness.driver.open_cpu_again();
    let hovered = OPENED_SECOND - 2;

    harness.driver.hover_heatmap_cell(hovered);

    assert_eq!(harness.driver.page_shown_second(), Some(hovered));
    harness.teardown();
}

#[gpui::test]
fn a_click_on_the_heatmap_of_a_page_opened_again_holds_the_clicked_second(cx: &mut TestAppContext) {
    // Goal: a click on the heatmap of a CPU page opened again holds the clicked second, as it
    // did before the page was left.
    // Method: open the CPU page over two minutes of half busy CPUs, open Overview and the CPU
    // page again, click the cell of the second before the newest, and read the held second.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    harness.driver.open_cpu_again();
    let clicked = OPENED_SECOND - 2;
    let cell = harness.driver.heatmap_cell(clicked);

    harness
        .driver
        .context
        .simulate_click(cell, Modifiers::none());
    harness.driver.context.run_until_parked();

    assert_eq!(harness.driver.pinned_second(), Some(clicked));
    harness.teardown();
}

#[gpui::test]
fn a_click_without_motion_on_the_reopened_heatmap_holds_the_clicked_second(
    cx: &mut TestAppContext,
) {
    // Goal: a cell can be picked before a move has previewed its reading.
    // Method: reopen the CPU page under the pointer, then click without moving it.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);
    let driver = &mut harness.driver;
    let clicked = OPENED_SECOND - 2;
    let cell = driver.heatmap_cell(clicked);
    driver.close_and_open_window(Some(cell));
    assert!(!driver.heatmap_is_inspected());

    driver.context.simulate_click(cell, Modifiers::none());
    driver.context.run_until_parked();

    assert_eq!(driver.pinned_second(), Some(clicked));
    harness.teardown();
}

#[gpui::test]
fn the_cells_of_the_heatmap_draw_over_their_rows_and_under_the_cursor(cx: &mut TestAppContext) {
    // Goal: a cell covers the ground of its row and the cursor covers the cells.
    // Method: draw two minutes of two half busy CPUs, then compare the draw orders of the rows'
    // grounds, of the cells and of the cursor's edge wherever two of them overlap.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, HALF_BUSY_PERCENT]);

    let rows = harness.driver.painted(gpui::rgb(crate::charts::GRID));
    let cells = harness.driver.painted(half_busy_color());
    let cursor_edge = harness.driver.painted(crate::charts::alpha(
        crate::live_cpu_history::view::CURSOR_EDGE,
        crate::live_cpu_history::view::CURSOR_EDGE_OPACITY,
    ));

    assert_eq!(rows.len(), 2);
    assert_eq!(cursor_edge.len(), 1);
    assert_draws_over(&cells, &rows);
    assert_draws_over(&cursor_edge, &cells);
    harness.teardown();
}

#[gpui::test]
fn the_cells_of_each_cpu_stand_in_its_own_row(cx: &mut TestAppContext) {
    // Goal: the cells of each logical CPU are drawn in that CPU's row and in no other.
    // Method: draw two minutes of two CPUs, the first half busy and the second fully, so their
    // cells differ in colour, then compare where the cells of each colour stand with the
    // grounds of the two rows, the upper row's first.
    let mut harness = open_busy(cx, [HALF_BUSY_PERCENT, 100]);

    let rows = harness.driver.painted(gpui::rgb(crate::charts::GRID));
    let upper = harness.driver.painted(half_busy_color());
    let lower = harness
        .driver
        .painted(crate::charts::utilization_color(100.0));

    assert_eq!(rows.len(), 2);
    assert!(rows[0].bounds.top() < rows[1].bounds.top());
    assert_stand_in(&upper, &rows[0]);
    assert_stand_in(&lower, &rows[1]);
    harness.teardown();
}

/// How busy the CPUs of most tests are in every tick, in percent.
const HALF_BUSY_PERCENT: u64 = 50;

/// The ticks `open_busy` records, one a second.
const TWO_MINUTES_SECONDS: u64 = 120;

/// Opens the CPU page over a recording of two minutes up to the second before the window's
/// clock, in which CPU 0 and CPU 1 are busy the percent of each tick `busy_percent` gives, in a
/// window tall enough to show every chart, since the files read only the charts in view.
fn open_busy(cx: &mut TestAppContext, busy_percent: [u64; 2]) -> InputHarness {
    let recording = InputHarness::recording();
    append_busy(
        &Recording::open(&recording).unwrap(),
        OPENED_SECOND - TWO_MINUTES_SECONDS,
        busy_percent,
    );

    let mut harness = InputHarness::open_over(cx, "cpu", recording);
    harness.driver.resize_window(1320.0, 4000.0);
    harness
}

/// Appends a tick of run 1 at each of `TWO_MINUTES_SECONDS` wall seconds from `first`, in which
/// CPU 0 and CPU 1 are busy the percent of 100 ticks `busy_percent` gives.
fn append_busy(recording: &Recording, first: u64, busy_percent: [u64; 2]) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for tick in 0..TWO_MINUTES_SECONDS {
        tick_at(&mut second, first + tick, tick);
        for (cpu, busy) in (0..).zip(busy_percent) {
            let readings = [
                ("cpu_user_ticks", busy * tick),
                ("cpu_system_ticks", 0),
                ("cpu_nice_ticks", 0),
                ("cpu_idle_ticks", (100 - busy) * tick),
            ];
            for (reading, ticks) in readings {
                let ticks = num_traits::ToPrimitive::to_f64(&ticks).unwrap();
                second.machine.push(files_value(reading, cpu, ticks));
            }
        }
        let outcome = appender.append(&second, |_| unreachable!("no process is appended"));
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// The colour of a cell of a CPU `HALF_BUSY_PERCENT` busy.
fn half_busy_color() -> gpui::Rgba {
    crate::charts::utilization_color(50.0)
}

/// Every quad of `above` comes later in the draw order than each quad of `below` it overlaps,
/// and at least one pair overlaps.
#[track_caller]
fn assert_draws_over(above: &[gpui::Quad], below: &[gpui::Quad]) {
    let mut overlap_count = 0;
    for upper in above {
        for lower in below {
            if upper.bounds.intersects(&lower.bounds) {
                overlap_count += 1;
                assert!(upper.order > lower.order, "{upper:?} over {lower:?}");
            }
        }
    }
    assert!(
        overlap_count > 0,
        "No quad of the one overlaps a quad of the other."
    );
}

/// There are `cells`, and each stands between the top and the bottom of `row`.
#[track_caller]
fn assert_stand_in(cells: &[gpui::Quad], row: &gpui::Quad) {
    assert!(!cells.is_empty());
    for cell in cells {
        assert_eq!(cell.bounds.top(), row.bounds.top(), "{cell:?} in {row:?}");
        assert_eq!(
            cell.bounds.bottom(),
            row.bounds.bottom(),
            "{cell:?} in {row:?}"
        );
    }
}

impl InputDriver {
    /// The bounds of the heatmap's cells.
    fn cells(&mut self) -> gpui::Bounds<gpui::Pixels> {
        self.context.debug_bounds("cpu-history-cells").unwrap()
    }

    /// Where the heatmap draws the reading of wall second `second`, at the middle row of the cell
    /// that ends at that second, as a reading's cell runs from the tick before it.
    fn heatmap_cell(&mut self, second: u64) -> gpui::Point<gpui::Pixels> {
        let cells = self.cells();
        let fraction = self.view.read_with(&self.context, |dashboard, _| {
            let history = dashboard.shown_cpu_history().unwrap();
            history.fraction(second * SECOND_NS - SECOND_NS / 2)
        });
        let fraction = num_traits::ToPrimitive::to_f32(&fraction).unwrap();

        gpui::point(
            cells.origin.x + cells.size.width * fraction,
            cells.center().y,
        )
    }

    /// The point `fraction` of the way across the heatmap's cells, at their middle row.
    fn cells_point(&mut self, fraction: f32) -> gpui::Point<gpui::Pixels> {
        let cells = self.cells();

        gpui::point(
            cells.origin.x + cells.size.width * fraction,
            cells.center().y,
        )
    }

    /// Rests the pointer on the heatmap's cell of wall second `second`.
    fn hover_heatmap_cell(&mut self, second: u64) {
        let position = self.heatmap_cell(second);
        self.context
            .simulate_mouse_move(position, None, Modifiers::none());
        self.context.run_until_parked();
    }

    /// Rests the pointer `fraction` of the way across the heatmap's cells.
    fn hover_cells(&mut self, fraction: f32) {
        let position = self.cells_point(fraction);
        self.context
            .simulate_mouse_move(position, None, Modifiers::none());
        self.context.run_until_parked();
    }

    /// Drags across the heatmap's cells from `from` of the way across to `to`.
    fn drag_cells(&mut self, from: f32, to: f32) {
        let from = self.cells_point(from);
        let to = self.cells_point(to);
        self.context
            .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        self.context
            .simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        self.context
            .simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        self.context.run_until_parked();
    }

    /// Presses the pointer `fraction` of the way across the heatmap's cells, without releasing.
    fn press_cells(&mut self, fraction: f32) {
        let position = self.cells_point(fraction);
        self.context
            .simulate_mouse_down(position, MouseButton::Left, Modifiers::none());
        self.context.run_until_parked();
    }

    /// Whether the window focuses the heatmap.
    fn heatmap_is_focused(&mut self) -> bool {
        let focus = self.view.read_with(&self.context, |dashboard, _| {
            dashboard.cpu_history_focus.clone().unwrap()
        });

        self.context.update(|window, _| focus.is_focused(window))
    }

    /// Whether the heatmap inspects a second, as a hover or a step makes it.
    fn heatmap_is_inspected(&self) -> bool {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.cpu_inspection.is_some()
        })
    }

    fn range(&self) -> Range {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.range)
    }

    /// Leaves the CPU page for Overview and opens the CPU page again.
    fn open_cpu_again(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.navigate("overview", cx);
            dashboard.navigate("cpu", cx);
        });
        self.context.run_until_parked();
    }

    /// Each quad of `color` that the frame paints over the heatmap's cells.
    fn painted(&mut self, color: impl Into<gpui::Background>) -> Vec<gpui::Quad> {
        let cells = self.cells();
        let color = color.into();
        self.context.update(|window, _| {
            let cells = cells.scale(window.scale_factor());
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| quad.background == color)
                .filter(|quad| quad.bounds.intersects(&cells))
                .collect()
        })
    }
}

/// Nanoseconds in a second.
const SECOND_NS: u64 = 1_000_000_000;
