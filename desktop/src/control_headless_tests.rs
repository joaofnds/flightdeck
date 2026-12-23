use serde_json::{Value, json};

use super::{LINES_MAX, Pages, converse};
use crate::control::failure;
use crate::live_projection::files_projection::tests::{listing, recording_path};

/// Two seconds of two CPUs, the slower busy 30 of its 100 ticks in the second and the faster
/// 60, and of one process of Alpha Two.app at half a core.
const STATED: &str = "cpus 1 1
second 6000
second 6001
reading cpu_user_ticks.0 30
reading cpu_system_ticks.0 0
reading cpu_nice_ticks.0 0
reading cpu_idle_ticks.0 70
reading cpu_user_ticks.1 60
reading cpu_system_ticks.1 0
reading cpu_nice_ticks.1 0
reading cpu_idle_ticks.1 40
process 100 alpha /Applications/Alpha Two.app
usage user_ns 500000000
";

/// What the pages answer `line` with, a command they carry out.
pub(super) fn result(pages: &mut Pages, line: &str) -> Value {
    let reply: Value = serde_json::from_str(&pages.answer(line)).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");

    reply["result"].clone()
}

#[test]
fn answer_reads_the_chart_a_window_over_the_recording_shows() {
    // Goal: a check reads what a page shows of a recording with no app running, since the
    // pages answer the commands a window takes from its control socket.
    // Method: write a recording that states two CPUs' ticks and an App's use of them, open its
    // pages on no screen and with no app, and read the processor chart.
    let stated = recording_path("headless-chart");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();

    let chart = result(&mut pages, "chart board-cpu");

    assert_eq!(
        chart["lines"],
        json!(["Alpha Two", "Other apps", "No app", "Whole Mac"])
    );
    assert_eq!(
        chart["points"],
        json!([
            {"first_second": 6_000, "last_second": 6_000,
             "readings": ["No reading", "No reading", "No reading", "No reading"]},
            {"first_second": 6_001, "last_second": 6_001,
             "readings": ["0.5 cores", "0 cores", "0.4 cores", "0.9 cores"]},
        ])
    );
}

#[test]
fn answer_reads_a_saved_recording_from_its_newest_second() {
    // Goal: the pages show the recording as a window that opened it does, as recorded and from
    // its newest second, since no live Mac stands behind them.
    // Method: open the pages of a stated recording and read where the page stands and the Apps
    // Everything lists.
    let stated = recording_path("headless-newest");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();

    let page = result(&mut pages, "page");

    assert_eq!(page["route"], "everything");
    assert_eq!(page["status"], "Recorded");
    assert_eq!(page["last_second"], 6_001);
    let app = &page["board"]["apps"]["rows"][0];
    assert_eq!(
        (&app["name"], &app["CPU"]),
        (&json!("Alpha Two"), &json!("0.5"))
    );
}

#[test]
fn answer_holds_the_second_a_command_names() {
    // Goal: a check reads what a page shows at a second of the recording, since the pages take
    // the commands that change what a page shows.
    // Method: open the pages of a stated recording, open Heat and power, hold the recording's
    // first second and read where the page stands.
    let stated = recording_path("headless-hold");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate power-dashboard");

    result(&mut pages, "hold 6000");

    let page = result(&mut pages, "page");
    assert_eq!(page["route"], "power-dashboard");
    assert_eq!(page["held_second"], 6_000);
}

#[test]
fn open_refuses_a_folder_that_holds_no_recording() {
    // Goal: a mistyped path is refused by name, rather than read as a recording with no second.
    // Method: open the pages of a folder that does not exist.
    let missing = recording_path("headless-missing");

    let refusal = Pages::open(&missing).err();

    let expected = format!("{} holds no recording", missing.display());
    assert_eq!(refusal, Some(expected));
}

#[test]
fn answer_leaves_the_recording_as_it_was() {
    // Goal: reading a recording's pages costs the recording nothing, so a check may read the
    // user's own.
    // Method: list a stated recording's files with their lengths and times, read its pages
    // through several commands, close them, and list the files again.
    let stated = recording_path("headless-unchanged");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let before = listing(&stated);

    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate apps-dashboard");
    result(&mut pages, "hold 6000");
    result(&mut pages, "page");
    drop(pages);

    assert_eq!(listing(&stated), before);
}

macro_rules! app_command_cases {
    ($($name:ident: $line:expr, $command:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a command that needs the app, its window on a screen, its preferences or
            // its recording process, is refused by name, rather than carried out on pages that
            // have none of them.
            // Method: open the pages of a stated recording and send the command.
            let stated = recording_path(concat!("headless-", stringify!($name)));
            assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
            let mut pages = Pages::open(&stated).unwrap();

            let reply = pages.answer($line);

            let refusal = concat!($command, " needs a running app; help lists what the pages take");
            assert_eq!(reply, failure(refusal));
        }
    )*};
}

