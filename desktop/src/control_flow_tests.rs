use std::collections::BTreeMap;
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
            ("Beta", "10%"),
            ("Rest of the Mac", "5.0%"),
        ]
        .map(|(name, reading)| (name.to_owned(), reading.to_owned()))
    };
    // Three seconds of a whole core in twenty minutes of a tenth.
    assert_eq!(ranged, bands("5.1%"));
    assert_eq!(pointed, ranged);
    assert_eq!(held, bands("50%"));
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
        (json!({"name": "Alpha", "reading": "7.2%"}), json!(minute))
    );
    assert_eq!(held.0, json!({"name": "Alpha", "reading": "50%"}));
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
    assert_eq!(brief(&ranged), Some(("brief".into(), "0.13%".into())));
    assert_eq!(brief(&held), Some(("brief".into(), "50%".into())));
    let headline = held["board"]["simple"]["headline"].as_str().unwrap();
    assert!(
        headline.starts_with("brief did 62% of the processor's work"),
        "{headline}"
    );
}

#[test]
fn where_it_went_gives_an_app_what_the_table_beside_it_does() {
    // Goal: one App never reads two numbers on one page, so the reader need not ask which is
    // right. Method: read the band and the row of Alpha, which worked in both ends alone.
    let page = page_with_alpha_at_the_ends("headless-flow-ends", 30);

    let rows = page["board"]["apps"]["rows"].as_array().unwrap();
    let row = rows.iter().find(|row| row["name"] == "Alpha").unwrap();
    assert_eq!(row["CPU"], "0.11%");
    assert!(shares(&page).contains(&("Alpha".into(), "0.11%".into())));
}

#[test]
fn where_it_went_counts_the_whole_mac_over_the_seconds_it_counts_its_apps_over() {
    // Goal: no App is said to have done more than the whole Mac did. Method: a Mac on which only
    // Alpha worked, and only at both ends of the range.
    let page = page_with_alpha_at_the_ends("headless-flow-ends-whole", 0);

    let note = page["board"]["flow"]["note"].as_str().unwrap();
    assert_eq!(shares(&page), [("Alpha".into(), "0.11%".into())]);
    assert!(note.starts_with("average 0.11% from "), "{note}");
}

/// The pages of a Mac of two cores that recorded two minutes, in which Alpha used most of one and
/// the network brought a megabyte a second to one of two interfaces, and then two seconds of every
/// minute of an hour, in which it rested. Their graphs read ten seconds.
fn pages_of_a_mac_that_slept(name: &str) -> Pages {
    let mut stated = String::from("cpus 1 1\nsecond 6000\n");
    let mut state = |begun: &str, second: u32, busy: u8| {
        writeln!(stated, "{begun} {second}").unwrap();
        stated.push_str(&cpu_stated(0, 0));
        stated.push_str(&cpu_stated(1, busy));
        write!(
            stated,
            "reading interface_received_bytes {}\nreading interface_sent_bytes 0\n\
             reading interface_received_bytes.1 0\nreading interface_sent_bytes.1 0\n\
             process 100 alpha /Applications/Alpha.app\nusage user_ns {busy}0000000\n",
            if busy > 0 { 1_000_000 } else { 0 }
        )
        .unwrap();
    };
    for second in 6_001..6_120 {
        state("second", second, 90);
    }
    for woke in (6_180..9_720).step_by(60) {
        state("wake", woke, 0);
        state("second", woke + 1, 0);
    }
    let recording = recording_path(name);
    recording_files::stated::write(&stated, &recording).unwrap();
    Pages::open(&recording).unwrap()
}

#[test]
fn where_it_went_gives_the_whole_mac_and_its_apps_the_same_seconds_of_a_mac_that_slept() {
    // Goal: no App is said to have done more than the whole Mac did over a night. Method: read the
    // work of Alpha, which did all there was, in a range whose graphs read more spans at rest than
    // at work, each of which holds a second or two.
    let mut pages = pages_of_a_mac_that_slept("headless-flow-slept");
    result(&mut pages, "navigate apps-dashboard");
    result(&mut pages, "range 120");

    let page = result(&mut pages, "page");

    let note = page["board"]["flow"]["note"].as_str().unwrap();
    // 119 seconds of 90% of one of two cores, over those and 59 at rest, are 30%.
    assert_eq!(shares(&page), [("Alpha".into(), "30%".into())]);
    assert!(note.starts_with("average 30%"), "{note}");
}

