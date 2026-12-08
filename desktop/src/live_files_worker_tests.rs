use gpui::TestAppContext;

use super::tests::{now_second, recording_of_every_reading, window_from_files_on};
use crate::live_dashboard::input_tests::close_dashboard_window;

macro_rules! unasked_page_cases {
    ($($name:ident, $route:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: in a test build given `--files`, a page the files draw asks its reader for
            // nothing while it follows the newest second, so it reads no LiveSession, which the
            // reader reads only for a command (TASK-224 AC #2; TASK-224.6 scenario 21).
            // Method: append three seconds of every reading ending a second ago, open the page
            // over the files in a window, which ticks it, and count the commands the page sent
            // its reader.
            let recording = recording_of_every_reading(concat!("files-unasked-", $route));

            let (page, mut context) = window_from_files_on(cx, $route, recording, now_second());

            let sent = page.read_with(&context, |page, _| page.worker.commands_sent());
            assert_eq!(sent, 0);
            close_dashboard_window(&mut context, &page);
        }
    )*};
}

unasked_page_cases! {
    an_overview_drawn_from_the_files_asks_its_reader_nothing, "overview";
    a_cpu_page_drawn_from_the_files_asks_its_reader_nothing, "cpu";
    a_memory_page_drawn_from_the_files_asks_its_reader_nothing, "memory";
    a_gpu_page_drawn_from_the_files_asks_its_reader_nothing, "gpu";
    a_storage_page_drawn_from_the_files_asks_its_reader_nothing, "storage";
    an_energy_page_drawn_from_the_files_asks_its_reader_nothing, "energy";
    a_network_page_drawn_from_the_files_asks_its_reader_nothing, "network";
    a_battery_page_drawn_from_the_files_asks_its_reader_nothing, "battery";
    an_apps_page_drawn_from_the_files_asks_its_reader_nothing, "apps";
}
