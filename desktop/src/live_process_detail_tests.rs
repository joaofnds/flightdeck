use recording_files::second::NetworkBytes;

use super::process_network;

/// The words for what a process received and for what it sent.
fn words(bytes: &NetworkBytes) -> [String; 2] {
    process_network(bytes).map(|words| words.unwrap_or_else(|| "–".into()))
}

#[test]
fn traffic_adds_up_every_count_and_says_what_stayed_within_the_mac() {
    // Goal: a person reads one figure for each direction, in the units of the other pages, and
    // how much of it never left the Mac.
    // Method: word counts of six different sizes, whose sums and parts read apart.
    let bytes = NetworkBytes {
        loopback_rx: 4_200_000,
        loopback_tx: 30_000,
        other_rx: 12_000_000,
        other_tx: 200_000,
        unknown_rx: 3_000_000,
        unknown_tx: 170_000,
        partial: false,
    };

    let [received, sent] = words(&bytes);

    assert_eq!(received, "19 MB, 4.2 MB within this Mac");
    assert_eq!(sent, "400 KB, 30 KB within this Mac");
}

#[test]
fn traffic_that_all_left_or_all_stayed_is_said_once() {
    // Goal: no line says of a part that it is nothing, or the whole over again.
    // Method: word what came from elsewhere alone and what went to this Mac alone.
    let bytes = NetworkBytes {
        other_rx: 12_000_000,
        loopback_tx: 30_000,
        ..NetworkBytes::default()
    };

    let [received, sent] = words(&bytes);

    assert_eq!(received, "12 MB");
    assert_eq!(sent, "30 KB, all within this Mac");
}

#[test]
fn a_part_that_reads_as_much_as_the_whole_is_not_said_to_be_all() {
    // Goal: nobody takes the few bytes that stayed for all of them.
    // Method: word a part and a whole that both round to one kilobyte, and two that round to the
    // same megabytes.
    let bytes = NetworkBytes {
        loopback_rx: 18,
        other_rx: 587,
        loopback_tx: 12_000_000,
        other_tx: 30_000,
        ..NetworkBytes::default()
    };

    let [received, sent] = words(&bytes);

    assert_eq!(received, "1 KB, part of it within this Mac");
    assert_eq!(sent, "12 MB, part of it within this Mac");
}

#[test]
fn traffic_past_what_a_sum_holds_is_no_reading() {
    // Goal: counts no Mac can have moved, as a damaged file may hold, stop nothing and read as
    // unknown.
    // Method: word two counts whose sum passes the largest number, beside one that rests.
    let bytes = NetworkBytes {
        other_rx: u64::MAX,
        unknown_rx: 1,
        ..NetworkBytes::default()
    };

    let [received, sent] = words(&bytes);

    assert_eq!(received, "–");
    assert_eq!(sent, "0 KB");
}