#[test]
fn the_simple_page_adds_up_what_a_mac_that_slept_received_while_it_was_awake() {
    // Goal: the megabytes a range received are those the recording holds, whatever the number of
    // interfaces that could have. Method: receive one in each of 119 seconds over one of two
    // interfaces, and rest for two seconds of every minute of an hour.
    let mut pages = pages_of_a_mac_that_slept("headless-simple-slept");
    result(&mut pages, "navigate simple");
    result(&mut pages, "part network");
    result(&mut pages, "range 120");

    let page = result(&mut pages, "page");

    let headline = page["board"]["simple"]["headline"].as_str().unwrap();
    assert!(
        headline.starts_with("This Mac received 119 MB"),
        "{headline}"
    );
}

#[test]
fn a_warning_of_macos_just_before_the_mac_slept_is_told() {
    // Goal: a warning counts for the time its cell covers, however little of that the recording
    // holds. Method: read two seconds of every minute of an hour, at warning in one minute.
    let mut stated = String::from("cpus 1 1\nsecond 6000\nreading memory_pressure 0\n");
    for woke in (6_060..9_600).step_by(60) {
        let pressure = u8::from(woke == 7_800);
        for (begun, second) in [("wake", woke), ("second", woke + 1)] {
            writeln!(
                stated,
                "{begun} {second}\nreading memory_pressure {pressure}"
            )
            .unwrap();
        }
    }
    let recording = recording_path("headless-warning-slept");
    recording_files::stated::write(&stated, &recording).unwrap();
    let mut pages = Pages::open(&recording).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");

    let page = result(&mut pages, "page");

    let told = page["board"]["happened"].as_array().unwrap();
    let titles: Vec<_> = told.iter().map(|told| &told["title"]).collect();
    assert_eq!(titles, ["Memory pressure rose to warning"]);
}

/// The page of Apps over a range that begins and ends within the ten seconds its graphs read, on a
/// Mac of two cores. Alpha used most of one in five seconds at each end and nothing between, and
/// `busy` percent of the other worked throughout.
fn page_with_alpha_at_the_ends(name: &str, busy: u8) -> Value {
    result(&mut pages_with_alpha_at_the_ends(name, busy), "page")
}

/// The pages that show it.
fn pages_with_alpha_at_the_ends(name: &str, busy: u8) -> Pages {
    let mut stated = String::from("cpus 1 1\nsecond 6000\n");
    for second in 6_001..10_000 {
        let used = if (6_005..6_010).contains(&second) || (9_990..9_995).contains(&second) {
            90
        } else {
            0
        };
        writeln!(stated, "second {second}").unwrap();
        for (cpu, busy) in [(0, busy), (1, used)] {
            stated.push_str(&cpu_stated(cpu, busy));
        }
        write!(
            stated,
            "process 100 alpha /Applications/Alpha.app\nusage user_ns {used}0000000\n"
        )
        .unwrap();
    }
    let recording = recording_path(name);
    recording_files::stated::write(&stated, &recording).unwrap();
    let mut pages = Pages::open(&recording).unwrap();
    result(&mut pages, "navigate apps-dashboard");
    result(&mut pages, "range 120");
    result(&mut pages, "drag-range board-memory 6005 9994");

    let page = result(&mut pages, "page");
    // Ten seconds of 90% of one of two cores, over 3,990, are 0.11%.
    assert_eq!(
        (&page["first_second"], &page["last_second"]),
        (&json!(6_005), &json!(9_994))
    );
    pages
}

#[test]
fn a_heading_over_a_range_counts_what_the_range_cuts_as_where_it_went_does() {
    // Goal: a graph's average over a picked range and the module beside it give one number.
    // Method: have Alpha work only in the seconds at both ends of a range, which no point of its
    // graph stands for, and read the heading and the note of the whole Mac.
    let mut pages = pages_with_alpha_at_the_ends("headless-heading-ends", 0);
    result(&mut pages, "navigate simple");

    let page = result(&mut pages, "page");

    let processor = page["board"]["simple"]["parts"][0].clone();
    let note = page["board"]["flow"]["note"].as_str().unwrap();
    assert_eq!(processor["reading"], "0.11%");
    assert!(note.starts_with("average 0.11%"), "{note}");
}

