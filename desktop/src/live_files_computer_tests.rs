use std::path::PathBuf;

use gpui::TestAppContext;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::{Appender, AppenderStart, Recording, Run, Shared};
use recording_files::names::open_name;

use super::tests::{MORNING, append_at, hold_second, set_mode, window_from_files_on};
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboard::{LiveDashboard, Row};
use crate::live_projection::files_projection::tests::recording_path;

/// The facts of the Mac the tests' runs record, an M5 Pro Mac of 64 GiB.
pub(crate) const THIS_MAC: Facts<'static> = Facts {
    model: Some(b"Mac17,8"),
    chip: Some(b"Apple M5 Pro"),
    architecture: Some(b"arm64"),
    cpu_cores: Some(18),
    gpu_cores: Some(20),
    memory_bytes: Some(64 * 1_073_741_824),
    levels: None,
    boot_wall_ns: None,
};

/// The facts of another Mac, an M4 Max Mac of 36 GiB, as an opened recording of another
/// Mac names it.
pub(crate) const OTHER_MAC: Facts<'static> = Facts {
    model: Some(b"Mac16,6"),
    chip: Some(b"Apple M4 Max"),
    architecture: Some(b"arm64"),
    cpu_cores: Some(14),
    gpu_cores: Some(32),
    memory_bytes: Some(36 * 1_073_741_824),
    levels: None,
    boot_wall_ns: None,
};

