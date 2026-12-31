use std::collections::BTreeSet;

use serde_json::Value;

use super::{WORDS, sensor_words, words};

/// Every name a single reading of the shipped dashboards or of This Mac has, and those the card of
/// a process explains.
fn names() -> BTreeSet<String> {
    let dashboards: Value = serde_json::from_str(include_str!("live_board.json")).unwrap();
    let graphs = dashboards["graphs"].as_array().unwrap().iter();
    let graphs = graphs.flat_map(|graph| graph["facts"].as_array().into_iter().flatten());
    let named = graphs.filter_map(|fact| fact["name"].as_str().map(str::to_owned));
    let of_mac = crate::live_this_mac::facts(&Value::Null);
    let of_mac = of_mac.into_iter().map(|(name, _)| name.to_owned());
    let of_process = [
        "Memory footprint",
        "Resident memory",
        "Network in",
        "Network out",
    ];
    let of_process = of_process.map(str::to_owned);
    named.chain(of_mac).chain(of_process).collect()
}

#[test]
fn every_word_explained_is_the_name_of_a_reading() {
    // Goal: a reading that gets another name keeps its explanation, since one kept under the old
    // name shows nowhere.
    // Method: look for each explained word among the names the app gives.
    let names = names();

    let unused = WORDS.iter().filter(|(word, _)| !names.contains(*word));

    assert_eq!(unused.collect::<Vec<_>>(), Vec::<&(&str, &str)>::new());
}

#[test]
fn every_reading_under_a_graph_of_memory_is_explained() {
    // Goal: a reader who sees gigabytes cached, compressed or swapped learns whether to mind.
    // Method: ask for the words of the four readings under the graph.
    let missing = ["Cached", "Compressed", "Swap", "Pressure"].map(|name| words(name).is_none());

    assert_eq!(missing, [false; 4]);
}

#[test]
fn a_sensor_says_what_it_is_on_only_where_its_name_tells() {
    // Goal: nobody is told that a sensor is on a part it may not be on.
    // Method: ask for the words of a sensor of each part the graph of temperatures tells apart, of
    // the chip's fabric and of one whose key does not print.
    let said = ["Tm0K", "Tp0C", "Tg1c", "Tf00", "0x54000001"].map(sensor_words);

    let processor = said[0];
    assert!(processor.starts_with("A sensor on the processor."));
    assert_eq!(said[1], processor);
    assert!(said[2].starts_with("A sensor on the graphics."));
    assert!(said[3].ends_with("without saying where it is."));
    assert_eq!(said[4], said[3]);
}