app_command_cases! {
    answer_refuses_quit: "quit", "quit";
    answer_refuses_close: "close", "close";
    answer_refuses_show: "show", "show";
    answer_refuses_the_menu_bar: "menu-bar click", "menu-bar";
    answer_refuses_a_screenshot: "screenshot /tmp/page.png", "screenshot";
    answer_refuses_a_capture: "capture /tmp/page.png", "capture";
    answer_refuses_a_click: "click 10 10", "click";
    answer_refuses_retention: "retention less", "retention";
    answer_refuses_settings: "settings", "settings";
    answer_refuses_open_recording: "open-recording /tmp/another", "open-recording";
    answer_refuses_retry_recording: "retry-recording", "retry-recording";
    answer_refuses_a_measured_command: "profile-resume", "profile-resume";
}

#[test]
fn answer_lists_the_commands_the_pages_take() {
    // Goal: help names what the pages take and nothing they refuse, so a caller learns the
    // commands from the pages themselves.
    // Method: open the pages of a stated recording and ask for help.
    let stated = recording_path("headless-help");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();

    let help = result(&mut pages, "help");

    let listed: Vec<&str> = help
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(listed.contains(&"page"), "{listed:?}");
    assert!(listed.contains(&"hold SECOND"), "{listed:?}");
    assert!(!listed.contains(&"quit"), "{listed:?}");
    assert!(!listed.contains(&"screenshot PATH"), "{listed:?}");
}

macro_rules! page_command_cases {
    ($($name:ident: [$($before:expr),*], $line:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the pages carry out a command that reads a page or changes what it shows,
            // since a window on no screen takes it as one on a screen does.
            // Method: open the pages of a stated recording, send the commands that lead to
            // where a window takes the command, and send it.
            let stated = recording_path(concat!("headless-", stringify!($name)));
            assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
            let mut pages = Pages::open(&stated).unwrap();
            $(result(&mut pages, $before);)*

            let reply: Value = serde_json::from_str(&pages.answer($line)).unwrap();

            assert_eq!(reply["ok"], true, "{reply}");
        }
    )*};
}

page_command_cases! {
    answer_takes_state: [], "state";
    answer_takes_hovers: [], "hovers";
    answer_takes_live: [], "live";
    answer_takes_inspect: [], "inspect 6000";
    answer_takes_range: [], "range 5";
    answer_takes_step: ["navigate power-dashboard", "hold 6000"], "step forward";
    answer_takes_hover: ["navigate power-dashboard"], "hover board-cpu 6001";
    answer_takes_table: ["navigate power-dashboard"], "table board-cpu";
    answer_takes_resize: [], "resize 1200 800";
    answer_takes_part: ["navigate simple"], "part memory";
    answer_takes_sort_apps: ["navigate apps-dashboard"], "sort-apps cpu";
    answer_takes_search_apps: ["navigate apps-dashboard"], "search-apps alpha";
    answer_takes_process: ["navigate apps-dashboard"], "process find";
}

