//! A live session over a recording longer than the span of the clock its history lists.

use super::identity_fixture::{Fixture, saved_commitment};
use super::*;
use crate::session::registered::SPAN_MARGIN_SECONDS;
use crate::session::retention_tests::expire_before;
use crate::session::{
    CHARTED_SECONDS, EARLIER_STRIDE_SECONDS, JOIN_SECONDS, LEAD_IN_SECONDS, LOADED_SECONDS,
};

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
fn a_listing_that_reads_again_clears_the_failure_it_reported() {
    // Goal: the history error says why the last listing of the saved minutes was refused, so it
    // goes once a listing reads again rather than staying for the session's life.
    // Method: save minutes in two hours, damage the newest's proof after opening, select a second
    // of the older one, put the proof back, and list again.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FAR);
    fixture.seal();
    let mut live = LiveSession::open(&fixture.root).unwrap();
    let run = fixture.writer.identity().unwrap();
    let proof = saved_commitment(&fixture.root, &run, 1);
    let saved = std::fs::read(&proof).unwrap();
    std::fs::write(&proof, b"damage").unwrap();
    live.select(SECOND_FIRST, 0).unwrap();
    let reported = live.catalog()["history_error"].clone();
    std::fs::write(&proof, saved).unwrap();

    live.list_saved().unwrap();

    assert!(reported.is_string());
    assert_eq!(live.catalog()["history_error"], Value::Null);
}

#[test]
fn a_refresh_that_lists_the_same_windows_reports_the_recording_as_a_new_session_does() {
    // Goal: the recording's oldest second and its count of readings with no clock come from the
    // catalog, so they stay current when the windows a session lists do not change.
    // Method: save the first eight seconds of a minute, so the retention period can drop five of
    // them and keep the rest, and a minute far later, open, drop those five seconds and save a
    // minute with no clock, which no clock range lists, then list again and compare with a
    // session opened afterwards.
    const SAVED_SECONDS: u64 = 8;
    let mut fixture = Fixture::registered();
    for offset in 0..SAVED_SECONDS {
        fixture.publish_with_system_rows(SECOND_FIRST + offset);
    }
    fixture.skip_run_ticks(60 - SAVED_SECONDS);
    fixture.publish_with_system_rows(SECOND_FAR);
    fixture.seal();
    let mut live = LiveSession::open(&fixture.root).unwrap();
    let before = live.catalog();
    expire_before(&fixture.root, 5 * NANOSECONDS_PER_SECOND);
    fixture.skip_run_ticks(59);
    fixture.publish_without_clock();
    fixture.seal();
    let opened = LiveSession::open(&fixture.root).unwrap().catalog();

    live.list_saved().unwrap();

    assert_ne!(opened["first_second"], before["first_second"]);
    assert_eq!(opened["unknown_clock_ticks"], 1);
    assert_eq!(live.catalog(), opened);
}

#[test]
fn a_refresh_keeps_what_a_read_verified_of_a_held_window() {
    // Goal: a window an earlier session's read verified stays verified under a hold, so a minute
    // saved meanwhile does not read the held window's files again.
    // Method: hold an old second, put a stray file beside its proof, which only a read of its
    // files would notice, save a new minute and list again.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.seal();
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FAR);
    fixture.seal();
    let mut live = LiveSession::open(&fixture.root).unwrap();
    let held = live.select(SECOND_FIRST, 0).unwrap();
    let run = fixture.writer.identity().unwrap();
    std::fs::write(
        saved_commitment(&fixture.root, &run, 0).with_file_name("stray.parquet"),
        b"",
    )
    .unwrap();
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FAR + 60);
    fixture.seal();

    live.list_saved().unwrap();

    assert_eq!(held["selected"]["publication"], 1);
    assert_eq!(live.catalog()["history_error"], Value::Null);
}

#[test]
fn a_tail_finds_a_reading_at_the_far_end_of_its_range() {
    // Goal: what a span holds covers the whole of a context's older tail, so the tail does not
    // depend on the read before it.
    // Method: save a reading in the first stretch of a tail's range and a newer minute, open, and
    // read the tail with no select before it. The session opens with a span reaching a margin
    // back past the newest second's loaded hour, which holds a span for this tail's context taken
    // past its join but not the tail's first seconds, so only a span reaching over the whole tail
    // lists the reading.
    let newest = SECOND_FIRST + 10_000;
    let limit = newest - SPAN_MARGIN_SECONDS - CHARTED_SECONDS - JOIN_SECONDS;
    let context_last_second = limit + CHARTED_SECONDS - 1;
    let tail_first = limit - (LOADED_SECONDS + LEAD_IN_SECONDS - CHARTED_SECONDS);
    let reading = tail_first + EARLIER_STRIDE_SECONDS / 2;
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(reading);
    fixture.seal();
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(newest);
    fixture.seal();
    let mut live = LiveSession::open(&fixture.root).unwrap();

    let tail = live.earlier_context(context_last_second).unwrap();

    let walls: Vec<u64> = tail["earlier_trends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| point["wall_ns"].as_u64().unwrap() / NANOSECONDS_PER_SECOND)
        .collect();
    assert_eq!(walls, [reading]);
}
