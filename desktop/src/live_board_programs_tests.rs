use std::fmt::Write as _;
use std::path::PathBuf;

use gpui::TestAppContext;

use super::super::tests::{MORNING, page_files_read, seal_minutes, window_from_files_after};
use super::program_name;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_projection::files_projection::tests::recording_path;
use crate::live_simple::SIMPLE_ROUTE;
use crate::time_range::Range;

/// How many minutes `led_recording` holds, each a file of its own.
const MINUTES: u64 = 3;

/// Whole minutes of a Mac on which Lead's two programs do more than the one of Follow.
fn led_recording(label: &str) -> PathBuf {
    let mut stated = String::new();
    for second in 0..MINUTES * 60 {
        writeln!(stated, "second {}", MORNING + second).unwrap();
        for (pid, program, app, used_ms) in [
            (100, "lead", "Lead", 400),
            (101, "helper", "Lead", 200),
            (200, "follow", "Follow", 100),
        ] {
            writeln!(stated, "process {pid} {program} /Applications/{app}.app").unwrap();
            writeln!(stated, "usage user_ns {used_ms}000000").unwrap();
        }
    }
    let path = recording_path(label);
    recording_files::stated::write(&stated, &path).unwrap();
    seal_minutes(&path, MINUTES);
    path
}

#[gpui::test]
fn a_page_that_splits_the_leading_app_opens_each_file_once(cx: &mut TestAppContext) {
    // Goal: a switch to a page that splits the leading App into its programs waits for one read of
    // the files, since the page before it ranked the Apps already.
    // Method: open Memory, which splits nothing, over sealed minutes, turn to Simple, and count the
    // files the readers open on the way, and the programs the page then has.
    let path = led_recording("programs-led");
    let clock = MORNING + MINUTES * 60;
    let (page, mut context) =
        window_from_files_after(cx, "memory-dashboard", path, clock, |page| {
            page.range = Range::minutes(15);
        });
    let opened = |context: &gpui::VisualTestContext| {
        page.read_with(context, |page, _| {
            page_files_read(page.files_chart.as_ref().unwrap())
        })
    };
    let before = opened(&context);
    assert!(before >= MINUTES, "{before}");

    page.update(&mut context, |page, cx| page.navigate(SIMPLE_ROUTE, cx));
    context.run_until_parked();

    let programs = page.read_with(&context, |page, _| {
        let programs = page.board_programs().unwrap();
        (programs.app_name().unwrap(), programs.parts.len())
    });
    assert_eq!(programs, ("Lead".to_owned(), 2));
    assert_eq!(opened(&context) - before, MINUTES);
    close_dashboard_window(&mut context, &page);
}

#[test]
fn a_program_beside_its_app_goes_by_what_tells_it_apart() {
    // Goal: helpers of one App read apart where the App's name would fill the room.
    // Method: name an App's own executable, two helpers, one that only begins alike, and one that
    // shares nothing.
    let named = |program: &str| program_name("T3 Code", program.to_owned());

    assert_eq!(named("T3 Code"), "Main program");
    assert_eq!(named("T3 Code Helper (Renderer)"), "Helper (Renderer)");
    assert_eq!(named("T3 Codex"), "T3 Codex");
    assert_eq!(named("node"), "node");
    assert_eq!(named("T3 Code "), "T3 Code ");
}
