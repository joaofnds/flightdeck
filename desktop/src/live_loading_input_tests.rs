use gpui::{Bounds, Pixels, TestAppContext, px};

use recording_files::lifecycle::Recording;

use super::{InputDriver, InputHarness};
use crate::live_board::Module;
use crate::live_projection::files_projection::tests::append_every_reading_of_apps;

macro_rules! page_keeps_layout_cases {
    ($($name:ident, $route:literal, $width:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a dashboard a launch can open draws its modules where its first readings leave
            // them, so they move nothing, though they name nine Apps.
            // Method: open the dashboard over a recording that holds no second yet, lay it out,
            // then let three seconds of every reading and nine Apps be recorded and lay it out
            // again.
            let mut harness = open_over_no_second(cx, $route);

            let before = harness.driver.page_layout($width);
            harness.driver.collect_first_seconds_of_nine_apps();
            let after = harness.driver.page_layout($width);

            assert_eq!(before, after);
            harness.teardown();
        }
    )*};
}

page_keeps_layout_cases! {
    everything_keeps_its_layout_when_its_first_readings_arrive, "everything", 1320.0;
    everything_keeps_its_narrow_layout_when_its_first_readings_arrive, "everything", 1000.0;
    apps_keeps_its_layout_when_its_first_readings_arrive, "apps-dashboard", 1320.0;
    memory_keeps_its_layout_when_its_first_readings_arrive, "memory-dashboard", 1320.0;
    disk_and_network_keeps_its_layout_when_its_first_readings_arrive, "disk-dashboard", 1320.0;
    heat_and_power_keeps_its_layout_when_its_first_readings_arrive, "power-dashboard", 1320.0;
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

    /// Where each module of the page lands in a window `width` wide and tall enough to hold them
    /// all.
    fn page_layout(&mut self, width: f32) -> Vec<(String, Bounds<Pixels>)> {
        self.context
            .simulate_resize(gpui::size(px(width), px(7000.0)));
        self.render_pending();

        let modules: Vec<String> = self.view.read_with(&self.context, |dashboard, _| {
            let modules = dashboard.board.dashboard.modules.iter();
            modules
                .map(|(module, _)| page_layout_name(module))
                .collect()
        });
        assert!(!modules.is_empty());
        modules
            .into_iter()
            .map(|module| {
                let selector = format!("board-module:{module}").leak();
                let bounds = self.context.debug_bounds(selector).expect(selector);
                (module, bounds)
            })
            .collect()
    }
}

/// The name `module` is drawn under.
fn page_layout_name(module: &Module) -> String {
    let name = match module {
        Module::Chart(id) => id.as_ref(),
        Module::Apps => "board-apps",
        Module::Parts => "simple-parts-module",
        Module::Answer => "simple-answer",
        Module::Flow => "board-flow",
        Module::Happened => "board-happened",
        Module::ThisMac => "board-this-mac",
        Module::Sensors => "board-sensors",
        Module::Repeats => "board-repeats",
    };
    name.to_owned()
}
