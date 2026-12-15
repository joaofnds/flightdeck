use gpui::{Bounds, Modifiers, Pixels, Point, TestAppContext, px};
use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, USER_NS, Usage,
};

use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit};
use crate::live_projection::files_projection::tests::{appender_start, tick_at};

macro_rules! apps_grid_width_case {
    ($name:ident, $width:literal, $columns:literal) => {
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: the Apps page lays its eight charts of a named process group and its four
            // charts of the App in as many columns as its width allows, below the group's table
            // and around the App's totals.
            // Method: open the Apps page over Example, name its worker group, lay the page out
            // at the width, and compare the cards' bounds.
            let mut harness = open_named_worker(cx, $width);

            let bounds = harness.driver.apps_grid_bounds();

            expect_apps_grid(&bounds, $columns);
            harness.teardown();
        }
    };
}

apps_grid_width_case!(apps_grid_keeps_three_named_tracks_at_1100, 1100.0, 3);
apps_grid_width_case!(apps_grid_keeps_two_named_tracks_at_1099, 1099.0, 2);
apps_grid_width_case!(apps_grid_keeps_two_named_tracks_at_640, 640.0, 2);
apps_grid_width_case!(apps_grid_keeps_one_named_track_at_639, 639.0, 1);

#[gpui::test]
fn apps_grid_keeps_overview_context_columns_at_1100(cx: &mut TestAppContext) {
    // Goal: the pressure card takes the first chart column, as the prototype's three compact
    // cards do, and the utilization panel and the correlation chart share the full width.
    // Method: open Overview over three seconds of every reading, lay it out at 1100 points and
    // compare the cards' bounds.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_apps_grid(1100.0);

    let bounds = harness.driver.overview_grid_context_bounds();

    expect_overview_grid_context_span(&bounds);
    harness.teardown();
}

#[gpui::test]
fn apps_grid_reflows_the_same_named_group_across_both_breakpoints(cx: &mut TestAppContext) {
    // Goal: resizing the Apps page across its breakpoints and back keeps the App, the named
    // process group and every chart's reading, and lays the charts out for each width.
    // Method: open the Apps page over Example with its worker group named at 1100 points, then
    // resize to 1099, 640, 639 and 1100, reading the layout, the App, the group and the charts'
    // readings at each width.
    let mut harness = open_named_worker(cx, 1100.0);
    let retained = harness.driver.apps_grid_reading();
    assert_eq!(
        retained.chosen,
        (Some(example_key()), Some(worker_filter()))
    );
    expect_apps_grid(&harness.driver.apps_grid_bounds(), 3);

    for (width, columns) in [(1099.0, 2), (640.0, 2), (639.0, 1), (1100.0, 3)] {
        harness.driver.resize_apps_grid(width);

        expect_apps_grid(&harness.driver.apps_grid_bounds(), columns);
        assert_eq!(harness.driver.apps_grid_reading(), retained);
    }
    harness.teardown();
}

#[gpui::test]
fn apps_grid_empty_third_track_owns_no_history_hitbox(cx: &mut TestAppContext) {
    // Goal: the empty third column of the named group's last row of charts is no chart, so a
    // pointer moving into it from a chart's hover leaves the hover and shows the newest second.
    // Method: open the Apps page over Example with its worker group named at 1100 points, hover
    // the second before the newest on the group's CPU chart, move into the column beside its
    // last chart, and read the second the page shows and the chart's tooltip.
    let mut harness = open_named_worker(cx, 1100.0);
    let bounds = harness.driver.apps_grid_bounds();
    let empty = gpui::point(bounds.named[2].center().x, bounds.named[7].center().y);
    harness
        .driver
        .hover_previous_second_on("live-process-group-cpu-plot");
    assert_eq!(harness.driver.page_shown_second(), Some(OPENED_SECOND - 2));

    harness.driver.move_apps_grid_pointer(empty);

    expect_empty_apps_grid_track(&bounds, empty);
    assert_eq!(harness.driver.page_shown_second(), Some(OPENED_SECOND - 1));
    assert!(
        !harness
            .driver
            .reading_is_visible("chart-tooltip:live-process-group-cpu")
    );
    harness.teardown();
}

