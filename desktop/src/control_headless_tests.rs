use std::fmt::Write;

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
        json!(["Alpha Two", "Other apps", "Rest of the Mac", "Whole Mac"])
    );
    assert_eq!(
        chart["points"],
        json!([
            {"first_second": 6_000, "last_second": 6_000,
             "readings": ["No reading", "No reading", "No reading", "No reading"]},
            {"first_second": 6_001, "last_second": 6_001,
             "readings": ["25%", "0%", "20%", "45%"]},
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
        (&json!("Alpha Two"), &json!("25%"))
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
    assert!(!listed.contains(&"screenshot PATH [at-once]"), "{listed:?}");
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
fn the_data_table_of_a_long_range_names_and_holds_an_app_s_highest_second() {
    // Goal: an App's highest second is found over any range, since the spans keep it, and the page
    // can hold it.
    // Method: let Alpha take a whole core for one second in the middle of twenty minutes, and read
    // its row over four hours and what holding it shows.
    let (row, held) = highest_over_four_hours("headless-highest", 6_605);

    assert_eq!(row["cells"][0], "Alpha Two");
    assert_eq!(row["cells"][3], "50%");
    assert_eq!(row["highest_second"], 6_605);
    assert_eq!(held, 6_605);
}

#[test]
fn an_app_s_highest_second_is_found_in_the_newest_minute() {
    // Goal: a table that follows the live Mac never gives an App a highest below what it reads now.
    // Method: let Alpha take a whole core for one second of the last half minute, which no whole
    // span covers yet, and read its row over four hours and what holding it shows.
    let (row, held) = highest_over_four_hours("headless-highest-newest", 7_205);

    assert_eq!(row["cells"][3], "50%");
    assert_eq!(row["highest_second"], 7_205);
    assert_eq!(held, 7_205);
}

/// The row of Alpha in the processor's Data table over the four hours up to a recording's end, in
/// which it took a whole core in second `second` alone, and the second the page shows once the
/// row's highest is held.
fn highest_over_four_hours(label: &str, second: u32) -> (Value, Value) {
    let stated = recording_path(label);
    let text = burst_stated_until(7_210, (second..second + 1, 0..0));
    recording_files::stated::write(&text, &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 240");
    result(&mut pages, "table board-cpu");
    let row = result(&mut pages, "page")["table"]["rows"][1].clone();

    result(&mut pages, "hold-highest Alpha Two");
    (row, result(&mut pages, "page")["held_second"].clone())
}

#[test]
fn the_data_table_reads_the_second_its_column_names() {
    // Goal: the table never puts a mean of seconds under the time of one, and drops the column
    // over a range in which the user named no second.
    // Method: let Alpha take a whole core in the last second of four hours, whose points stand for
    // a minute, and read its row, then that of ten minutes before it.
    let stated = recording_path("headless-table-second");
    let text = burst_stated_over(7_199..7_200, 0..0);
    recording_files::stated::write(&text, &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 240");
    result(&mut pages, "table board-cpu");
    let newest = result(&mut pages, "page")["table"].clone();

    result(&mut pages, "table none");
    result(&mut pages, "drag-range board-cpu 6300 6900");
    result(&mut pages, "table board-cpu");
    let dragged = result(&mut pages, "page")["table"].clone();

    let today = crate::live_board_bar::today_or(7_199);
    let at = format!("At {}", crate::chart_axes::clock_dated(7_199, today, true));
    assert_eq!(newest["selected"], at);
    assert_eq!(newest["rows"][1]["cells"][0], "Alpha Two");
    assert_eq!(newest["rows"][1]["cells"][1], "50%");
    let headings = json!(["Line", "Average", "Highest", "Read at"]);
    assert_eq!(dragged["headings"], headings);
    assert_eq!(dragged["rows"][1]["cells"][1], "5.0%");
}

#[test]
fn the_list_of_processes_counts_the_newest_part_of_its_range() {
    // Goal: a process that began to work a moment ago stands in the list, though the minute the
    // list averages over has not ended.
    // Method: let Alpha take a whole core in the last twenty seconds of a recording whose last
    // minute is half over, and read its mean over the minutes the list names.
    let stated = recording_path("headless-processes-newest");
    let text = burst_stated_until(7_210, (7_190..7_210, 0..0));
    recording_files::stated::write(&text, &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 15");
    result(&mut pages, "list processes");

    let apps = result(&mut pages, "page")["board"]["apps"].clone();

    let clock = |second| crate::chart_axes::clock(second, false);
    let ends = format!(" {} – {}", clock(6_360), clock(7_209));
    assert!(apps["note"].as_str().unwrap().ends_with(&ends));
    assert_eq!(apps["rows"][0]["name"], "alpha");
    // Twenty seconds at a core and 830 at a tenth of one.
    assert_eq!(apps["rows"][0]["CPU"], "6.1%");
}

/// Twenty minutes in which `alpha` uses a tenth of a core, but for three seconds of a whole one.
fn burst_stated() -> String {
    burst_stated_over(6_312..6_315, 0..0)
}

/// As `burst_stated`, with the whole core over the seconds `whole`, and no reading over `missed`.
fn burst_stated_over(whole: std::ops::Range<u32>, missed: std::ops::Range<u32>) -> String {
    burst_stated_until(7_200, (whole, missed))
}

/// As `burst_stated_over`, of the seconds before `end`.
fn burst_stated_until(
    end: u32,
    (whole, missed): (std::ops::Range<u32>, std::ops::Range<u32>),
) -> String {
    let mut stated = String::from("cpus 1 1\nsecond 6000\n");
    for second in (6_001..end).filter(|second| !missed.contains(second)) {
        if missed.end == second {
            // The seconds of a run follow each other.
            stated.push_str("run\n");
        }
        let burst = whole.contains(&second);
        let (busy, idle, used) = if burst {
            (100, 0, 1_000)
        } else {
            (10, 90, 100)
        };
        for line in [
            format!("second {second}"),
            format!("reading cpu_user_ticks.0 {busy}"),
            "reading cpu_system_ticks.0 0".into(),
            "reading cpu_nice_ticks.0 0".into(),
            format!("reading cpu_idle_ticks.0 {idle}"),
            "reading cpu_user_ticks.1 0".into(),
            "reading cpu_system_ticks.1 0".into(),
            "reading cpu_nice_ticks.1 0".into(),
            "reading cpu_idle_ticks.1 100".into(),
            "process 100 alpha /Applications/Alpha Two.app".into(),
            format!("usage user_ns {used}000000"),
        ] {
            stated.push_str(&line);
            stated.push('\n');
        }
    }
    stated
}

#[test]
fn condense_says_what_each_graphs_points_show() {
    // Goal: a check changes what the points show and reads it back from the page, the heading of
    // a graph and the card under the pointer.
    // Method: twenty minutes with one burst of three seconds, read under each way.
    let stated = recording_path("headless-condense");
    recording_files::stated::write(&burst_stated(), &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 20");
    let mut said = |way: &str| {
        result(&mut pages, &format!("condense {way}"));
        result(&mut pages, "hover board-cpu 6313");
        let page = result(&mut pages, "page");
        let charts = page["board"]["charts"].as_array().unwrap();
        let chart = charts.iter().find(|chart| chart["id"] == "board-cpu");
        assert_eq!(page["condense"], way);
        let points = chart.unwrap()["points"].as_str().unwrap().to_owned();
        // The line draws a mean only on average, and only then may the rows pass it by.
        let averages = &page["hover_averages"];
        assert_eq!(averages.is_object(), way == "average");
        if way == "average" {
            assert_eq!(averages["title"], "10 s average");
            // Three seconds of one core and seven of a tenth.
            assert_eq!(averages["rows"][0], "19%");
        }
        (points, page["hover_highest"].as_str().unwrap().to_owned())
    };
    let clock = |second| crate::chart_axes::clock(second, true);

    let (average, busiest, highest) = (said("average"), said("busiest"), said("highest"));

    assert_eq!(average.0, "10 s averages");
    let at_highest = format!("Whole Mac reached 50% at {}", clock(6_312));
    assert_eq!(average.1, at_highest);
    assert_eq!(busiest.0, "busiest 2 s in 10 s");
    let from = clock(6_312);
    let at_busiest = format!("Whole Mac averaged 50% for 2 s from {from}");
    assert_eq!(busiest.1, at_busiest);
    assert_eq!(highest.0, "highest second in 10 s");
    assert_eq!(highest.1, at_highest);
}

#[test]
fn the_highest_second_of_a_long_range_names_the_busiest_minute_and_the_second() {
    // Goal: past three hours a graph by highest seconds draws the busiest minute, says so, and
    // still gives the highest second under the pointer.
    // Method: one burst of three seconds, and four hours later a few more minutes so that the
    // recording fills the range, read over the three hours around it and over all of it.
    let stated = recording_path("headless-condense-long");
    let text = burst_stated_until(21_100, (6_312..6_315, 6_400..21_000));
    recording_files::stated::write(&text, &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "condense highest");
    result(&mut pages, "range 360");
    let mut said = |shown: &str| {
        result(&mut pages, shown);
        result(&mut pages, "hover board-cpu 6313");
        let page = result(&mut pages, "page");
        let charts = page["board"]["charts"].as_array().unwrap();
        let chart = charts.iter().find(|chart| chart["id"] == "board-cpu");
        let points = chart.unwrap()["points"].as_str().unwrap().to_owned();
        (points, page["hover_highest"].as_str().unwrap().to_owned())
    };
    let clock = |second| crate::chart_axes::clock(second, true);

    let (short, long) = (said("drag-range board-cpu 6000 16799"), said("range back"));

    let reached = format!("reached 50% at {}", clock(6_312));
    assert_eq!(short.0, "highest second in 1 min");
    assert_eq!(short.1, format!("Whole Mac {reached}"));
    assert_eq!(long.0, "busiest minute in 2 min");
    // Three seconds of one core and 57 of a tenth.
    let minute = format!("averaged 7.2% for 1 min from {}", clock(6_300));
    assert_eq!(long.1, format!("Whole Mac {minute}. It {reached}."));
}

#[test]
fn following_a_brief_process_shows_the_seconds_around_it() {
    // Goal: a press on a process that ran for twelve seconds of twenty minutes shows what it did
    // rather than a sliver, says where it was not running, and one press leads back.
    // Method: follow it from the search, read the range and the graph's heading at a second of its
    // and at one after it, and go back.
    let mut stated = String::from("cpus 1 1\nsecond 6000\n");
    for second in 6_001..7_200 {
        writeln!(stated, "second {second}\nprocess 100 alpha").unwrap();
        if (6_600..6_612).contains(&second) {
            stated.push_str("process 200 brief\nusage user_ns 500000000\n");
        }
    }
    let recording = recording_path("headless-brief");
    recording_files::stated::write(&stated, &recording).unwrap();
    let mut pages = Pages::open(&recording).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 20");
    result(&mut pages, "process find");
    let listed = result(&mut pages, "page")["process"]["results"].clone();
    let brief = listed.as_array().unwrap().iter();
    let brief = brief.clone().find(|row| row["name"] == "brief").unwrap();
    let key = brief["process"].as_str().unwrap().to_owned();
    let shown = |page: &Value| (page["first_second"].clone(), page["last_second"].clone());
    let before = shown(&result(&mut pages, "page"));

    result(&mut pages, &format!("process follow {key}"));
    let followed = result(&mut pages, "page");
    let heading = |page: &Value| {
        let charts = page["board"]["charts"].as_array().unwrap();
        let chart = charts.iter().find(|chart| chart["id"] == "board-cpu");
        chart.unwrap()["reading"].as_str().unwrap().to_owned()
    };
    let mut heading_at = |second: u32| {
        result(&mut pages, &format!("hold {second}"));
        heading(&result(&mut pages, "page"))
    };
    let (during, after) = (heading_at(6_605), heading_at(6_620));

    assert_eq!(shown(&followed), (json!(6_576), json!(6_635)));
    let averaged = heading(&followed);
    // It ran on half of one of two cores in 12 of the 60 seconds.
    assert!(averaged.starts_with("5.0% "), "{averaged}");
    assert!(during.starts_with("25% "), "{during}");
    assert!(after.starts_with("Not running"), "{after}");
    result(&mut pages, "range back");
    assert_eq!(shown(&result(&mut pages, "page")), before);
}

#[test]
fn condense_refuses_a_way_there_is_not() {
    // Goal: a check with a wrong word fails there rather than read the wrong way.
    // Method: ask for a way no list offers.
    let stated = recording_path("headless-condense-refused");
    recording_files::stated::write(STATED, &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();

    let reply = pages.answer("condense loudest");

    let refused = "condense takes average, busiest or highest, not loudest";
    assert_eq!(reply, failure(refused));
}

#[test]
fn condense_holds_a_lines_highest_over_a_long_range() {
    // Goal: the Data table holds the highest reading whichever way the points show, over a range
    // whose graphs read shorter spans than the table.
    // Method: hold it under each way over two hours, and over each way switched to while it holds.
    let stated = recording_path("headless-condense-held");
    recording_files::stated::write(&burst_stated(), &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");

    for way in ["average", "busiest", "highest"] {
        result(&mut pages, "live");
        result(&mut pages, "range 120");
        result(&mut pages, &format!("condense {way}"));
        result(&mut pages, "table board-cpu");
        result(&mut pages, "hold-highest Whole Mac");
        for next in ["average", "busiest", "highest"] {
            result(&mut pages, &format!("condense {next}"));
            let page = result(&mut pages, "page");
            assert_eq!(page["held_second"], 6_312, "{way}, then {next}");
        }
    }
}

#[test]
fn a_held_second_of_a_long_range_reads_that_second_alone() {
    // Goal: a number given for a second is that second's over any range, and a mean says the
    // stretch it is of.
    // Method: hold, and then point at, a second of a burst over two hours, whose graphs read a
    // minute, where the burst takes three seconds of one.
    let stated = recording_path("headless-held-long");
    recording_files::stated::write(&burst_stated(), &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");
    let shown = |pages: &mut Pages, command: &str| {
        result(pages, command);
        let page = result(pages, "page");
        let charts = page["board"]["charts"].as_array().unwrap();
        let chart = charts.iter().find(|chart| chart["id"] == "board-cpu");
        let (reading, lines) = (&chart.unwrap()["reading"], &chart.unwrap()["lines"]);
        (reading.as_str().unwrap().to_owned(), lines[0].clone(), page)
    };

    let (held, held_alpha, held_page) = shown(&mut pages, "hold 6313");
    result(&mut pages, "live");
    let (pointed, pointed_alpha, pointed_page) = shown(&mut pages, "hover board-cpu 6313");

    let held_at = crate::live_board_bar::clock_on_day(6_313);
    let minute = crate::live_board_bar::board_span_text(&(6_300..6_360));
    assert_eq!(held, format!("50% at {held_at}"));
    assert_eq!(held_alpha, json!({"name": "Alpha Two", "reading": "50%"}));
    assert_eq!(held_page["hover_card_when"], Value::Null);
    // Three seconds of one core and 57 of a tenth.
    assert_eq!(pointed, format!("7.2% on average, {minute}"));
    assert_eq!(
        pointed_alpha,
        json!({"name": "Alpha Two", "reading": "7.2%"})
    );
    assert_eq!(pointed_page["hover_card_when"], minute);
    assert_eq!(pointed_page["hover_card_unit"], "average");
}

#[test]
fn condense_gives_the_facts_under_a_graph_the_seconds_the_graph_reads() {
    // Goal: the row under a graph never contradicts the graph over it.
    // Method: point at a burst over two hours, where the graph reads ten seconds and the table a
    // minute, and compare the busiest cores' level with the row's.
    let stated = recording_path("headless-condense-facts");
    recording_files::stated::write(&burst_stated(), &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");
    result(&mut pages, "condense busiest");
    result(&mut pages, "hover board-cpu 6313");

    let page = result(&mut pages, "page");

    let charts = page["board"]["charts"].as_array().unwrap();
    let chart = |id: &str| charts.iter().find(|chart| chart["id"] == id).unwrap();
    let facts = chart("board-cpu")["facts"].as_array().unwrap();
    let level = facts
        .iter()
        .find(|fact| fact["label"] == "Performance cores");
    let level = level.unwrap()["reading"].as_str().unwrap();
    // Three seconds of a whole core among ten, and a tenth of one in the others.
    assert_eq!(level, "37%");
    let cores = chart("board-cores")["reading"].as_str().unwrap();
    assert!(cores.contains(&format!("Performance {level}")), "{cores}");
}

#[test]
fn a_picked_range_gives_the_facts_under_a_graph_their_means_over_it() {
    // Goal: the row under a graph stays filled over a range that names no second, and says what
    // the graph beside it says of the same range.
    // Method: pick ten seconds, three of them of a whole core and seven of a tenth of one, and then
    // fifty minutes, whose points stand for more than a second each, and read the row and the
    // cores' heading over each.
    let stated = recording_path("headless-range-facts");
    recording_files::stated::write(&burst_stated(), &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");

    for (seconds, level) in [("6310 6319", "37%"), ("4000 7180", "10%")] {
        result(&mut pages, &format!("drag-range board-cpu {seconds}"));
        let page = result(&mut pages, "page");

        let charts = page["board"]["charts"].as_array().unwrap();
        let chart = |id: &str| charts.iter().find(|chart| chart["id"] == id).unwrap();
        assert_eq!(
            chart("board-cpu")["facts"],
            json!([
                {"label": "Load", "reading": "–"},
                {"label": "Super cores", "reading": "0%"},
                {"label": "Performance cores", "reading": level},
            ])
        );
        let cores = chart("board-cores")["reading"].as_str().unwrap();
        assert_eq!(cores, format!("Super 0%, Performance {level}"));
        result(&mut pages, "range back");
    }
}

#[test]
fn a_picked_range_names_the_worst_memory_pressure_it_reached() {
    // Goal: a warning inside a range is not averaged away, since pressure is a state.
    // Method: state ten seconds of normal pressure, one of them at warning, pick them, and read the
    // row under Memory.
    let stated = recording_path("headless-range-pressure");
    let seconds = (6_001..6_031).map(|second| {
        let pressure = u8::from(second == 6_015);
        format!("second {second}\nreading memory_pressure {pressure}\n")
    });
    let text = format!("cpus 1 1\nsecond 6000\n{}", seconds.collect::<String>());
    recording_files::stated::write(&text, &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");

    result(&mut pages, "drag-range board-memory 6010 6019");
    let page = result(&mut pages, "page");

    let charts = page["board"]["charts"].as_array().unwrap();
    let memory = charts.iter().find(|chart| chart["id"] == "board-memory");
    let facts = memory.unwrap()["facts"].as_array().unwrap();
    let pressure = facts.iter().find(|fact| fact["label"] == "Pressure");
    assert_eq!(pressure.unwrap()["reading"], "warning");
}

#[test]
fn condense_names_no_busiest_stretch_that_was_barely_read() {
    // Goal: one second read before a gap never passes for ten busy seconds.
    // Method: read a whole core in the first second of ten and miss the others, over two hours.
    let stated = recording_path("headless-condense-gap");
    let text = burst_stated_over(6_310..6_311, 6_311..6_320);
    recording_files::stated::write(&text, &stated).unwrap();
    let mut pages = Pages::open(&stated).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");
    result(&mut pages, "condense busiest");
    result(&mut pages, "hover board-cpu 6310");

    let page = result(&mut pages, "page");

    let highest = page["hover_highest"].as_str().unwrap();
    assert!(
        highest.starts_with("Whole Mac averaged 5.0% for 10 s from"),
        "{highest}"
    );
}

#[test]
fn only_a_completed_search_can_show_that_the_held_process_is_absent() {
    // The failed and pending searches both carry empty results. A matching
    // PID from another lifetime still leaves the requested key absent.
    let mut search = json!({"results":[], "notice":"read failed", "caption":null});
    assert!(super::trial_absent(&search, "a:1").is_err());
    search["notice"] = Value::Null;
    assert!(super::trial_absent(&search, "a:1").is_err());
    search["caption"] = json!("1 process");
    search["results"] = json!([{"process":"a:2"}]);
    assert!(super::trial_absent(&search, "a:1").is_ok());
    assert!(super::trial_absent(&search, "a:2").is_err());
}