#[test]
fn the_key_and_the_data_table_of_a_graph_add_up_to_its_heading_over_a_range() {
    // Goal: the averages of a graph's key, of its Data table and of its heading are of the same
    // seconds, those no point stands for with them.
    // Method: have ten Apps and what no App did work only in the seconds at both ends of a range,
    // and add up the rows of the key and of the table.
    let mut pages = pages_with_work_at_the_ends("headless-key-ends", 0);

    let page = result(&mut pages, "page");
    result(&mut pages, "table board-cpu");
    let table = result(&mut pages, "page")["table"].clone();

    let charts = page["board"]["charts"].as_array().unwrap();
    let chart = charts.iter().find(|chart| chart["id"] == "board-cpu");
    let chart = chart.unwrap();
    let key = chart["lines"].as_array().unwrap().iter();
    let key: Vec<_> = key.map(|line| line["reading"].as_str().unwrap()).collect();
    let rows = table["rows"].as_array().unwrap().iter();
    let rows: Vec<_> = rows.map(|row| row["cells"][1].as_str().unwrap()).collect();
    // Half of three cores for 10 of 3,990 seconds, of which each App had a tenth of a core.
    assert_eq!(chart["reading"], "0.13% on average");
    let mut drawn = vec!["0.01%"; 6];
    drawn.extend(["0.03%", "0.04%"]);
    assert_eq!(key, drawn);
    // The table gives the other four a row each, and leaves nothing for the rest of the Apps.
    let mut listed = vec!["0.13%"];
    listed.extend(["0.01%"; 10]);
    listed.extend(["0%", "0.04%"]);
    assert_eq!(rows, listed);
}

#[test]
fn a_held_second_changes_no_average_of_the_data_table() {
    // Goal: the averages of a graph's Data table are of the range, whatever second the page shows.
    // Method: have an App too small for a layer of its own work in a few seconds of a range, and
    // read the table's averages before and while one of those seconds is held.
    let mut pages = pages_with_work_at_the_ends("headless-table-held", 1_000_000);
    result(&mut pages, "table board-cpu");

    let ranged = result(&mut pages, "page");
    result(&mut pages, "hold 9992");
    let held = result(&mut pages, "page");

    let ranged = averages(&ranged["table"]);
    assert_eq!(ranged["Other apps"], "<0.01%");
    assert_eq!(averages(&held["table"]), ranged);
}

/// The average the Data table `table` gives each line.
fn averages(table: &Value) -> BTreeMap<&str, &str> {
    let headings = table["headings"].as_array().unwrap();
    let average = headings.iter().position(|heading| heading == "Average");
    let average = average.unwrap();
    let rows = table["rows"].as_array().unwrap().iter();
    let cells = rows.map(|row| (row["cells"][0].as_str(), row["cells"][average].as_str()));
    cells
        .map(|(line, reading)| (line.unwrap(), reading.unwrap()))
        .collect()
}

/// The page of every graph over a range that begins and ends within the ten seconds its graphs
/// read. In five seconds at each end ten Apps used a tenth of one of three cores each, an eleventh
/// `small_ns` a second, and something of no App half of another core. Nothing ran between.
fn pages_with_work_at_the_ends(name: &str, small_ns: u64) -> Pages {
    let mut stated = String::from("cpus 1 2\nsecond 6000\n");
    for second in 6_001..10_000 {
        let works = (6_005..6_010).contains(&second) || (9_990..9_995).contains(&second);
        writeln!(stated, "second {second}").unwrap();
        for (cpu, busy) in [(0, 100), (1, 50), (2, 0)] {
            stated.push_str(&cpu_stated(cpu, if works { busy } else { 0 }));
        }
        for app in 0..=10 {
            let used = if app < 10 { 100_000_000 } else { small_ns };
            let used = if works { used } else { 0 };
            writeln!(
                stated,
                "process {} app{app} /Applications/App{app}.app\nusage user_ns {used}",
                100 + app
            )
            .unwrap();
        }
    }
    let recording = recording_path(name);
    recording_files::stated::write(&stated, &recording).unwrap();
    let mut pages = Pages::open(&recording).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");
    result(&mut pages, "drag-range board-cpu 6005 9994");
    pages
}

#[test]
fn fans_fast_throughout_a_range_that_cuts_its_ends_were_fast_the_whole_time() {
    // Goal: the seconds the fans ran fast and those that read them are counted alike. Method: have
    // them fast in every second and pick a range whose ends no point of a graph stands for.
    const FAST: &str = "reading fan_rpm 4000\nreading cpu_celsius 90\n";
    let mut stated = format!("cpus 1 1\nsecond 6000\n{FAST}");
    for second in 6_001..10_000 {
        write!(stated, "second {second}\n{FAST}").unwrap();
    }
    let recording = recording_path("headless-fans-ends");
    recording_files::stated::write(&stated, &recording).unwrap();
    let mut pages = Pages::open(&recording).unwrap();
    result(&mut pages, "navigate everything");
    result(&mut pages, "range 120");
    result(&mut pages, "drag-range board-cpu 6005 9994");
    result(&mut pages, "navigate simple");
    result(&mut pages, "part temperature");

    let page = result(&mut pages, "page");

    let lines = page["board"]["simple"]["lines"].to_string();
    assert!(
        lines.contains("The fans were fast the whole time."),
        "{lines}"
    );
}