#[gpui::test]
fn reopening_apps_waits_for_pointer_motion_before_previewing_history(cx: &mut TestAppContext) {
    // Goal: a chart opening under a stationary pointer must still show the latest reading.
    // Method: lay out the reopened window with the pointer over an older second, then move
    // within the same plot and leave it, reading the App's second at each step.
    let mut harness = open_named_worker(cx, 1320.0);
    let driver = &mut harness.driver;
    let plot = "live-process-group-cpu-plot";
    let pointer = driver.held_second_position(plot, OPENED_SECOND - 3);

    driver.close_and_open_window(Some(pointer));

    assert!(driver.plot_bounds(plot).contains(&pointer));
    assert_eq!(
        driver.chart_accessibility_reading("live-app-cpu").0,
        Some(OPENED_SECOND - 1)
    );
    assert!(!driver.cursor_is_visible(plot));
    driver.hover_previous_second_on(plot);
    assert_eq!(
        driver.chart_accessibility_reading("live-app-cpu").0,
        Some(OPENED_SECOND - 2)
    );
    driver.leave_plot(plot, PlotExit::Sidebar);
    assert_eq!(
        driver.chart_accessibility_reading("live-app-cpu").0,
        Some(OPENED_SECOND - 1)
    );
    harness.teardown();
}

#[gpui::test]
fn apps_grid_hover_reads_the_hovered_second_and_restores_the_newest_on_exit(
    cx: &mut TestAppContext,
) {
    // Goal: a hover on the named group's CPU chart reads the group and the App at the hovered
    // second, keeps the group named and the charts where they stood, and leaving reads the
    // newest second again.
    // Method: open the Apps page over Example with its worker group named at 1100 points, hover
    // the second before the newest on the group's CPU chart, read the group's and the App's CPU
    // readings, the group's picker and the layout, leave for the sidebar and read them again.
    let mut harness = open_named_worker(cx, 1100.0);
    let before = harness.driver.apps_grid_bounds();

    harness
        .driver
        .hover_previous_second_on("live-process-group-cpu-plot");

    let hovered = harness.driver.apps_grid_reading();
    assert!(hovered.cpu_readings[0].ends_with("120%"), "{hovered:?}");
    assert!(hovered.cpu_readings[1].ends_with("130%"), "{hovered:?}");
    assert_eq!(hovered.chosen.1, Some(worker_filter()));
    expect_apps_grid_anchor(&before, &harness.driver.apps_grid_bounds());
    harness
        .driver
        .leave_plot("live-process-group-cpu-plot", PlotExit::Sidebar);
    let newest = harness.driver.apps_grid_reading();
    assert!(newest.cpu_readings[0].ends_with("240%"), "{newest:?}");
    assert!(newest.cpu_readings[1].ends_with("260%"), "{newest:?}");
    expect_apps_grid_anchor(&before, &harness.driver.apps_grid_bounds());
    harness.teardown();
}

/// The bounds of the Apps page's charts of a named process group, of its charts of the App, of
/// the named group's row and of the App's totals.
struct AppsGridBounds {
    named: [Bounds<Pixels>; 8],
    app: [Bounds<Pixels>; 4],
    group_row: Bounds<Pixels>,
    totals: Bounds<Pixels>,
}

/// What the Apps page shows of its App: the App and the process group it chose, and the readings
/// of every chart the layout tests read, the group's and the App's CPU first.
#[derive(Debug, PartialEq)]
struct AppsGridReading {
    chosen: (Option<crate::live_request::AppKey>, Option<String>),
    cpu_readings: [String; 2],
    memory_readings: [String; 2],
}

struct OverviewGridBounds {
    primary_first: Bounds<Pixels>,
    primary_last: Bounds<Pixels>,
    pressure: Bounds<Pixels>,
    utilization: Bounds<Pixels>,
    correlation: Bounds<Pixels>,
}

fn expect_apps_grid(bounds: &AppsGridBounds, columns: usize) {
    expect_apps_grid_tracks(&bounds.named, columns);
    expect_apps_grid_tracks(&bounds.app, columns.min(2));
    assert!(bounds.group_row.bottom() < bounds.named[0].top());
    assert!(
        bounds
            .named
            .iter()
            .all(|card| card.bottom() < bounds.totals.top())
    );
    assert!(bounds.totals.bottom() < bounds.app[0].top());
}

