use gpui::TestAppContext;
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::facts::{Facts, facts_encode};
use recording_files::lifecycle::{Appender, AppenderStart, Recording, Run, Shared};

use super::tests::{MORNING, append_at, set_mode, window_from_files_after, window_from_files_on};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_hover::Target;
use crate::live_projection::files_projection::tests::recording_path;

/// The facts of the Mac the tests' runs record, an M5 Pro Mac of 64 GiB.
pub(super) const THIS_MAC: Facts<'static> = Facts {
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
pub(super) const OTHER_MAC: Facts<'static> = Facts {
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
    // Goal: in a test build given `--files`, the Computer page's model card shows the facts of
    // the Mac the files recorded, read from the files rather than from the worker (TASK-224.8
    // observation 1).
    // Method: append three seconds from `MORNING` through a run whose facts name an M5 Pro, open
    // the Computer page over the files in a window whose worker reads nothing, and look for each
    // of the card's readings.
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
    // shows, so its model card shows them loading, as before the worker's first reading, rather
    // than unavailable, which says the Mac did not read them (TASK-224.8 observation 1).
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
    set_mode(&recording, 0o700);
    context.run_until_parked();

    let shown = ["Loading", "Unavailable"].map(|fact| {
        let selector = format!("computer-spec:Model identifier:{fact}");
        context.debug_bounds(selector.leak()).is_some()
    });
    assert_eq!(shown, [false, true]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn the_computer_page_of_files_that_hold_no_reading_shows_no_fact_the_worker_read(
    cx: &mut TestAppContext,
) {
    // Goal: the files draw the Computer page, so the facts of the live Mac its worker read
    // before, as it reads them for the Self page, never stand in for facts the files do not hold
    // yet (TASK-224.8 observation 1).
    // Method: open a recording, open the Computer page over it before it holds a file, in a
    // window whose worker had read another Mac's facts, and look for that Mac's model and for
    // the model loading.
    let recording = recording_path("files-computer-no-worker-facts");
    Recording::open(&recording).unwrap();

    let (page, mut context) =
        window_from_files_after(cx, "computer", recording, MORNING + 3, |page| {
            page.inventory = vec![("Model identifier".to_owned(), "Mac16,6".to_owned())];
        });

    let shown = [
        "computer-spec:Model identifier:Mac16,6",
        "computer-spec:Model identifier:Loading",
    ]
    .map(|selector| context.debug_bounds(selector).is_some());
    assert_eq!(shown, [false, true]);
    close_dashboard_window(&mut context, &page);
}

#[gpui::test]
fn a_second_held_of_an_earlier_run_shows_the_facts_of_the_mac_that_run_recorded(
    cx: &mut TestAppContext,
) {
    // Goal: under a hold, every page shows the held second's readings, so where another Mac
    // recorded a later run, the Computer page shows the facts of the Mac that recorded the held
    // second (GLOSSARY Hold; TASK-224.8 observation 1).
    // Method: append three seconds from `MORNING` through run 1 of this Mac, then three through
    // run 2 of another Mac. Open the Computer page over the files, hold run 1's oldest second,
    // and read the model identifier its card shows.
    let recording = recording_path("files-computer-held-run");
    let opened = Recording::open(&recording).unwrap();
    append_ticks(&opened, [1; 16], &THIS_MAC, MORNING);
    append_ticks(&opened, [2; 16], &OTHER_MAC, MORNING + 3);
    let (page, mut context) = window_from_files_on(cx, "computer", recording, MORNING + 6);

    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_second(MORNING), cx);
    });
    context.run_until_parked();

    assert_eq!(models_shown(&mut context), [true, false]);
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

    page.update(&mut context, |page, cx| {
        page.pin_target(Target::of_second(MORNING + 3), cx);
    });
    context.run_until_parked();

    assert_eq!(models_shown(&mut context), [false, true]);
    close_dashboard_window(&mut context, &page);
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
pub(super) fn append_ticks(
    recording: &Recording,
    identity: [u8; 16],
    facts: &Facts<'_>,
    first: u64,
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

    for tick in 0..3 {
        append_at(&mut appender, first + tick, tick);
    }
    appender.close();
}
