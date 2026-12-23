use std::ops::Range;
use std::path::PathBuf;

use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Absence, Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, SYSTEM_NS, Second,
    SecondProcess, USER_NS, Usage,
};
use serde_json::{Value, json};

use super::Pages;
use super::tests::result;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};

/// The second in which the Mac itself was busiest, at 1.2 of its two cores.
const MAC_BUSIEST: u64 = 6_100;

const GIBIBYTE: u64 = 1 << 30;

/// The pages of three minutes in which the Mac kept 0.9 cores busy and Alpha half of one, but for
/// `over`, in which Alpha's own counters read 1.5.
fn pages_with_alpha_over(name: &str, over: &Range<u64>) -> Pages {
    let seconds = (6_000..6_180).map(|second| {
        let slower = if second == MAC_BUSIEST { 60 } else { 30 };
        let used_ns = if over.contains(&second) {
            1_500_000_000
        } else {
            500_000_000
        };
        let [first, last] = [cpu_stated(0, slower), cpu_stated(1, 60)];
        format!(
            "second {second}\n{first}{last}process 100 alpha /Applications/Alpha.app\n\
             usage user_ns {used_ns}\n"
        )
    });
    let stated: String = std::iter::once("cpus 1 1\n".to_owned())
        .chain(seconds)
        .collect();
    let recording = recording_path(name);
    assert_eq!(recording_files::stated::write(&stated, &recording), Ok(180));

    Pages::open(&recording).unwrap()
}

/// The statements of the CPU `cpu` busy for `busy` of the 100 ticks of its second.
fn cpu_stated(cpu: u8, busy: u8) -> String {
    let idle = 100 - busy;
    format!(
        "reading cpu_user_ticks.{cpu} {busy}\nreading cpu_system_ticks.{cpu} 0\n\
         reading cpu_nice_ticks.{cpu} 0\nreading cpu_idle_ticks.{cpu} {idle}\n"
    )
}

/// The pages of three minutes in which the Mac had 2 GB in use, and 3 GB at `MAC_BUSIEST`, while
/// macOS charged Alpha for 5 GB, with what it had compressed or moved to swap.
fn pages_with_alpha_charged(name: &str) -> Pages {
    let seconds = (6_000..6_180).map(|second| {
        let wired = if second == MAC_BUSIEST { 2 } else { 1 } * GIBIBYTE;
        let charged = 5 * GIBIBYTE;
        format!(
            "second {second}\nreading memory_anonymous_bytes {GIBIBYTE}\n\
             reading memory_purgeable_bytes 0\nreading memory_wired_bytes {wired}\n\
             reading memory_compressed_bytes 0\n\
             process 100 alpha /Applications/Alpha.app\nusage footprint_bytes {charged}\n"
        )
    });
    let recording = recording_path(name);
    let stated: String = seconds.collect();
    assert_eq!(recording_files::stated::write(&stated, &recording), Ok(180));

    Pages::open(&recording).unwrap()
}

/// What the row `name` of the open Data table gives as its highest reading, and its second.
fn highest(page: &Value, name: &str) -> (Value, Value) {
    let rows = page["table"]["rows"].as_array().unwrap();
    let row = rows.iter().find(|row| row["cells"][0] == name).unwrap();
    (row["cells"][3].clone(), row["highest_second"].clone())
}

/// Three minutes in which Alpha and Beta each kept a fifth of a core busy, but for the second
/// `refused`, in which Alpha read half a core and macOS refused Beta's CPU time.
fn recording_with_beta_refused(name: &str, refused: u64) -> PathBuf {
    let path = recording_path(name);
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
    let mut second = Second::new();
    for (tick, wall_second) in (0..).zip(6_000..6_180) {
        tick_at(&mut second, wall_second, tick);
        second
            .machine
            .extend([0, 1].into_iter().flat_map(cpu_half_busy));
        let mut alpha = process_used(0, 200_000_000);
        let mut beta = process_used(1, 200_000_000);
        if wall_second == refused {
            alpha = process_used(0, 500_000_000);
            beta.usage.withhold(USER_NS, Absence::Refused);
            beta.usage.withhold(SYSTEM_NS, Absence::Refused);
        }
        second.processes.extend([alpha, beta]);
        assert_eq!(appender.append(&second, alpha_and_beta), Outcome::Written);
    }
    appender.close();

    path
}

