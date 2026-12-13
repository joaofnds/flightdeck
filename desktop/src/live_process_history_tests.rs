use crate::live_process_history::{filter_reason, name_bytes};

#[test]
fn process_history_empty_and_unknown_filters_have_distinct_local_reasons() {
    // Goal: an empty name and an unavailable one each say why they have no history, and a named
    // group has none to give. Method: ask for the reason of each filter.
    assert_eq!(
        filter_reason(Some("hex:")),
        Some("Empty executable names have no captured named history")
    );
    assert_eq!(
        filter_reason(Some("unavailable")),
        Some("Executable identity unavailable; named history unavailable")
    );
    assert!(filter_reason(Some("hex:61")).is_none());
}

#[test]
fn a_filter_keeps_the_bytes_of_a_name_that_is_not_utf8() {
    // Goal: two names that render as the same replacement character stay distinct groups.
    // Method: read the bytes of two filters of one byte each that no UTF-8 text holds.
    assert_eq!(name_bytes("hex:ff"), Ok(Some(vec![0xff])));
    assert_eq!(name_bytes("hex:fe"), Ok(Some(vec![0xfe])));
    assert_eq!(name_bytes("hex:"), Ok(None));
    assert_eq!(name_bytes("unavailable"), Ok(None));
}
