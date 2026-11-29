//! The held-second App history cell: what opening the App histories of a held second costs on a
//! recording, the route on which the app's live backend registers a context's saved tables as
//! query sources, and what this process holds in memory after it. It opens the recording
//! through `LiveSession`, as the app's live backend does, with no window, under the latency
//! cells' release build and thread counts:
//!
//! ```text
//! FLIGHTDECK_HELD_RECORDING=<a recording> POLARS_MAX_THREADS=6 POLARS_ASYNC_THREAD_COUNT=1
//! cargo test --release --manifest-path desktop/Cargo.toml --features automation \
//!     --bin flightdeck held_history_tests -- --ignored --nocapture
//! ```
//!
//! The held second is the newest saved second less what a context shows after it, so its whole
//! context lies in saved minutes where the recording holds enough of them, and the middle of the
//! saved seconds where it holds fewer. The first App's history registers the context's saved
//! tables, and the later Apps' histories find them registered, so the cell prints the two apart.
//! Each run is a process of its own, since the memory it prints is this process's.
use std::path::PathBuf;
use std::sync::PoisonError;
use std::time::Instant;

use collector::clock::Timebase;
use serde_json::{Value, json};
use viewer::LiveSession;
use viewer::live_app_response::KeyKind;

use super::{CELLS, assert_timed_as_shipped};

/// The Apps whose histories the cell opens, the first of the held second's Apps page.
const APPS_TIMED: usize = 10;

#[test]
#[ignore = "opt-in App history cost on a recording; needs FLIGHTDECK_HELD_RECORDING"]
fn opening_the_app_histories_of_a_held_second_costs() {
    // Goal: time the App histories a held second opens from the saved minutes, and read the
    // memory this process holds after them.
    // Method: open the recording through the live backend, hold a second whose context lies in
    // saved minutes, open the saved history of each of the first Apps of its Apps page in turn,
    // timing each call, and read this process's footprint and resident memory after the last.
    let _cell = CELLS.lock().unwrap_or_else(PoisonError::into_inner);
    assert_timed_as_shipped();
    let recording = PathBuf::from(std::env::var_os("FLIGHTDECK_HELD_RECORDING").unwrap());
    let mut live = LiveSession::open(&recording).unwrap();
    let second = opening_the_app_histories_of_a_held_second_costs_second(&live.catalog());
    live.select(second, 0).unwrap();
    let apps = live.apps_page(0).unwrap();
    let keys = opening_the_app_histories_of_a_held_second_costs_keys(&apps);

    let mut times_ms = Vec::with_capacity(keys.len());
    for (kind, bytes) in &keys {
        let started = Instant::now();
        let history = live.app_history(*kind, bytes).unwrap();
        times_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        assert!(
            history["restoration_error"].is_null(),
            "{}",
            history["restoration_error"]
        );
    }
    let pid = collector::processes::own_pid().unwrap();
    let usage = collector::processes::read_usage(Timebase::read().unwrap(), pid)
        .unwrap()
        .unwrap();

    let (first_ms, rest_ms) = times_ms.split_first().unwrap();
    let summary = json!({
        "cell": "held-history", "recording": recording, "second": second,
        "apps": keys.len(), "first_ms": first_ms, "rest_ms": rest_ms,
        "footprint_bytes": usage.footprint_bytes, "resident_bytes": usage.resident_bytes,
    });
    println!("{summary}");
    assert_eq!(keys.len(), APPS_TIMED, "{summary}");
}

/// The second the cell holds: the newest saved second less what a context shows after it, or
/// the middle of the saved seconds where that leaves the first saved second behind the context.
fn opening_the_app_histories_of_a_held_second_costs_second(catalog: &Value) -> u64 {
    let first = catalog["first_second"].as_u64().unwrap();
    let last = catalog["last_second"].as_u64().unwrap();
    assert!(first < last);
    let after = last.saturating_sub(viewer::CONTEXT_AFTER_SECONDS);
    let before = viewer::CHARTED_SECONDS - viewer::CONTEXT_AFTER_SECONDS;
    if first + before <= after {
        after
    } else {
        first + (last - first) / 2 // Floors, so the second is a saved one.
    }
}

/// The keys of the first `APPS_TIMED` Apps of an Apps page.
fn opening_the_app_histories_of_a_held_second_costs_keys(apps: &Value) -> Vec<(KeyKind, Vec<u8>)> {
    let rows = apps["apps"].as_array().unwrap();
    rows.iter()
        .take(APPS_TIMED)
        .map(|app| {
            let key = crate::live_source::app_key_from_json(app).unwrap();
            let kind = crate::live_source::app_key_kind(&key.kind).unwrap();
            let bytes = crate::live_source::app_key_bytes(&key.bytes_hex).unwrap();
            (kind, bytes)
        })
        .collect()
}