fn expect_apps_grid_tracks(cards: &[Bounds<Pixels>], columns: usize) {
    assert!((1..=3).contains(&columns));
    let width = cards[0].size.width;
    for (index, card) in cards.iter().enumerate() {
        expect_apps_grid_coordinate(card.size.width, width);
        let column = u8::try_from(index % columns).unwrap();
        let left = cards[0].left() + (width + px(8.0)) * f32::from(column);
        expect_apps_grid_coordinate(card.left(), left);
        let first = index / columns * columns;
        expect_apps_grid_coordinate(card.top(), cards[first].top());
        if index >= columns {
            let previous = &cards[first - columns..first];
            let bottom = previous.iter().map(Bounds::bottom).max().unwrap();
            expect_apps_grid_coordinate(card.top() - bottom, px(8.0));
        }
    }
}

fn expect_apps_grid_coordinate(actual: Pixels, expected: Pixels) {
    assert!(
        (actual - expected).as_f32().abs() <= 1.0,
        "{actual:?} != {expected:?}"
    );
}

fn expect_overview_grid_context_span(bounds: &OverviewGridBounds) {
    expect_apps_grid_coordinate(bounds.pressure.size.width, bounds.primary_first.size.width);
    expect_apps_grid_coordinate(bounds.pressure.left(), bounds.primary_first.left());
    // The details panel that holds them is inset by its border and padding.
    expect_apps_grid_coordinate(
        bounds.utilization.left(),
        bounds.primary_first.left() + px(13.0),
    );
    expect_apps_grid_coordinate(
        bounds.correlation.left() - bounds.utilization.right(),
        px(8.0),
    );
    expect_apps_grid_coordinate(
        bounds.correlation.right(),
        bounds.primary_last.right() - px(13.0),
    );
    expect_apps_grid_coordinate(bounds.correlation.top(), bounds.utilization.top());
    assert!(bounds.utilization.size.width < bounds.correlation.size.width);
    assert!(bounds.pressure.bottom() < bounds.correlation.top());
}

fn expect_empty_apps_grid_track(bounds: &AppsGridBounds, pointer: Point<Pixels>) {
    assert!(bounds.named.iter().all(|card| !card.contains(&pointer)));
    assert!(bounds.app.iter().all(|card| !card.contains(&pointer)));
    assert!(pointer.x > bounds.named[7].right());
}

fn expect_apps_grid_anchor(before: &AppsGridBounds, after: &AppsGridBounds) {
    assert_eq!(before.named, after.named);
    assert_eq!(before.app, after.app);
}

/// The bundle of the App whose process groups the Apps page tests draw.
pub(super) const EXAMPLE_APP: &str = "/Applications/Example.app";

/// The disk reading of the worker group's row of the process group table, which reads no disk.
const WORKER_DISK_CELL: &str = "executable-disk:hex:776f726b6572:0.0 B/s";

/// The percent of a core each of the worker group's two processes and the helper take at each
/// of the three seconds `append_example` records. The first second has no rate, since a rate
/// takes two ticks in a row, so the second before the newest reads the worker group at 120%
/// and Example at 130%, and the newest second at 240% and 260%.
const EXAMPLE_CPU_PERCENT: [[u64; 2]; 3] = [[10, 5], [60, 10], [120, 20]];

/// Opens the Apps page over Example's three seconds up to the second before the window's
/// clock, names the worker group by a click on its row, and lays the page out `width` points
/// wide.
fn open_named_worker(cx: &mut TestAppContext, width: f32) -> InputHarness {
    let recording = InputHarness::recording();
    append_example(&Recording::open(&recording).unwrap(), OPENED_SECOND - 3);
    let mut harness = InputHarness::open_over(cx, "apps", recording);
    harness.driver.resize_apps_grid(1536.0);
    harness.driver.click_worker_row();
    harness.driver.resize_apps_grid(width);
    harness
}

/// Appends a tick of run 1 at each of three wall seconds from `first`, each with Example's two
/// worker processes and its helper reading the CPU `EXAMPLE_CPU_PERCENT` gives.
fn append_example(recording: &Recording, first: u64) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for (tick, [worker, helper]) in (0..).zip(EXAMPLE_CPU_PERCENT) {
        tick_at(&mut second, first + tick, tick);
        for (pid, program, cpu) in [(10, 0, worker), (11, 0, worker), (12, 1, helper)] {
            let mut values = [0; PROCESS_READINGS];
            values[USER_NS] = i64::try_from(cpu * 10_000_000).unwrap();
            second.processes.push(example_process(pid, program, values));
        }
        assert_eq!(appender.append(&second, example_program), Outcome::Written);
    }
    appender.close();
}

