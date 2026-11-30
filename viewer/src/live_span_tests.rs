//! A live session over a recording longer than the span of the clock its history lists.

use super::identity_fixture::{Fixture, saved_commitment};
use super::*;

const SECOND_FIRST: u64 = 100_000;
const SECOND_FAR: u64 = SECOND_FIRST + 100_000;

#[test]
fn a_saved_second_reads_through_damage_elsewhere_in_the_listed_span() {
    // Goal: a failed check of the list leaves the reads it was guarding, as a failed saved read
    // leaves the readings the ring holds.
    // Method: save minutes in two hours, damage the newest, open before the damage, and select a
    // second of the older one.
    let fixture = {
        let mut fixture = Fixture::registered();
        fixture.publish_with_system_rows(SECOND_FIRST);
        fixture.skip_run_ticks(59);
        fixture.publish_with_system_rows(SECOND_FAR);
        fixture.seal();
        fixture
    };
    let mut live = LiveSession::open(&fixture.root).unwrap();
    let run = fixture.writer.identity().unwrap();
    std::fs::write(saved_commitment(&fixture.root, &run, 1), b"damage").unwrap();

    let selected = live.select(SECOND_FIRST, 0).unwrap();

    assert_eq!(selected["selected"]["publication"], 1);
    assert!(live.catalog()["history_error"].is_string());
}

#[test]
fn a_minute_with_no_clock_updates_a_list_it_does_not_change() {
    // Goal: the recording's count and ends come from the catalog, so they stay current when the
    // windows a session lists do not change.
    // Method: save a minute with no clock, which no clock range lists, and refresh.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.seal();
    let mut live = LiveSession::open(&fixture.root).unwrap();
    fixture.skip_run_ticks(59);
    fixture.publish_without_clock();
    fixture.seal();

    live.refresh_history().unwrap();

    assert_eq!(
        live.history.as_ref().unwrap().catalog()["unknown_clock_ticks"],
        1
    );
}

#[test]
fn a_refresh_keeps_what_a_read_verified_of_a_held_window() {
    // Goal: a window an earlier session's read verified stays verified under a hold, so a minute
    // saved meanwhile does not read the held window's files again.
    // Method: hold an old second, put a stray file beside its proof, which only a read of its
    // files would notice, save a new minute and refresh.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.seal();
    fixture.skip_run_ticks(59);
    for offset in 0..8 {
        fixture.publish_with_system_rows(SECOND_FAR + offset);
    }
    fixture.seal();
    let mut live = LiveSession::open(&fixture.root).unwrap();
    live.select(SECOND_FIRST, 0).unwrap();
    let run = fixture.writer.identity().unwrap();
    std::fs::write(
        saved_commitment(&fixture.root, &run, 0).with_file_name("stray.parquet"),
        b"",
    )
    .unwrap();
    fixture.skip_run_ticks(52);
    fixture.publish_with_system_rows(SECOND_FAR + 60);
    fixture.seal();

    let refreshed = live.refresh_history();

    assert!(refreshed.is_ok(), "{refreshed:?}");
}

#[test]
fn a_tail_finds_a_reading_at_the_far_end_of_its_range() {
    // Goal: what a span holds covers the whole of a context's older tail, so the tail does not
    // depend on the read before it.
    // Method: save a reading in the last seconds of a tail's range and a newer minute, open, and
    // read the tail with no select before it.
    let newest = SECOND_FIRST + 10_000;
    let reading = newest - 4570;
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(reading);
    fixture.seal();
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(newest);
    fixture.seal();
    let mut live = LiveSession::open(&fixture.root).unwrap();

    let tail = live.earlier_context(newest - 915).unwrap();

    let walls: Vec<u64> = tail["earlier_trends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point["wall_ns"].as_u64().unwrap() / NANOSECONDS_PER_SECOND)
        .collect();
    assert_eq!(walls, [reading]);
}
