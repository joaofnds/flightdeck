use gpui::{Bounds, Pixels, TestAppContext, px};

use recording_files::lifecycle::Recording;

use super::{InputDriver, InputHarness};
use crate::live_projection::files_projection::tests::append_every_reading_of_apps;

/// Where each row of a page landed, in order, and where each chart card the page draws landed.
#[derive(Debug, PartialEq)]
struct PageLayout {
    rows: Vec<(String, Bounds<Pixels>)>,
    charts: Vec<(String, Bounds<Pixels>)>,
}

macro_rules! page_keeps_layout_cases {
    ($($name:ident, $route:literal, $width:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a page a launch can open, which is the page last shown, draws its rows and
            // charts where its first readings leave them, so they move nothing, though they name
            // nine Apps, the eight a chart by App draws on lines of their own and one for Other.
            // Method: open the page over a recording that holds no second yet, lay it out, then
            // let three seconds of every reading and nine Apps be recorded and lay it out again.
            let mut harness = open_over_no_second(cx, $route);

            let before = harness.driver.page_layout($width);
            harness.driver.collect_first_seconds_of_nine_apps();
            let after = harness.driver.page_layout_like($width, &before);

            assert_eq!(before, after);
            harness.teardown();
        }
    )*};
}

page_keeps_layout_cases! {
    cpu_keeps_its_layout_when_its_first_readings_arrive, "cpu", 1320.0;
    cpu_keeps_its_stacked_layout_when_its_first_readings_arrive, "cpu", 1099.0;
    gpu_keeps_its_layout_when_its_first_readings_arrive, "gpu", 1320.0;
    memory_keeps_its_layout_when_its_first_readings_arrive, "memory", 1320.0;
    energy_keeps_its_layout_when_its_first_readings_arrive, "energy", 1320.0;
    storage_keeps_its_layout_when_its_first_readings_arrive, "storage", 1320.0;
    network_keeps_its_layout_when_its_first_readings_arrive, "network", 1320.0;
    battery_keeps_its_layout_when_its_first_readings_arrive, "battery", 1320.0;
}

#[gpui::test]
fn overview_keeps_its_layout_when_its_first_readings_arrive(cx: &mut TestAppContext) {
    // Goal: when a recorded model identifies the drawing, its heading and figure appear
    // below everything else without moving any chart or row the user was already reading.
    // Method: compare the bounds across the first readings and check the two new rows.
    let mut harness = open_over_no_second(cx, "overview");
    let before = harness.driver.page_layout(1320.0);
    harness.driver.collect_first_seconds_of_nine_apps();
    let after = harness.driver.page_layout_like(1320.0, &before);

    let (unchanged, added) = after.rows.split_at(before.rows.len());
    assert_eq!(before.charts, after.charts);
    assert_eq!(before.rows, unchanged);
    let keys: Vec<&str> = added.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["overview-heading-MacBook", "hardware"]);
    harness.teardown();
}

#[gpui::test]
fn the_apps_page_keeps_what_it_drew_when_its_first_readings_arrive(cx: &mut TestAppContext) {
    // Goal: only the readings name the Apps, so the Apps page draws the rows above the App they
    // choose and the readings add rows below, moving none it drew.
    // Method: open the page over a recording that holds no second yet, lay its rows out, let
    // three seconds of every reading and nine Apps be recorded, lay them out again, then compare
    // the rows both layouts hold.
    let mut harness = open_over_no_second(cx, "apps");

    let before = harness.driver.page_layout_of(1320.0, Vec::new());
    harness.driver.collect_first_seconds_of_nine_apps();
    let after = harness.driver.page_layout_of(1320.0, Vec::new());

    let keys: Vec<&str> = before.rows.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["summary", "app-selector"]);
    assert_eq!(before.rows, after.rows[..before.rows.len()]);
    harness.teardown();
}

/// Opens the window on page `route` over a recording that holds no second yet, as one the
/// collector has just made.
fn open_over_no_second(cx: &mut TestAppContext, route: &str) -> InputHarness {
    let recording = InputHarness::recording();
    Recording::open(&recording).unwrap();

    InputHarness::open_over(cx, route, recording)
}

impl InputDriver {
    /// Appends three seconds of every reading and of nine Apps from the window's clock, as a
    /// collector's first seconds, and lets the clock pass them.
    fn collect_first_seconds_of_nine_apps(&mut self) {
        append_every_reading_of_apps(
            &Recording::open(&self.shown_recording()).unwrap(),
            [2; 16],
            self.clock_second.get(),
            9,
        );

        self.pass_seconds(3);
    }

    /// Lays the page out in a window `width` wide and tall enough to hold every row, then reads
    /// where each row and each chart card the page draws landed. Every row must be laid out.
    fn page_layout(&mut self, width: f32) -> PageLayout {
        let charts = self.view.read_with(&self.context, |dashboard, _| {
            dashboard
                .panels
                .iter()
                .take(64)
                .map(|panel| panel.id.clone())
                .collect()
        });
        self.page_layout_of(width, charts)
    }

    /// The same, reading where the chart cards of `like` landed, each of which the page must
    /// draw.
    fn page_layout_like(&mut self, width: f32, like: &PageLayout) -> PageLayout {
        let charts = like.charts.iter().map(|(id, _)| id.clone()).collect();
        self.page_layout_of(width, charts)
    }

    fn page_layout_of(&mut self, width: f32, charts: Vec<String>) -> PageLayout {
        self.context
            .simulate_resize(gpui::size(px(width), px(7000.0)));
        self.render_pending();

        let keys: Vec<String> = self.view.read_with(&self.context, |dashboard, _| {
            dashboard
                .rows
                .iter()
                .map(crate::live_dashboard::Row::layout_key)
                .collect()
        });
        let rows = keys
            .into_iter()
            .map(|key| {
                let bounds = self.bounds_of(format!("row:{key}"));
                (key, bounds)
            })
            .collect();
        let charts = charts
            .into_iter()
            .map(|id| {
                let bounds = self.bounds_of(format!("chart-card:{id}"));
                (id, bounds)
            })
            .collect();
        PageLayout { rows, charts }
    }

    fn bounds_of(&mut self, selector: String) -> Bounds<Pixels> {
        let selector: &'static str = Box::leak(selector.into_boxed_str());
        self.context
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not laid out"))
    }
}
