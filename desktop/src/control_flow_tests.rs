use std::fmt::Write as _;
use std::ops::Range;

use serde_json::{Value, json};

use super::Pages;
use super::apps_over_mac_tests::cpu_stated;
use super::tests::result;
use crate::live_board_bar::board_span_text;
use crate::live_projection::files_projection::tests::recording_path;

/// The seconds in which Alpha used a whole core rather than a tenth of one.
const BURST: Range<u32> = 6_312..6_315;

/// The page `route` over twenty minutes in which Beta used a fifth of a core and no App a tenth,
/// with Alpha singled out over a range of two hours, whose graphs read a minute.
fn pages_with_alpha_singled(name: &str, route: &str) -> Pages {
    let mut stated = String::from("cpus 1 1\nsecond 6000\n");
    for second in 6_001..7_200 {
        let used = if BURST.contains(&second) { 100 } else { 10 };
        writeln!(stated, "second {second}").unwrap();
        for (cpu, busy) in [(0, 30), (1, used)] {
            stated.push_str(&cpu_stated(cpu, busy));
        }
        write!(
            stated,
            "process 100 alpha /Applications/Alpha.app\nusage user_ns {used}0000000\n\
             process 200 beta /Applications/Beta.app\nusage user_ns 200000000\n"
        )
        .unwrap();
    }
    let recording = recording_path(name);
    recording_files::stated::write(&stated, &recording).unwrap();
    let mut pages = Pages::open(&recording).unwrap();
    result(&mut pages, &format!("navigate {route}"));
    result(&mut pages, "range 120");
    let rows = result(&mut pages, "page")["board"]["apps"]["rows"].clone();
    let mut rows = rows.as_array().unwrap().iter();
    let alpha = rows.find(|row| row["name"] == "Alpha").unwrap()["app"].clone();
    result(
        &mut pages,
        &format!("single-out {}", alpha.as_str().unwrap()),
    );
    pages
}

/// The bands of Where it went, each with what it reads.
fn shares(page: &Value) -> Vec<(String, String)> {
    let shares = page["board"]["flow"]["shares"].as_array().unwrap();
    let text = |share: &Value, key: &str| share[key].as_str().unwrap().to_owned();
    shares
        .iter()
        .map(|share| (text(share, "name"), text(share, "reading")))
        .collect()
}

#[test]
fn where_it_went_beside_an_app_singled_out_adds_up_to_the_whole_mac() {
    // Goal: with one App singled out the bands still account for every busy core, over the range
    // and at the second the user holds, and stay put while the pointer reads other seconds.
    // Method: single Alpha out over two hours, read the bands with no pointer and with it at a
    // burst, hold a second of the burst, and point at a calm second.
    let mut pages = pages_with_alpha_singled("headless-flow-singled", "apps-dashboard");
    let mut read = |command: &str| {
        result(&mut pages, command);
        shares(&result(&mut pages, "page"))
    };

    let ranged = read("hover none");
    let pointed = read("hover board-memory 6313");
    read("hover none");
    let held = read("hold 6313");
    let pointed_held = read("hover board-memory 6600");

    let bands = |alpha: &str| {
        [
            ("Alpha", alpha),
            ("Beta", "0.20 cores"),
            ("Rest of the Mac", "0.10 cores"),
        ]
        .map(|(name, reading)| (name.to_owned(), reading.to_owned()))
    };
    // Three seconds of a whole core in twenty minutes of a tenth.
    assert_eq!(ranged, bands("0.10 cores"));
    assert_eq!(pointed, ranged);
    assert_eq!(held, bands("1.00 cores"));
    assert_eq!(pointed_held, held);
}

#[test]
fn the_held_second_of_a_long_range_reads_exactly_under_the_pointer_too() {
    // Goal: a second the user picks reads exactly while the pointer that picked it rests on it.
    // Method: point at a second of a burst over two hours, whose graphs read a minute, then hold
    // it and point at it again, and read Alpha's line each time.
    let mut pages = pages_with_alpha_singled("headless-flow-rested", "everything");
    let mut read = |command: &str| {
        result(&mut pages, command);
        let page = result(&mut pages, "page");
        let charts = page["board"]["charts"].as_array().unwrap();
        let chart = charts.iter().find(|chart| chart["id"] == "board-cpu");
        (
            chart.unwrap()["lines"][0].clone(),
            page["hover_card_when"].clone(),
        )
    };

    let pointed = read("hover board-cpu 6313");
    read("hold 6313");
    let held = read("hover board-cpu 6313");

    let minute = board_span_text(&(6_300..6_360));
    assert_eq!(
        pointed,
        (json!({"name": "Alpha", "reading": "0.14"}), json!(minute))
    );
    assert_eq!(held.0, json!({"name": "Alpha", "reading": "1.00"}));
}

#[test]
fn a_second_an_app_that_did_little_of_the_range_ruled_says_so() {
    // Goal: the headline and Where it went lead with the App that used most at the held second,
    // though the range's six busiest are others.
    // Method: have six Apps use a tenth of a core for twenty minutes and a seventh a whole one for
    // three seconds, and hold one of those.
    let mut stated = String::from("cpus 1 1\nsecond 6000\n");
    for second in 6_001..7_200 {
        let burst = BURST.contains(&second);
        writeln!(stated, "second {second}").unwrap();
        for (cpu, busy) in [(0, 60), (1, if burst { 100 } else { 0 })] {
            stated.push_str(&cpu_stated(cpu, busy));
        }
        for (process, name) in (100..).zip(["a", "b", "c", "d", "e", "f"]) {
            writeln!(stated, "process {process} {name}\nusage user_ns 100000000").unwrap();
        }
        if burst {
            stated.push_str("process 200 brief\nusage user_ns 1000000000\n");
        }
    }
    let recording = recording_path("headless-flow-brief");
    recording_files::stated::write(&stated, &recording).unwrap();
    let mut pages = Pages::open(&recording).unwrap();
    result(&mut pages, "navigate simple");
    result(&mut pages, "range 20");
    let ranged = result(&mut pages, "page");

    result(&mut pages, "hold 6313");
    let held = result(&mut pages, "page");

    let brief = |page: &Value| shares(page).into_iter().find(|(name, _)| name == "brief");
    assert_eq!(brief(&ranged), Some(("brief".into(), "<0.1 cores".into())));
    assert_eq!(brief(&held), Some(("brief".into(), "1.0 cores".into())));
    let headline = held["board"]["simple"]["headline"].as_str().unwrap();
    assert!(
        headline.starts_with("brief did 62% of the processor's work"),
        "{headline}"
    );
}