#[gpui::test]
fn the_computer_page_shows_the_facts_of_the_mac_the_files_recorded(cx: &mut TestAppContext) {
    // Goal: in a window given `--files`, the Computer page's model card shows the facts of the Mac
    // the files recorded, read from the files (TASK-224.8 observation 1).
    // Method: append three seconds from `MORNING` through a run whose facts name an M5 Pro, open
    // the Computer page over the files, and look for each of the card's readings.
    let recording = recording_path("files-computer-facts");
    append_ticks(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        &THIS_MAC,
        MORNING,
    );

    let (page, mut context) = window_from_files_on(cx, "computer", recording, MORNING + 3);

    let shown = [
        "computer-spec:Model identifier:Mac17,8",
        "computer-spec:Chip:Apple M5 Pro",
        "computer-spec:CPU:18 cores",
        "computer-spec:GPU:20 cores",
        "computer-spec:Memory:64 GiB unified memory",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(shown, [true; 5]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_computer_page_of_files_that_hold_no_reading_shows_its_facts_loading(
    cx: &mut TestAppContext,
) {
    // Goal: before the recording's first file, no Mac has recorded the facts the Computer page
    // shows, so its model card shows them loading, rather than unavailable, which says the Mac did
    // not read them (TASK-224.8 observation 1).
    // Method: open a recording, open the Computer page over it before it holds a file, and look
    // for each of the card's facts loading.
    let recording = recording_path("files-computer-no-reading");
    Recording::open(&recording).unwrap();

    let (page, mut context) = window_from_files_on(cx, "computer", recording, MORNING + 3);

    let loading = ["Model identifier", "Chip", "CPU", "GPU", "Memory"].map(|label| {
        let selector = format!("computer-spec:{label}:Loading");
        context.debug_bounds(selector.leak()).is_some()
    });
    assert_eq!(loading, [true; 5]);
    assert!(!reference_shown(&mut context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_computer_page_after_a_read_that_failed_shows_its_facts_unavailable(cx: &mut TestAppContext) {
    // Goal: a read of the files that fails shows nothing it read, so the model card says its
    // facts are unavailable, as the page's status says why, rather than loading, which only a
    // page whose files hold no facts yet says (TASK-224.8 observation 1).
    // Method: open the Computer page over the files of three seconds, let the page enter the
    // recording's directory but not list it, tick the page, whose read fails, and look for the
    // model loading and unavailable.
    let recording = recording_path("files-computer-read-failed");
    append_ticks(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        &THIS_MAC,
        MORNING,
    );
    let (page, mut context) = window_from_files_on(cx, "computer", recording.clone(), MORNING + 3);

    set_mode(&recording, 0o300);
    page.update(&mut context, LiveDashboard::tick);
    context.run_until_parked();
    set_mode(&recording, 0o700);
    context.run_until_parked();

    let shown = ["Loading", "Unavailable"].map(|fact| {
        let selector = format!("computer-spec:Model identifier:{fact}");
        context.debug_bounds(selector.leak()).is_some()
    });
    assert_eq!(shown, [false, true]);
    assert!(!reference_shown(&mut context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_held_of_an_earlier_run_shows_the_facts_of_the_mac_that_run_recorded(
    cx: &mut TestAppContext,
) {
    // Goal: under a hold, every page shows the held second's readings, so where another Mac
    // recorded a later run, the Computer page shows the facts of the Mac that recorded the held
    // second (GLOSSARY Hold; TASK-224.8 observation 1).
    // Method: record two Macs in the same minute with run IDs in reverse order.
    // Open Computer on the newer Mac and then hold the older Mac's first second.
    let recording = recording_path("files-computer-held-run");
    let opened = Recording::open(&recording).unwrap();
    append_ticks(&opened, [2; 16], &THIS_MAC, MORNING);
    append_ticks(&opened, [1; 16], &OTHER_MAC, MORNING + 3);
    let (page, mut context) = window_from_files_on(cx, "computer", recording, MORNING + 6);
    assert!(!reference_shown(&mut context));

    hold_second(&page, &mut context, MORNING);

    assert_eq!(models_shown(&mut context), [true, false]);
    assert!(reference_shown(&mut context));
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn overview_shows_the_macbook_only_for_the_recorded_model_it_depicts(cx: &mut TestAppContext) {
    // Goal: a MacBook heading and drawing describe only the Mac that recorded the selection.
    // Method: switch the hold between a supported model, a different model and a reading
    // with the same chip and no model identifier. Check both rows on every switch.
    let recording = recording_path("files-overview-held-model");
    let opened = Recording::open(&recording).unwrap();
    append_ticks(&opened, [1; 16], &THIS_MAC, MORNING);
    append_ticks(&opened, [2; 16], &OTHER_MAC, MORNING + 3);
    let unnamed = Facts {
        model: None,
        ..THIS_MAC
    };
    append_ticks(&opened, [3; 16], &unnamed, MORNING + 6);
    let (page, mut context) = window_from_files_on(cx, "overview", recording, MORNING + 9);

    for (second, expected) in [(6, false), (0, true), (3, false), (0, true), (6, false)] {
        hold_second(&page, &mut context, MORNING + second);
        let rows = page.read_with(&context, |page, _| {
            let heading = page
                .rows
                .iter()
                .any(|row| matches!(row, Row::Heading(text) if text == "MacBook"));
            let figure = page.rows.iter().any(|row| matches!(row, Row::Hardware));
            (heading, figure)
        });
        assert_eq!(rows, (expected, expected), "second {second}");
    }
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_with_no_reading_shows_the_facts_of_the_newest_mac_the_files_name(
    cx: &mut TestAppContext,
) {
    // Goal: a held second with no reading, as at a missed tick, has no Mac of its own, so the
    // Computer page shows the facts of the Mac that recorded the newest reading the files hold,
    // as the other pages name the chip's levels then (TASK-224.8 observation 1).
    // Method: append three seconds from `MORNING` through run 1 of this Mac, then three through
    // run 2 of another Mac from two seconds after them. Open the Computer page over the files,
    // hold the second between the runs, and read the model identifier its card shows.
    let recording = recording_path("files-computer-held-gap");
    let opened = Recording::open(&recording).unwrap();
    append_ticks(&opened, [1; 16], &THIS_MAC, MORNING);
    append_ticks(&opened, [2; 16], &OTHER_MAC, MORNING + 5);
    let (page, mut context) = window_from_files_on(cx, "computer", recording, MORNING + 8);

    hold_second(&page, &mut context, MORNING + 3);

    assert_eq!(models_shown(&mut context), [false, true]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_missed_tick_shows_the_facts_of_the_newest_mac_the_files_name(cx: &mut TestAppContext) {
    // Goal: a held missed tick has no reading and so no Mac of its own, so the Computer page
    // shows the facts of the Mac that recorded the newest reading the charts drew, as it does
    // between runs (TASK-224.8 observation 1).
    // Method: append ticks 0 and 2 from `MORNING` through run 1 of this Mac, missing tick 1, then
    // three ticks through run 2 of another Mac from five seconds after `MORNING`. Open the
    // Computer page over the files, hold the missed tick's second, and read the model identifier
    // its card shows.
    let recording = recording_path("files-computer-held-missed");
    let opened = Recording::open(&recording).unwrap();
    append_run(&opened, [1; 16], &THIS_MAC, [MORNING, MORNING + 2]);
    append_ticks(&opened, [2; 16], &OTHER_MAC, MORNING + 5);

    let models = models_held(cx, recording, MORNING + 8, MORNING + 1);

    assert_eq!(models, [false, true]);
}

#[gpui::test]
fn a_held_second_whose_file_fails_its_checks_shows_the_facts_of_the_newest_mac_the_files_name(
    cx: &mut TestAppContext,
) {
    // Goal: a file whose header fails its checks is a gap, so a held second it held has no
    // reading, and the Computer page shows the facts of the Mac that recorded the newest reading
    // the charts drew rather than failing to show any (TASK-224.8 observation 1).
    // Method: append three seconds from `MORNING` through run 1 of this Mac, then three through
    // run 2 of another Mac from five seconds after `MORNING`. Rename run 1's file as run 3's, so
    // its header names another run than its name, open the Computer page over the files, hold
    // run 1's middle second, and read the model identifier its card shows.
    let recording = recording_path("files-computer-held-refused");
    let opened = Recording::open(&recording).unwrap();
    append_ticks(&opened, [1; 16], &THIS_MAC, MORNING);
    append_ticks(&opened, [2; 16], &OTHER_MAC, MORNING + 5);
    let open = recording.join("open");
    std::fs::rename(
        open.join(open_name(MORNING / 60, [1; 16], 0).as_str()),
        open.join(open_name(MORNING / 60, [3; 16], 0).as_str()),
    )
    .unwrap();

    let models = models_held(cx, recording, MORNING + 8, MORNING + 1);

    assert_eq!(models, [false, true]);
}

#[gpui::test]
fn a_run_begun_after_a_hold_leaves_the_facts_shown_for_a_held_second_with_no_reading(
    cx: &mut TestAppContext,
) {
    // Goal: under a hold, every page shows the held second's readings rather than the live
    // Mac's, and the charts keep their range, so a run that begins after the hold began leaves
    // the facts the Computer page shows for a held second with no reading (GLOSSARY Hold;
    // TASK-224.8 observation 1).
    // Method: append three seconds from `MORNING` through run 1 of another Mac, then three
    // through run 2 of this Mac from five seconds after `MORNING`. Open the Computer page over
    // the files and hold the second between the runs. Then append a second through run 3 of the
    // other Mac, read the files again as the watch's wake does, and read the model identifier
    // the card shows.
    let recording = recording_path("files-computer-held-new-run");
    let opened = Recording::open(&recording).unwrap();
    append_ticks(&opened, [1; 16], &OTHER_MAC, MORNING);
    append_ticks(&opened, [2; 16], &THIS_MAC, MORNING + 5);
    let (page, mut context) = window_from_files_on(cx, "computer", recording, MORNING + 9);
    hold_second(&page, &mut context, MORNING + 3);

    append_run(&opened, [3; 16], &OTHER_MAC, [MORNING + 8]);
    page.update(&mut context, LiveDashboard::files_chart_read);
    context.run_until_parked();

    assert_eq!(models_shown(&mut context), [true, false]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_held_second_two_runs_read_shows_the_facts_of_the_run_whose_reading_the_page_shows(
    cx: &mut TestAppContext,
) {
    // Goal: where two runs read the held second, as after the clock was set back, the page shows
    // the reading of the run that sorts last, and the Computer page shows the facts of the Mac
    // that recorded that reading rather than the other's (TASK-224.8 observation 1).
    // Method: append three seconds from `MORNING` through run 1 of this Mac and the same three
    // through run 2 of another Mac, which sorts after run 1. Open the Computer page over the
    // files, hold the middle second, and read the model identifier its card shows.
    let recording = recording_path("files-computer-held-two-runs");
    let opened = Recording::open(&recording).unwrap();
    append_ticks(&opened, [1; 16], &THIS_MAC, MORNING);
    append_ticks(&opened, [2; 16], &OTHER_MAC, MORNING);

    let models = models_held(cx, recording, MORNING + 3, MORNING + 1);

    assert_eq!(models, [false, true]);
}

/// The models the Computer page of `recording` names, as `models_shown` reads them, once it
/// holds wall second `held` with its clock at `clock_second`.
fn models_held(
    cx: &mut TestAppContext,
    recording: PathBuf,
    clock_second: u64,
    held: u64,
) -> [bool; 2] {
    let (page, mut context) = window_from_files_on(cx, "computer", recording, clock_second);
    hold_second(&page, &mut context, held);

    let models = models_shown(&mut context);
    close_dashboard_window(&mut context, &page);
    models
}

fn reference_shown(context: &mut gpui::VisualTestContext) -> bool {
    context
        .debug_bounds("computer-schematic-reference")
        .is_some()
}

/// Whether the Computer page's model card in `context` names this Mac's model, and whether it
/// names the other Mac's.
fn models_shown(context: &mut gpui::VisualTestContext) -> [bool; 2] {
    [THIS_MAC, OTHER_MAC].map(|facts| {
        let model = std::str::from_utf8(facts.model.unwrap()).unwrap();
        let selector = format!("computer-spec:Model identifier:{model}");
        context.debug_bounds(selector.leak()).is_some()
    })
}

/// Appends ticks 0 to 2 of run `identity`, the first at wall second `first`, through a run whose
/// facts are `facts`.
pub(crate) fn append_ticks(
    recording: &Recording,
    identity: [u8; 16],
    facts: &Facts<'_>,
    first: u64,
) {
    append_run(recording, identity, facts, [first, first + 1, first + 2]);
}

/// Appends a tick of run `identity`, through a run whose facts are `facts`, at each wall second
/// of `seconds`, each numbered by its seconds past the first, so a second left out is a missed
/// tick.
fn append_run<const COUNT: usize>(
    recording: &Recording,
    identity: [u8; 16],
    facts: &Facts<'_>,
    seconds: [u64; COUNT],
) {
    let mut encoded = [0; FACTS_BYTES_MAX];
    let length = facts_encode(facts, &mut encoded).unwrap();
    let start = AppenderStart {
        retention_offset_ns: 0,
        facts: &encoded[..length],
    };
    let run = Run {
        identity,
        boot: 1,
        shared: Shared::new(),
    };
    let mut appender = Appender::new(recording, run, &start).unwrap();

    for second in seconds {
        append_at(&mut appender, second, second - seconds[0]);
    }
    appender.close();
}