/// Example's program `program`: its worker for 0, its helper for 1 and its renderer for any
/// other.
pub(super) fn example_program(program: u32) -> Program<'static> {
    let executable_name: &[u8] = match program {
        0 => b"worker",
        1 => b"helper",
        _ => b"renderer",
    };
    Program {
        executable_name,
        app_path: Some(EXAMPLE_APP.as_bytes()),
    }
}

/// The process `pid` of Example's program `program`, attributed to Example, which read `values`
/// in the tick.
pub(super) fn example_process(
    pid: i32,
    program: u32,
    values: [i64; PROCESS_READINGS],
) -> SecondProcess {
    SecondProcess {
        identity: ProcessIdentity {
            pid,
            unique_id: u64::try_from(pid).unwrap(),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// The key of Example.
fn example_key() -> crate::live_request::AppKey {
    crate::live_request::AppKey {
        kind: "bundle".into(),
        bytes_hex: crate::live_request::app_key_bytes_hex(EXAMPLE_APP.as_bytes()),
    }
}

/// The page's filter of the worker group, as the process group table keys it.
fn worker_filter() -> String {
    format!("hex:{}", crate::live_request::app_key_bytes_hex(b"worker"))
}

impl InputDriver {
    fn resize_apps_grid(&mut self, width: f32) {
        self.resize_window(width, 8000.0);
    }

    /// Clicks the worker group's disk reading in the process group table, as a person names the
    /// group by a click on its row.
    fn click_worker_row(&mut self) {
        let bounds = self.context.debug_bounds(WORKER_DISK_CELL).unwrap();
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    fn overview_grid_context_bounds(&mut self) -> OverviewGridBounds {
        OverviewGridBounds {
            primary_first: self.context.debug_bounds("chart-card:live-cpu").unwrap(),
            primary_last: self.context.debug_bounds("chart-card:live-memory").unwrap(),
            pressure: self
                .context
                .debug_bounds("chart-card:live-memory-pressure")
                .unwrap(),
            utilization: self
                .context
                .debug_bounds("overview-context:utilization")
                .unwrap(),
            correlation: self
                .context
                .debug_bounds("chart-card:live-correlation")
                .unwrap(),
        }
    }

    fn apps_grid_bounds(&mut self) -> AppsGridBounds {
        AppsGridBounds {
            named: [
                "chart-card:live-process-group-cpu",
                "chart-card:live-process-group-resident",
                "chart-card:live-process-group-footprint",
                "chart-card:live-process-group-disk",
                "chart-card:live-process-group-power",
                "chart-card:live-process-group-wakeups",
                "chart-card:live-process-group-pageins",
                "chart-card:live-process-group-threads",
            ]
            .map(|id| self.context.debug_bounds(id).expect(id)),
            app: [
                "chart-card:live-app-cpu",
                "chart-card:live-app-resident",
                "chart-card:live-app-disk",
                "chart-card:live-app-power",
            ]
            .map(|id| self.context.debug_bounds(id).expect(id)),
            group_row: self.context.debug_bounds(WORKER_DISK_CELL).unwrap(),
            totals: self.context.debug_bounds("Selected app totals").unwrap(),
        }
    }

    fn apps_grid_reading(&self) -> AppsGridReading {
        self.view.read_with(&self.context, |dashboard, _| {
            let reading = |id: &str| {
                let panel = dashboard
                    .panels
                    .iter()
                    .find(|panel| panel.id == id)
                    .unwrap();
                dashboard.chart_accessibility_reading(panel).1
            };
            AppsGridReading {
                chosen: (
                    dashboard.request.app.clone(),
                    dashboard.request.executable.clone(),
                ),
                cpu_readings: ["live-process-group-cpu", "live-app-cpu"].map(reading),
                memory_readings: ["live-process-group-resident", "live-app-resident"].map(reading),
            }
        })
    }

    fn move_apps_grid_pointer(&mut self, position: Point<Pixels>) {
        self.context
            .simulate_mouse_move(position, None, Modifiers::none());
        self.context.run_until_parked();
    }
}
