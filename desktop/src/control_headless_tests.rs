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
fn result(pages: &mut Pages, line: &str) -> Value {
    let reply: Value = serde_json::from_str(&pages.answer(line)).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");

    reply["result"].clone()
}

#[test]
fn answer_reads_the_chart_a_window_over_the_recording_shows() {
    // Goal: a check reads what a page shows of a recording with no app running, since the
    // pages answer the commands a window takes from its control socket.
    // Method: write a recording that states two CPUs' ticks, open its pages on no screen and
    // with no app, and read the CPU chart.
    let stated = recording_path("headless-chart");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();

    let chart = result(&mut pages, "chart live-cpu");

    assert_eq!(chart["lines"], json!(["All cores", "Performance", "Super"]));
    assert_eq!(
        chart["points"],
        json!([
            {"first_second": 6_000, "last_second": 6_000,
             "readings": ["Unavailable", "Unavailable", "Unavailable"]},
            {"first_second": 6_001, "last_second": 6_001, "readings": ["45%", "30%", "60%"]},
        ])
    );
}

#[test]
fn answer_reads_a_saved_recording_from_its_newest_second() {
    // Goal: the pages show the recording as a window that opened it does, as recorded and from
    // its newest second, since no live Mac stands behind them.
    // Method: open the pages of a stated recording and read where the page stands and the Apps
    // Overview ranks by CPU.
    let stated = recording_path("headless-newest");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();

    let page = result(&mut pages, "page");

    assert_eq!(page["route"], "overview");
    assert_eq!(page["status"], "Recorded");
    assert_eq!(page["last_second"], 6_001);
    let rows = page["rows"].as_array().unwrap();
    let rankings = rows.iter().find(|row| row["kind"] == "overview-rankings");
    let entry = &rankings.unwrap()["rankings"][0]["entries"][0];
    assert_eq!(
        (&entry["app"], &entry["reading"]),
        (&json!("Alpha Two"), &json!("50.0%"))
    );
}

#[test]
fn answer_holds_the_second_a_command_names() {
    // Goal: a check reads what a page shows at a second of the recording, since the pages take
    // the commands that change what a page shows.
    // Method: open the pages of a stated recording, open the CPU page, hold the recording's
    // first second and read where the page stands.
    let stated = recording_path("headless-hold");
    assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate cpu");

    result(&mut pages, "hold 6000");

    let page = result(&mut pages, "page");
    assert_eq!(page["route"], "cpu");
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
    result(&mut pages, "navigate apps");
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
    answer_refuses_a_click: "click 10 10", "click";
    answer_refuses_retention: "retention less", "retention";
    answer_refuses_settings: "settings", "settings";
    answer_refuses_open_recording: "open-recording /tmp/another", "open-recording";
    answer_refuses_retry_recording: "retry-recording", "retry-recording";
    answer_refuses_a_measured_command: "profile-resume", "profile-resume";
}

#[test]
fn comparing_two_points_covers_the_charts_and_then_restores_the_original_pin() {
    // Change the same process from idle to half a core in a saved recording.
    let path = recording_path("headless-changes");
    let stated = "second 6000
process 100 alpha
second 6001
process 100 alpha
second 6002
process 100 alpha
usage user_ns 500000000";
    assert_eq!(recording_files::stated::write(stated, &path), Ok(3));
    let mut pages = Pages::open(&path).unwrap();

    result(&mut pages, "hold 6002");
    result(&mut pages, "changes pick");
    result(&mut pages, "hold 6001");
    let report = result(&mut pages, "changes");

    assert_eq!(report["state"], "ready", "{report}");
    assert_eq!(report["apps"][0]["change"], "+50 pp");
    assert_eq!(report["processes"][0]["before"], "0%");
    assert_eq!(result(&mut pages, "page")["rows"], json!([]));
    let refused: Value = serde_json::from_str(&pages.answer("hold 6000")).unwrap();
    assert_eq!(refused["ok"], false);

    result(&mut pages, "changes close");
    assert_eq!(result(&mut pages, "page")["held_second"], 6_002);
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
    answer_takes_rows: [], "rows";
    answer_takes_hovers: [], "hovers";
    answer_takes_live: [], "live";
    answer_takes_inspect: [], "inspect 6000";
    answer_takes_range: [], "range 5";
    answer_takes_step: ["navigate cpu", "hold 6000"], "step forward";
    answer_takes_hover: ["navigate cpu"], "hover live-cpu 6001";
    answer_takes_table: ["navigate cpu"], "table live-cpu";
    answer_takes_line: [], "line live-cpu hidden Super";
    answer_takes_resize: [], "resize 1200 800";
    answer_takes_picker: ["navigate apps"], "picker app";
    answer_takes_sort_apps: ["navigate apps", "picker app"], "sort-apps cpu";
    answer_takes_search_apps: ["navigate apps", "picker app"], "search-apps alpha";
    answer_takes_process: ["navigate apps"], "process find";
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
        &b"navigate cpu\nchart nothing\n"[..],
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