/// The readings of the CPU `cpu` busy for half of its second.
fn cpu_half_busy(cpu: u32) -> [MachineValue; 4] {
    [
        files_value("cpu_user_ticks", cpu, 50.0),
        files_value("cpu_system_ticks", cpu, 0.0),
        files_value("cpu_nice_ticks", cpu, 0.0),
        files_value("cpu_idle_ticks", cpu, 50.0),
    ]
}

/// The one process of program `program`, which took `user_ns` of CPU time.
fn process_used(program: u32, user_ns: i64) -> SecondProcess {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = user_ns;
    SecondProcess {
        identity: ProcessIdentity {
            pid: 100 + i32::try_from(program).unwrap(),
            unique_id: 100 + u64::from(program),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage: Usage::read(values),
        attribution: Attribution::App,
    }
}

/// Program 0 runs from Alpha's bundle and program 1 from Beta's.
fn alpha_and_beta(program: u32) -> Program<'static> {
    let (executable_name, app_path) = match program {
        0 => (b"alpha".as_slice(), b"/Applications/Alpha.app".as_slice()),
        _ => (b"beta".as_slice(), b"/Applications/Beta.app".as_slice()),
    };
    Program {
        executable_name,
        app_path: Some(app_path),
    }
}

/// The processor's graph over `range` while the page holds Alpha's highest reading in it.
fn graph_at_alphas_highest(pages: &mut Pages, range: &str) -> Value {
    result(pages, range);
    result(pages, "table board-cpu");
    result(pages, "hold-highest Alpha");
    let page = result(pages, "page");
    result(pages, "table none");

    graph(&page, "board-cpu")
}

/// The graph `id` of `page`.
fn graph(page: &Value, id: &str) -> Value {
    let charts = page["board"]["charts"].as_array().unwrap();

    charts
        .iter()
        .find(|chart| chart["id"] == id)
        .unwrap()
        .clone()
}

/// What the line `name` of `graph` reads.
fn line_reading(graph: &Value, name: &str) -> Value {
    let lines = graph["lines"].as_array().unwrap();
    let line = lines.iter().find(|line| line["name"] == name);

    line.unwrap()["reading"].clone()
}

#[test]
fn the_mac_s_highest_is_the_apps_sum_where_they_read_more() {
    // Goal: the Data table's highest is the highest the graph drew, which follows the Apps where
    // their counters read more than the Mac's.
    // Method: have Alpha read more than the Mac in one second, and open the table over seconds and
    // over an hour's minutes.
    let mut pages = pages_with_alpha_over("over-highest", &(6_030..6_031));
    result(&mut pages, "range 15");
    result(&mut pages, "table board-cpu");
    let seconds = result(&mut pages, "page");

    result(&mut pages, "range 60");
    let minutes = result(&mut pages, "page");

    for page in [seconds, minutes] {
        assert_eq!(
            highest(&page, "Whole Mac"),
            (json!("1.5 cores"), json!(6_030))
        );
        assert_eq!(
            highest(&page, "No app"),
            (json!("0.7 cores"), json!(MAC_BUSIEST))
        );
    }
}

#[test]
fn a_highest_held_over_minutes_reads_the_apps_sum_where_they_read_more() {
    // Goal: a highest reading picked in the table reads the same however long the range is.
    // Method: hold Alpha's highest, read in the second it read more than the Mac, over seconds and
    // over an hour's minutes, and read the processor's graph.
    let mut pages = pages_with_alpha_over("over-held", &(6_030..6_031));
    let seconds = graph_at_alphas_highest(&mut pages, "range 15");
    let minutes = graph_at_alphas_highest(&mut pages, "range 60");

    assert_eq!(line_reading(&minutes, "No app"), "0");
    let whole = minutes["reading"].as_str().unwrap();
    assert!(whole.starts_with("1.5 of 2 cores"));
    assert_eq!(minutes["reading"], seconds["reading"]);
}