#[test]
fn answer_refuses_a_command_no_window_takes() {
    // Goal: a mistyped command is called unknown, rather than one that needs the app.
    // Method: open the pages of a stated recording and send a word no window takes.
    let stated = recording_path("headless-unknown");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();

    let reply = pages.answer("pagee");

    assert_eq!(reply, failure(r#"unknown command "pagee"; try help"#));
}

#[test]
fn converse_answers_each_line_with_one_reply() {
    // Goal: a caller sends the commands as lines and reads one reply a line, as over a
    // window's control socket, so one client speaks to both.
    // Method: open the pages of a stated recording and converse over two lines of commands.
    let stated = recording_path("headless-converse");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();
    let mut output = Vec::new();

    let conversed = converse(
        &mut pages,
        &b"navigate power-dashboard\nchart nothing\n"[..],
        &mut output,
    );

    assert_eq!(conversed, Ok(()));
    let navigated = r#"{"ok":true,"result":null}"#;
    let refused = failure("the page shows no chart nothing");
    assert_eq!(
        String::from_utf8(output).unwrap(),
        format!("{navigated}\n{refused}\n")
    );
}

#[test]
fn converse_refuses_more_lines_than_its_bound() {
    // Goal: a run that never stops sending ends, since one run answers a bounded count of
    // commands.
    // Method: converse over one line more than the bound, each asking for help.
    let stated = recording_path("headless-bound");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();
    let lines = "help\n".repeat(LINES_MAX + 1);
    let mut output = Vec::new();

    let conversed = converse(&mut pages, lines.as_bytes(), &mut output);

    assert_eq!(
        conversed,
        Err(format!("one run answers at most {LINES_MAX} commands"))
    );
    let answered = std::str::from_utf8(&output).unwrap().lines().count();
    assert_eq!(answered, LINES_MAX);
}

/// The pages of three minutes in which Alpha used half a core, the graphics read 61 degrees and
/// macOS found memory pressure normal.
fn pages_of_three_minutes(name: &str) -> Pages {
    let seconds = (6_000..6_180).map(|second| {
        format!(
            "second {second}\nreading gpu_celsius 61\nreading memory_pressure 0\n\
             process 100 alpha /Applications/Alpha.app\nusage user_ns 500000000\n"
        )
    });
    let stated: String = seconds.collect();
    let recording = recording_path(name);
    assert_eq!(recording_files::stated::write(&stated, &recording), Ok(180));

    Pages::open(&recording).unwrap()
}

/// What the line `name` of the graph `id` reads on the page.
fn line_reading(page: &Value, id: &str, name: &str) -> Value {
    let charts = page["board"]["charts"].as_array().unwrap();
    let graph = charts.iter().find(|chart| chart["id"] == id).unwrap();
    let lines = graph["lines"].as_array().unwrap();
    let line = lines.iter().find(|line| line["name"] == name).unwrap();
    line["reading"].clone()
}

#[test]
fn the_newest_seconds_of_an_hour_read_under_the_pointer_and_held() {
    // Goal: a second the hour's chart has drawn no point for yet still shows what was read in it.
    // Method: point at the second before the newest of an hour, then hold it, and read a graph of
    // the page each time.
    let mut pages = pages_of_three_minutes("headless-hour-newest");
    result(&mut pages, "navigate power-dashboard");
    result(&mut pages, "range 60");

    result(&mut pages, "hover board-temperature 6178");
    let pointed = result(&mut pages, "page");
    result(&mut pages, "hover none");
    result(&mut pages, "hold 6178");
    let held = result(&mut pages, "page");

    for page in [pointed, held] {
        let reading = line_reading(&page, "board-temperature", "Graphics");
        assert_eq!(page["shown_second"], 6_178);
        assert_eq!(reading, "61°");
    }
}

#[test]
fn a_dashboard_moved_to_over_an_hour_draws_its_own_graphs() {
    // Goal: a page moved to over a long range shows its readings at once, even where its graphs
    // are as wide as those of the page left.
    // Method: read Disk and network over an hour, move to Heat and power, and read its graph.
    let mut pages = pages_of_three_minutes("headless-moved");
    result(&mut pages, "navigate disk-dashboard");
    result(&mut pages, "range 60");
    result(&mut pages, "page");

    result(&mut pages, "navigate power-dashboard");

    let page = result(&mut pages, "page");
    let reading = line_reading(&page, "board-temperature", "Graphics");
    assert_eq!(reading, "61°");
}

#[test]
fn the_data_table_gives_a_state_no_mean() {
    // Goal: the table never makes a state of the mean of several.
    // Method: open the table of the states over a pressure that stayed normal.
    let mut pages = pages_of_three_minutes("headless-states");
    result(&mut pages, "navigate power-dashboard");

    result(&mut pages, "table board-states");

    let table = result(&mut pages, "page")["table"].clone();
    let pressure = &table["rows"][0]["cells"];
    assert_eq!(pressure[1], "Normal");
    assert_eq!(pressure[2], "");
    assert_eq!(pressure[3], "Normal");
}

#[test]
fn the_data_table_of_a_long_range_says_how_to_find_an_app_s_highest() {
    // Goal: an App's highest reading a long range does not look up is said to be left out, with
    // the way to it, and never reads as a missing reading.
    // Method: open the table of the processor over two hours and then over one.
    let mut pages = pages_of_three_minutes("headless-highest");
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");
    result(&mut pages, "table board-cpu");
    let long = result(&mut pages, "page")["table"].clone();

    result(&mut pages, "table none");
    result(&mut pages, "range 60");
    result(&mut pages, "table board-cpu");

    let hour = result(&mut pages, "page")["table"].clone();
    let note = "Zoom to an hour or less to find the highest of each row.";
    assert_eq!(long["note"], note);
    assert_eq!(long["rows"][0]["cells"][0], "Alpha");
    assert_eq!(long["rows"][0]["cells"][3], "Not looked up");
    assert_eq!(hour["note"], Value::Null);
    assert_eq!(hour["rows"][0]["cells"][3], "0.5 cores");
}
