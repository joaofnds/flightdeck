use std::ops::Range;

use serde_json::{Value, json};

use super::Pages;
use super::tests::result;
use crate::live_projection::files_projection::tests::recording_path;

/// The second in which the Mac itself was busiest, at 1.2 of its two cores.
const MAC_BUSIEST: u64 = 6_100;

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

/// What the row `name` of the open Data table gives as its highest reading, and its second.
fn highest(page: &Value, name: &str) -> (Value, Value) {
    let rows = page["table"]["rows"].as_array().unwrap();
    let row = rows.iter().find(|row| row["cells"][0] == name).unwrap();
    (row["cells"][3].clone(), row["highest_second"].clone())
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
    let mut held = |range: &str| {
        result(&mut pages, range);
        result(&mut pages, "table board-cpu");
        result(&mut pages, "hold-highest Alpha");
        let page = result(&mut pages, "page");
        result(&mut pages, "table none");
        let charts = page["board"]["charts"].as_array().unwrap();
        let graph = charts.iter().find(|chart| chart["id"] == "board-cpu");
        let graph = graph.unwrap();
        let lines = graph["lines"].as_array().unwrap();
        let no_app = lines.iter().find(|line| line["name"] == "No app");
        (graph["reading"].clone(), no_app.unwrap()["reading"].clone())
    };

    let seconds = held("range 15");
    let minutes = held("range 60");

    assert_eq!(minutes.1, "0");
    assert!(minutes.0.as_str().unwrap().starts_with("1.5 of 2 cores"));
    assert_eq!(minutes, seconds);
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