#[test]
fn a_layer_nobody_used_in_a_held_second_reads_zero_over_minutes() {
    // Goal: a layer no App ran in at the held second reads zero, which it measured, and not the
    // dash of a missing reading, however long the range is.
    // Method: hold Alpha's highest, in a second no other App ran, over seconds and over an hour's
    // minutes, and read the layer of the other Apps.
    let mut pages = pages_with_alpha_over("over-idle", &(6_030..6_031));

    let seconds = graph_at_alphas_highest(&mut pages, "range 15");
    let minutes = graph_at_alphas_highest(&mut pages, "range 60");

    assert_eq!(line_reading(&seconds, "Other apps"), "0");
    assert_eq!(line_reading(&minutes, "Other apps"), "0");
}

#[test]
fn an_app_that_ran_unread_in_a_held_second_reads_a_dash_over_minutes() {
    // Goal: the zero of a layer nobody used is never given to an App whose reading is missing.
    // Method: have macOS refuse Beta's CPU time in the second Alpha was highest in, hold that
    // second over an hour's minutes, and read Beta's layer.
    let recording = recording_with_beta_refused("over-unread", 6_030);
    let mut pages = Pages::open(&recording).unwrap();

    let minutes = graph_at_alphas_highest(&mut pages, "range 60");

    assert_eq!(line_reading(&minutes, "Beta"), "–");
}

#[test]
fn the_mac_s_own_highest_stands_over_a_range_too_long_to_look_the_apps_up() {
    // Goal: a long range still names the second in which the Mac was busiest.
    // Method: open the table over two hours, whose graph draws nothing above the Mac's highest.
    let mut pages = pages_with_alpha_over("over-long", &(6_030..6_031));
    result(&mut pages, "range 120");

    result(&mut pages, "table board-cpu");

    let page = result(&mut pages, "page");
    assert_eq!(
        highest(&page, "Whole Mac"),
        (json!("1.2 cores"), json!(MAC_BUSIEST))
    );
}

#[test]
fn a_highest_the_graph_passes_is_not_given() {
    // Goal: the table never gives a highest reading below what the graph draws.
    // Method: have Alpha read more than the Mac's highest for a whole minute, and open the table
    // over two hours, which look up no second of it.
    let mut pages = pages_with_alpha_over("over-minute", &(6_060..6_120));
    result(&mut pages, "range 120");

    result(&mut pages, "table board-cpu");

    let page = result(&mut pages, "page");
    assert_eq!(
        highest(&page, "Whole Mac"),
        (json!("Not looked up"), Value::Null)
    );
}

#[test]
fn memory_reads_what_the_mac_has_in_use_where_the_apps_are_charged_for_more() {
    // Goal: the memory graph's total never passes the memory in RAM, though macOS charges the Apps
    // for what it compressed or moved to swap.
    // Method: charge Alpha for more than the Mac has in use, and read the heading and the table's
    // highest over seconds, over an hour's minutes, and over two hours, which look no second up.
    let mut pages = pages_with_alpha_charged("over-memory");
    result(&mut pages, "table board-memory");

    let read = ["range 15", "range 60", "range 120"].map(|range| {
        result(&mut pages, range);
        let page = result(&mut pages, "page");
        let memory = graph(&page, "board-memory");
        (memory["reading"].clone(), highest(&page, "Whole Mac"))
    });

    let expected = (json!("2.0 GB"), (json!("3.0 GB"), json!(MAC_BUSIEST)));
    assert_eq!(read, [expected.clone(), expected.clone(), expected]);
}

#[test]
fn a_held_second_of_memory_reads_what_the_mac_had_in_use() {
    // Goal: holding the memory graph's highest shows the total the table gave, and the App's own
    // charge beside it.
    // Method: hold the Mac's highest over an hour's minutes, in which Alpha is charged for more.
    let mut pages = pages_with_alpha_charged("over-memory-held");
    result(&mut pages, "range 60");
    result(&mut pages, "table board-memory");

    result(&mut pages, "hold-highest Whole Mac");

    let memory = graph(&result(&mut pages, "page"), "board-memory");
    let whole = memory["reading"].as_str().unwrap();
    assert!(whole.starts_with("3.0 GB"), "{whole}");
    assert_eq!(line_reading(&memory, "Alpha"), "5.0");
    assert_eq!(line_reading(&memory, "No app"), "0");
}
