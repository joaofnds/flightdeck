//! A session over a registered recording, saved through the persister's own worker.

use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;

use collector::processes::Usage;
use collector::recording::RegisteredRun;
use persistence::Error;
use persistence::canonical::ReadWork;
use persistence::canonical::catalog::Catalog;
use persistence::resources::ByteBudget;

use super::Session;
use super::earlier::{KeptTail, TailRange};
use crate::live::identity_fixture::Fixture;
use crate::live_app_response::KeyKind;
use crate::root_fixture::{older_root, unfinished_root};

const SECOND_FIRST: u64 = 1000;

/// Two minutes saved: the run's ticks 58 and 59, then its ticks 60 and 61.
fn registered_two_minutes() -> Fixture {
    let mut fixture = Fixture::registered();
    fixture.start_at_run_tick(58);
    for offset in 0..4 {
        fixture.publish_with_system_rows(SECOND_FIRST + offset);
    }
    fixture.seal();
    fixture
}

#[test]
fn a_session_refuses_a_recording_of_an_older_format() {
    // Goal: a recording this version cannot read is refused and never reads as an empty one.
    // Method: open a session over a root as the previous format left it.
    let root = older_root();

    let opened = Session::open(&root);

    assert!(matches!(opened, Err(Error::Io(error)) if error.kind() == ErrorKind::Unsupported));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_session_finds_no_recording_in_a_root_still_being_set_up() {
    // Goal: the last moment of a first launch reads as a recording not there yet.
    // Method: open a session over a root whose setup stopped after its identity.
    let root = unfinished_root();

    let opened = Session::open(&root);

    assert!(matches!(opened, Err(Error::Io(error)) if error.kind() == ErrorKind::NotFound));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_session_opens_a_registered_recording_at_its_two_ends() {
    // Goal: a session reaches a registered recording through its catalog alone.
    // Method: save two minutes through the worker and open a session over them.
    let fixture = registered_two_minutes();

    let session = Session::open(&fixture.root).unwrap();

    let catalog = session.catalog();
    assert_eq!(catalog["first_second"], SECOND_FIRST);
    assert_eq!(catalog["last_second"], SECOND_FIRST + 3);
    assert_eq!(catalog["unknown_clock_ticks"], 0);
    assert_eq!(session.windows.len(), 2);
}

#[test]
fn a_selection_reads_a_registered_window_with_its_rates() {
    // Goal: a selected second reads the same way from a registered window, and the first reading of
    // a minute takes its rates from the minute before it.
    // Method: save two minutes and select the first second of the second minute.
    let fixture = registered_two_minutes();
    let mut session = Session::open(&fixture.root).unwrap();

    let selected = session.select(SECOND_FIRST + 2, 0).unwrap();

    assert_eq!(selected["selected"]["publication"], 3);
    assert_eq!(selected["trends"].as_array().unwrap().len(), 4);
    assert!(selected["summary"]["cpu_percent"].is_number());
}

#[test]
fn runs_sharing_a_second_both_stay_selectable() {
    // Goal: two runs on one wall second are two readings, neither hiding the other, as with a clock
    // set back between runs.
    // Method: save a run of the recording and then a second run over the same seconds, open a
    // session, and select the second of each.
    let first = registered_two_minutes();
    let mut second = Fixture::new_mode(true, 2, Some(&first));
    second.start_at_run_tick(58);
    for offset in 0..4 {
        second.publish_with_system_rows(SECOND_FIRST + offset);
    }
    second.seal();
    let mut session = Session::open(&first.root).unwrap();

    let one = session.select(SECOND_FIRST + 1, 0).unwrap();
    let other = session.select(SECOND_FIRST + 1, 1).unwrap();

    assert_eq!(session.windows.len(), 4);
    assert_eq!(one["alternatives"].as_array().unwrap().len(), 2);
    assert_ne!(one["selected"]["run"], other["selected"]["run"]);
    assert_eq!(
        one["selected"]["publication"],
        other["selected"]["publication"]
    );
}

#[test]
fn a_reading_with_no_clock_is_counted_and_its_window_still_reads() {
    // Goal: a window with partly missing clocks is found through the readings that have one, and
    // the rest are counted rather than lost.
    // Method: save a minute of a reading with clocks and one without, and select the first.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.publish_without_clock();
    fixture.seal();
    let mut session = Session::open(&fixture.root).unwrap();

    let selected = session.select(SECOND_FIRST, 0).unwrap();

    assert_eq!(selected["selected"]["publication"], 1);
    assert_eq!(session.catalog()["unknown_clock_ticks"], 1);
}

#[test]
fn readings_with_no_clock_at_all_are_counted_with_no_second_to_show() {
    // Goal: readings no clock can place still count, and a recording of nothing else has no ends to
    // offer rather than wrong ones.
    // Method: save a minute of readings without clocks and open a session.
    let mut fixture = Fixture::registered();
    fixture.publish_without_clock();
    fixture.publish_without_clock();
    fixture.seal();

    let session = Session::open(&fixture.root).unwrap();

    let catalog = session.catalog();
    assert_eq!(catalog["first_second"], serde_json::Value::Null);
    assert_eq!(catalog["unknown_clock_ticks"], 2);
}

/// Three minutes saved, the first a long way before the others on the clock and out of reach of
/// their span, though the run's ticks follow on.
const SECOND_FAR: u64 = SECOND_FIRST + 100_000;

fn registered_far_apart() -> Fixture {
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FAR);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FAR + 60);
    fixture.seal();
    fixture
}

/// The numbers of the windows `session` lists.
fn registered_numbers(session: &Session) -> Vec<u64> {
    session
        .windows
        .iter()
        .map(|manifest| manifest.identity.window)
        .collect()
}

/// The proof of the listed window with number `window`.
fn registered_refusal(read: persistence::Result<serde_json::Value>) -> ErrorKind {
    match read {
        Err(Error::Io(error)) => error.kind(),
        other => panic!("not an I/O refusal: {other:?}"),
    }
}

fn registered_proof(session: &Session, window: u64) -> PathBuf {
    let manifest = session
        .windows
        .iter()
        .find(|manifest| manifest.identity.window == window)
        .unwrap();

    persistence::commitment_path(&session.root, manifest)
}

#[test]
fn a_session_lists_only_the_windows_of_the_span_it_reads() {
    // Goal: what a session holds follows the span it reads and never what the recording saved, and
    // the ends of the recording stay known.
    // Method: save three minutes, the first far before the others, open a session, then select a
    // second of each end.
    let fixture = registered_far_apart();
    let mut session = Session::open(&fixture.root).unwrap();
    let opened = registered_numbers(&session);
    let catalog = session.catalog();

    let old = session.select(SECOND_FIRST, 0).unwrap();
    let at_old = registered_numbers(&session);
    let new = session.select(SECOND_FAR + 60, 0).unwrap();

    assert_eq!(opened, [1, 2]);
    assert_eq!(catalog["first_second"], SECOND_FIRST);
    assert_eq!(catalog["last_second"], SECOND_FAR + 60);
    assert_eq!(old["selected"]["publication"], 1);
    assert_eq!(at_old, [0]);
    assert_eq!(new["selected"]["publication"], 3);
    assert_eq!(registered_numbers(&session), [1, 2]);
}

#[test]
fn a_read_past_the_listed_span_fails_rather_than_finding_nothing() {
    // Goal: a session lists one span, and a read outside it that found no readings would draw a gap
    // in the recording where there is none.
    // Method: save minutes far apart, open a session at the newest, and read a range of the oldest.
    let fixture = registered_far_apart();
    let session = Session::open(&fixture.root).unwrap();
    let range = super::ContextRange::ending_at(SECOND_FIRST).unwrap();

    let read = session.context(range, &mut Vec::new());

    assert!(matches!(
        read,
        Err(Error::Bound("read past the session's span"))
    ));
}

#[test]
fn a_read_of_kept_parts_past_the_listed_span_fails_rather_than_finding_nothing() {
    // Goal: the tables a minute keeps for the App histories answer for the same span.
    // Method: save minutes far apart, open a session at the newest, and read parts of the oldest.
    let fixture = registered_far_apart();
    let session = Session::open(&fixture.root).unwrap();
    let range = super::ContextRange::ending_at(SECOND_FIRST).unwrap();

    let read = session.visit_sealed_parts(range, KeyKind::Executable, b"app", |_part| Ok(()));

    assert!(matches!(
        read,
        Err(Error::Bound("read past the session's span"))
    ));
}

#[test]
fn an_unavailable_old_window_stops_no_reader_of_a_newer_one() {
    // Goal: damage outside what a reader asks for cannot stop it, and damage it asks for is
    // explicit.
    // Method: save three minutes far apart, damage the oldest one's proof, then open a session and
    // select a second of the newest and of the oldest.
    let fixture = registered_far_apart();
    let mut session = Session::open(&fixture.root).unwrap();
    session.select(SECOND_FIRST, 0).unwrap();
    std::fs::write(registered_proof(&session, 0), b"damage").unwrap();

    let mut reopened = Session::open(&fixture.root).unwrap();
    let new = reopened.select(SECOND_FAR + 60, 0);
    let old = reopened.select(SECOND_FIRST, 0);

    assert_eq!(new.unwrap()["selected"]["publication"], 3);
    assert_eq!(registered_refusal(old), ErrorKind::InvalidData);
}

#[test]
fn a_second_name_for_an_old_minute_adds_no_minute_and_stops_no_reader() {
    // Goal: a retry reuses a seal's one name, so a second name is damage, which neither counts as
    // another minute nor changes what a reader finds at either end.
    // Method: save three minutes far apart, link the oldest's seal under the free name of its
    // second publication, then open a session and select a second of the newest and of the oldest.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.publish_with_system_rows(SECOND_FIRST + 1);
    fixture.skip_run_ticks(58);
    fixture.publish_with_system_rows(SECOND_FAR);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FAR + 60);
    fixture.seal();
    let seal = registered_oldest_seal(&fixture.root);
    let name = seal.file_name().unwrap().to_str().unwrap();
    assert!(name.ends_with("1.seal"));
    std::fs::hard_link(&seal, seal.with_file_name(name.replace("1.seal", "2.seal"))).unwrap();

    let mut session = Session::open(&fixture.root).unwrap();
    let new = session.select(SECOND_FAR + 60, 0).unwrap();
    let old = session.select(SECOND_FIRST, 0).unwrap();

    assert_eq!(new["selected"]["publication"], 4);
    assert_eq!(old["selected"]["publication"], 1);
    assert_eq!(registered_numbers(&session), [0]);
}

/// The seal of the oldest minute saved, whose name sorts first in its leaf.
fn registered_oldest_seal(root: &std::path::Path) -> PathBuf {
    let mut leaves = std::fs::read_dir(root.join("ordinary")).unwrap();
    let leaf = leaves.next().unwrap().unwrap().path();
    assert!(leaves.next().is_none());

    std::fs::read_dir(leaf)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .min()
        .unwrap()
}

/// Saves a minute at each of `seconds`, each in a window of its own.
fn registered_minutes_at(seconds: &[u64]) -> Fixture {
    let mut fixture = Fixture::registered();
    for second in seconds {
        fixture.publish_with_system_rows(*second);
        fixture.skip_run_ticks(59);
    }
    fixture.seal();
    fixture
}

/// Damages the proof of `window` of the recording at `fixture`, which holds a reading at `second`.
fn registered_damage(fixture: &Fixture, second: u64, window: u64) {
    let mut session = Session::open(&fixture.root).unwrap();
    session.select(second, 0).unwrap();
    std::fs::write(registered_proof(&session, window), b"damage").unwrap();
}

#[test]
fn a_healthy_second_beside_damage_reads_whichever_read_came_before_it() {
    // Goal: a span never claims windows it left out, so a healthy reading beside damage stays
    // readable rather than reading as nothing.
    // Method: save minutes where the third falls in the margin of a read of the first, damage the
    // third, select the first, and then the second.
    let fixture = registered_minutes_at(&[
        SECOND_FIRST,
        SECOND_FIRST + 600,
        SECOND_FIRST + 1200,
        SECOND_FAR,
    ]);
    registered_damage(&fixture, SECOND_FIRST + 1200, 2);
    let mut session = Session::open(&fixture.root).unwrap();
    session.select(SECOND_FIRST, 0).unwrap();

    let healthy = session.select(SECOND_FIRST + 600, 0).unwrap();

    assert_eq!(healthy["selected"]["publication"], 2);
}

#[test]
fn a_damaged_second_is_refused_whichever_read_came_before_it() {
    // Goal: damage a read reaches is explicit, so it never reads as a second with no readings, and
    // what a read answers does not follow what the session read before it.
    // Method: save minutes where the third falls in the margin of a read of the first, damage the
    // third, select the first, and then the third.
    let fixture = registered_minutes_at(&[
        SECOND_FIRST,
        SECOND_FIRST + 600,
        SECOND_FIRST + 700,
        SECOND_FAR,
    ]);
    registered_damage(&fixture, SECOND_FIRST + 700, 2);
    let mut session = Session::open(&fixture.root).unwrap();
    session.select(SECOND_FIRST, 0).unwrap();

    let damaged = session.select(SECOND_FIRST + 700, 0);

    assert!(matches!(damaged, Err(Error::Io(error)) if error.kind() == ErrorKind::InvalidData));
}

#[test]
fn a_span_that_fails_to_load_leaves_the_list_it_had() {
    // Goal: the windows, their bounds and the span change together, so a failed load leaves
    // nothing for the next read of the older tail to index out of step.
    // Method: save three minutes, the first with a reading of no clock so a load reads its ticks,
    // and a fourth far later, put a stray file beside the first, open a session over the fourth,
    // select a second of the first, which lists more windows than the session holds, and then
    // ask the older tail of that second whether it fills in one batch.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.publish_without_clock();
    fixture.skip_run_ticks(58);
    fixture.publish_with_system_rows(SECOND_FIRST + 60);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FIRST + 120);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FAR);
    fixture.seal();
    let mut listed = Session::open(&fixture.root).unwrap();
    listed.select(SECOND_FIRST, 0).unwrap();
    let stray = registered_proof(&listed, 0).with_file_name("stray.parquet");
    std::fs::write(&stray, b"").unwrap();
    let mut session = Session::open(&fixture.root).unwrap();

    let failed = session.select(SECOND_FIRST, 0);

    assert_eq!(registered_refusal(failed), ErrorKind::InvalidData);
    let tail =
        KeptTail::default().fills_in_one_batch(&session, TailRange::of_context(SECOND_FIRST));
    assert!(tail.is_ok(), "{tail:?}");
}

#[test]
fn damage_in_the_margin_of_a_span_stops_no_reader_of_what_it_needs() {
    // Goal: a span's margin is only there to save a load later, so damage in it costs a reader
    // nothing it asked for, and it is explicit once a reader asks for it.
    // Method: save minutes further apart than a read needs and closer than its margin, damage the
    // older one's proof, select a second of the newer one, and then one of the older.
    const NEEDED_SECONDS: u64 = 3660;
    let newer = SECOND_FIRST + NEEDED_SECONDS + 300;
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(newer);
    fixture.seal();
    let mut session = Session::open(&fixture.root).unwrap();
    std::fs::write(registered_proof(&session, 0), b"damage").unwrap();

    let mut reopened = Session::open(&fixture.root).unwrap();
    let listed = registered_numbers(&reopened);
    let new = reopened.select(newer, 0);
    let old = session.select(SECOND_FIRST, 0);

    assert_eq!(listed, [1]);
    assert_eq!(new.unwrap()["selected"]["publication"], 2);
    assert_eq!(registered_refusal(old), ErrorKind::InvalidData);
}

#[test]
fn damage_in_a_margin_window_of_no_clock_bounds_stops_no_reader_of_what_it_needs() {
    // Goal: a margin window whose bounds must come from its ticks, because one of its readings has
    // no clock, costs a reader nothing it asked for when it is damaged, and it is explicit once a
    // reader asks for it.
    // Method: save a minute with a reading of no clock and, further on than a read needs but
    // within its margin, a newer minute, put a stray file beside the older one's proof, then open
    // a session, select a second of the newer minute, and then one of the older.
    const NEEDED_SECONDS: u64 = 3660;
    let newer = SECOND_FIRST + NEEDED_SECONDS + 300;
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.publish_without_clock();
    fixture.skip_run_ticks(58);
    fixture.publish_with_system_rows(newer);
    fixture.seal();
    let mut listed = Session::open(&fixture.root).unwrap();
    listed.select(SECOND_FIRST, 0).unwrap();
    let stray = registered_proof(&listed, 0).with_file_name("stray.parquet");
    std::fs::write(&stray, b"").unwrap();

    let mut session = Session::open(&fixture.root).unwrap();
    let new = session.select(newer, 0);
    let old = session.select(SECOND_FIRST, 0);

    assert_eq!(new.unwrap()["selected"]["publication"], 3);
    assert_eq!(registered_refusal(old), ErrorKind::InvalidData);
}

#[test]
fn a_reopen_keeps_what_an_earlier_read_verified() {
    // Goal: a reopen need not verify a registered window's files again, as with any other window.
    // Method: read a window, put a stray file beside its tables, reopen, and read it again, which
    // a first read of the window would refuse.
    let fixture = registered_far_apart();
    let mut session = Session::open(&fixture.root).unwrap();
    session.select(SECOND_FAR + 60, 0).unwrap();
    let verified = session.verified_windows();
    let stray = registered_proof(&session, 2).with_file_name("stray.parquet");
    std::fs::write(stray, []).unwrap();
    let cancellation = Arc::new(crate::Cancellation::default());

    let mut reopened = Session::reopen(&fixture.root, cancellation, 0, verified).unwrap();
    let again = reopened.select(SECOND_FAR + 60, 0);
    let fresh = Session::open(&fixture.root)
        .unwrap()
        .select(SECOND_FAR + 60, 0);

    assert_eq!(again.unwrap()["selected"]["publication"], 3);
    assert_eq!(registered_refusal(fresh), ErrorKind::InvalidData);
}

#[test]
fn a_session_sees_when_a_new_minute_lands_in_its_span() {
    // Goal: a session can tell its list has gone stale without listing the recording.
    // Method: open a session, save one more minute in its span, and ask again.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.seal();
    let session = Session::open(&fixture.root).unwrap();
    let before = session.lists_every_window_of_its_span().unwrap();
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(SECOND_FIRST + 60);
    fixture.seal();

    let after = session.lists_every_window_of_its_span().unwrap();

    assert!(before);
    assert!(!after);
}

#[test]
fn a_live_session_lists_a_minute_once_it_is_saved() {
    // Goal: a live session follows what the persister saves through the catalog.
    // Method: open a live session over a registered recording with nothing saved, save a minute,
    // and poll until the session lists it.
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.skip_run_ticks(59);
    let mut session = crate::LiveSession::open(&fixture.root).unwrap();
    let before = session.catalog();
    fixture.publish_with_system_rows(SECOND_FIRST + 60);
    fixture.seal();

    fixture.seal();
    session.list_saved().unwrap();

    assert_eq!(before["windows"], 0);
    assert_eq!(session.catalog()["windows"], 2);
    assert_eq!(session.catalog()["history_error"], serde_json::Value::Null);
}

/// Saves a reading at `second` through the worker as the first of the next minute.
fn registered_save_minute(fixture: &mut Fixture, second: u64) {
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(second);
    fixture.seal();
}

/// Reads the recording's two ends through a session of its own, and how many windows it listed.
fn registered_read_both_ends(fixture: &Fixture, oldest: u64, newest: u64) -> usize {
    let mut session = Session::open(&fixture.root).unwrap();
    let catalog = session.catalog();

    assert_eq!(catalog["first_second"], oldest);
    assert_eq!(catalog["last_second"], newest);
    assert_eq!(session.select(newest, 0).unwrap()["second"], newest);
    assert_eq!(session.select(oldest, 0).unwrap()["second"], oldest);
    assert!(session.select(oldest, 0).unwrap()["selected"].is_object());

    session.windows.len()
}

/// The windows the long recording's test reads at: either side of the old cap of a session's list
/// and twice past it. A link takes about a millisecond, so the checks take a shorter recording that
/// still passes the 4,096 windows one range of the catalog holds.
#[cfg(feature = "long-recording")]
const WINDOW_COUNTS: [u64; 4] = [65_535, 65_536, 65_537, 131_072];
#[cfg(not(feature = "long-recording"))]
const WINDOW_COUNTS: [u64; 4] = [1_023, 1_024, 1_025, 4_100];
const _: () = assert!(WINDOW_COUNTS[0] + 1 == WINDOW_COUNTS[1]);
const _: () = assert!(WINDOW_COUNTS[1] + 1 == WINDOW_COUNTS[2]);

/// The windows of the recordings a lookup's cost is measured over, a minute each for 1, 7 and 30
/// days, of which the checks take the first.
#[cfg(feature = "long-recording")]
const WINDOW_COUNTS_OF_DAYS: [u64; 3] = [1_440, 10_080, 43_200];
#[cfg(not(feature = "long-recording"))]
const WINDOW_COUNTS_OF_DAYS: [u64; 1] = [1_440];

/// Where linked windows start, far enough past the first second that no real save reaches them.
const SECOND_BETWEEN: u64 = SECOND_FIRST + 20_000;

/// The readings the recording's catalog names, counted from their names alone, so that a recording
/// whose links went missing cannot pass for a long one.
fn registered_readings(fixture: &Fixture) -> u64 {
    const PAGES_MAX: u64 = 2_048;
    let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
    let catalog = Catalog::open(&fixture.root, &budget).unwrap();
    let mut readings = 0;
    let mut after = None;
    for _page in 0..PAGES_MAX {
        let page = catalog
            .known_page(0, u64::MAX, after, &mut ReadWork::default())
            .unwrap();
        readings += u64::try_from(page.readings.len()).unwrap();
        after = page.next;
        if after.is_none() {
            return readings;
        }
    }

    panic!("more readings than {PAGES_MAX} pages hold");
}

/// Asserts that `work` is what `lookups` lookups read in a tree of `windows` links. Each crosses
/// twice the levels of an even tree of 16 children, since keys that share digits split unevenly, at
/// 16 entries a level, and then reads a leaf of 128 links. A walk of the tree passes this.
fn registered_assert_entries(work: &ReadWork, lookups: u64, windows: u64) {
    let levels = 2 * (u64::from(windows.ilog(16)) + 1);
    let entries_max = lookups * (levels * 16 + 128);
    assert!(
        work.entries <= entries_max,
        "{windows} windows: {} entries, at most {entries_max}",
        work.entries
    );
}

/// Takes the right to list from every child of the run's first branch but the newest, so a read
/// that walks what the run saved fails. Returns them, for `registered_wall_restore`.
fn registered_wall_off_older_links(fixture: &Fixture) -> Vec<PathBuf> {
    const KEY_DIGITS: usize = 80;
    let mut directory = fixture.root.join("ordinary");
    for _level in 0..KEY_DIGITS {
        let mut children: Vec<PathBuf> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_dir())
            .collect();
        children.sort_unstable();
        let newest = children.pop().unwrap();
        if !children.is_empty() {
            for child in &children {
                registered_wall_mode(child, 0o000);
            }
            return children;
        }
        directory = newest;
    }

    panic!("no branch in {KEY_DIGITS} digits");
}

fn registered_wall_mode(directory: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let permissions = std::fs::Permissions::from_mode(mode);
    std::fs::set_permissions(directory, permissions).unwrap();
}

fn registered_wall_restore(walled: &[PathBuf]) {
    for directory in walled {
        registered_wall_mode(directory, 0o700);
    }
}

#[test]
fn a_recording_past_the_old_cap_of_windows_reads_at_both_ends() {
    // Goal: a recording keeps opening and answering at its oldest and newest seconds at 65,535,
    // 65,536, 65,537 and 131,072 windows, a live reader goes on across the old cap, and neither
    // lists or reads what lies between.
    // Method: save real minutes at both ends through the worker and link windows between them whose
    // proofs do not read, so that admitting any of them fails the read. Then cross the cap with
    // real saves while a live session lists the saved minutes again.
    let [below, at, above, twice] = WINDOW_COUNTS;
    let newest = SECOND_BETWEEN + twice + 20_000;
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.seal();
    registered_link_between(&fixture, SECOND_BETWEEN, 1..below - 1);
    registered_save_minute(&mut fixture, newest);
    let readings_below = registered_readings(&fixture);

    let listed_below = registered_read_both_ends(&fixture, SECOND_FIRST, newest);
    let mut live = crate::LiveSession::open(&fixture.root).unwrap();
    fixture.seal();
    live.list_saved().unwrap();
    registered_save_minute(&mut fixture, newest + 60);
    fixture.seal();
    live.list_saved().unwrap();
    let live_at = live.catalog();
    let readings_at = registered_readings(&fixture);
    let listed_at = registered_read_both_ends(&fixture, SECOND_FIRST, newest + 60);
    registered_save_minute(&mut fixture, newest + 120);
    fixture.seal();
    live.list_saved().unwrap();
    let live_above = live.catalog();
    let readings_above = registered_readings(&fixture);
    let listed_above = registered_read_both_ends(&fixture, SECOND_FIRST, newest + 120);
    registered_link_between(&fixture, SECOND_BETWEEN, below - 1..twice - 4);
    registered_save_minute(&mut fixture, newest + 180);
    fixture.seal();
    live.list_saved().unwrap();
    let live_twice = live.catalog();
    let readings_twice = registered_readings(&fixture);
    let listed_twice = registered_read_both_ends(&fixture, SECOND_FIRST, newest + 180);
    let oldest_of_live = live.select(SECOND_FIRST, 0).unwrap();

    assert_eq!(readings_below, below);
    assert_eq!(readings_at, at);
    assert_eq!(readings_above, above);
    assert_eq!(readings_twice, twice);
    assert_eq!(live_at["last_second"], newest + 60);
    assert_eq!(live_at["windows"], 2);
    assert_eq!(live_above["last_second"], newest + 120);
    assert_eq!(live_above["windows"], 3);
    assert_eq!(live_twice["last_second"], newest + 180);
    assert_eq!(live_twice["windows"], 4);
    assert_eq!(oldest_of_live["second"], SECOND_FIRST);
    assert_eq!(live.catalog()["history_error"], serde_json::Value::Null);
    assert!(listed_below <= 4);
    assert!(listed_at <= 4);
    assert!(listed_above <= 4);
    assert!(listed_twice <= 4);
}

#[test]
fn two_runs_on_one_second_stay_selectable_past_the_old_cap() {
    // Goal: a second two runs share stays selectable in both, with a live reader open, in a
    // recording past the old cap of windows.
    // Method: save minutes at both ends, link windows past the cap between them whose proofs do
    // not read, open a live session, save another run over the oldest second, poll, and select
    // each run there.
    let [below, ..] = WINDOW_COUNTS;
    let mut fixture = Fixture::registered();
    fixture.publish_with_system_rows(SECOND_FIRST);
    fixture.seal();
    registered_link_between(&fixture, SECOND_BETWEEN, 1..below + 2);
    registered_save_minute(&mut fixture, SECOND_BETWEEN + below + 20_000);
    let readings_past_the_cap = registered_readings(&fixture);
    let mut live = crate::LiveSession::open(&fixture.root).unwrap();
    fixture.seal();
    live.list_saved().unwrap();
    let mut sharing = Fixture::new_mode(true, 2, Some(&fixture));
    sharing.start_at_run_tick(58);
    sharing.publish_with_system_rows(SECOND_FIRST);

    sharing.seal();

    sharing.seal();
    live.list_saved().unwrap();
    let mut session = Session::open(&fixture.root).unwrap();
    let one = session.select(SECOND_FIRST, 0).unwrap();
    let other = session.select(SECOND_FIRST, 1).unwrap();
    assert_eq!(readings_past_the_cap, below + 3);
    assert_eq!(one["alternatives"].as_array().unwrap().len(), 2);
    assert_ne!(one["selected"]["run"], other["selected"]["run"]);
    assert_eq!(live.catalog()["history_error"], serde_json::Value::Null);
}

#[test]
fn what_a_lookup_reads_stays_within_the_tree_however_long_the_recording() {
    // Goal: a lookup's work is bounded by the tree's shape and not by what the recording saved, at
    // the sizes of 1, 7 and 30 days.
    // Method: link recordings of those sizes and count what the catalog's lookups read: the two
    // ends and a span of the clock.
    for windows in WINDOW_COUNTS_OF_DAYS {
        let mut fixture = Fixture::registered();
        fixture.publish_with_system_rows(SECOND_FIRST);
        fixture.seal();
        registered_link_between(&fixture, SECOND_FIRST + 20_000, 1..windows);
        let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
        let catalog = Catalog::open(&fixture.root, &budget).unwrap();

        let mut ends = ReadWork::default();
        catalog.newest_known(&mut ends).unwrap();
        catalog.oldest_known(&mut ends).unwrap();
        let mut span = ReadWork::default();
        catalog
            .windows_in(0, (SECOND_FIRST + 1) * super::NS, &mut span)
            .unwrap();

        println!("{windows} windows: {ends:?} {span:?}");
        assert_eq!(registered_readings(&fixture), windows);
        registered_assert_entries(&ends, 2, windows);
        assert_eq!(ends.metadata_admissions, 0);
        assert_eq!(ends.raw_admissions, 0);
        registered_assert_entries(&span, 2, windows);
        assert_eq!(span.metadata_admissions, 1);
        assert_eq!(span.raw_admissions, 0);
    }
}

#[test]
fn a_restart_on_a_long_run_reads_its_tail_and_not_what_it_saved_before() {
    // Goal: a restart costs what the run's tail holds and not what the run saved, at the sizes of
    // 1, 7 and 30 days.
    // Method: publish a run past its ring, save what the ring holds, link the run's earlier windows
    // under it with proofs that do not read, and wall off the directories of the older ones, so
    // that reading or walking them fails. Restart the worker, save the next minute, and count what
    // finding the run's frontier and its newest window read.
    for windows in WINDOW_COUNTS_OF_DAYS {
        let mut fixture = Fixture::registered();
        for offset in 0..windows {
            fixture.publish_with_system_rows(SECOND_FIRST + offset);
        }
        fixture.seal();
        let run = fixture.writer.identity().unwrap();
        registered_link_of_run(&fixture, run, SECOND_FIRST - 1, 1..windows - 8);
        let walled = registered_wall_off_older_links(&fixture);
        fixture.skip_run_ticks(60);
        fixture.publish_with_system_rows(SECOND_FIRST + windows + 60);
        let store = persistence::Store::open(&fixture.root).unwrap();
        let registered = RegisteredRun {
            identity: run,
            ring_name: fixture.writer.name().to_owned(),
            collector_pid: 0,
        };
        let mut held = persistence::worker::HeldWindows::default();

        let started = std::time::Instant::now();
        persistence::worker::seal_held_windows(
            &store,
            &registered,
            None,
            &mut held,
            &persistence::sealed_apps::SealedApps::default(),
        )
        .unwrap();
        let elapsed = started.elapsed();

        let budget = Arc::new(ByteBudget::new(256 * 1024 * 1024));
        let mut work = ReadWork::default();
        let frontier = store.source_frontier(&run, &budget, &mut work).unwrap();
        let catalog = Catalog::open(&fixture.root, &budget).unwrap();
        let mut exact = ReadWork::default();
        let newest = catalog
            .window_holding(&run, windows + 1, &mut exact)
            .unwrap();
        registered_wall_restore(&walled);

        println!("{windows} windows: saved the next minute in {elapsed:?}, {work:?} {exact:?}");
        assert_eq!(registered_readings(&fixture), windows);
        assert_eq!(frontier.unwrap().publication_end(), windows + 2);
        assert!(newest.is_some());
        registered_assert_entries(&work, 2, windows);
        assert_eq!(work.metadata_admissions, 1);
        assert_eq!(work.raw_admissions, 1);
        registered_assert_entries(&exact, 1, windows);
        assert_eq!(exact.metadata_admissions, 1);
        assert_eq!(exact.raw_admissions, 0);
    }
}

/// The usage the baseline fixture of the older formats recorded.
const BASELINE_USAGE: Usage = Usage {
    awake_ns_at_start: 70_000_000_000,
    user_ns: 9_007_199_254_740_993,
    system_ns: 9_007_199_254_741_003,
    energy_nj: 9_007_199_254_741_093,
    instructions: 9_007_199_254_741_993,
    super_instructions: 9_007_199_254_742_993,
    cycles: 18_446_744_073_709_551_605,
    idle_wakeups: 11,
    interrupt_wakeups: 12,
    pageins: 13,
    resident_bytes: 104_857_600,
    footprint_bytes: 125_829_120,
    disk_read_bytes: 9_007_199_254_743_993,
    disk_written_bytes: 9_007_199_254_744_993,
};

#[test]
fn a_saved_process_keeps_the_counters_the_format_baseline_recorded() {
    // Goal: counters no double holds exactly and counters near the top of a u64 read back the same
    // once saved, as the baseline fixture of the older formats recorded them.
    // Method: publish that fixture's usage, save it, open a session, and read each cell by column.
    let mut fixture = Fixture::registered();
    fixture.publish_with_usage(SECOND_FIRST, &BASELINE_USAGE);
    fixture.seal();
    let mut session = Session::open(&fixture.root).unwrap();
    session.select(SECOND_FIRST, 0).unwrap();

    let page = session.page("processes", 0).unwrap();

    let columns = page["columns"].as_array().unwrap();
    let measured = &page["rows"][1];
    let cell = |name: &str| {
        let column = columns.iter().position(|column| column == name).unwrap();
        measured[column].as_str().unwrap().to_owned()
    };
    let saved: Vec<String> = [
        "awake_ns_at_start",
        "user_ns",
        "system_ns",
        "energy_nj",
        "instructions",
        "super_instructions",
        "cycles",
        "idle_wakeups",
        "interrupt_wakeups",
        "pageins",
        "resident_bytes",
        "footprint_bytes",
        "disk_read_bytes",
        "disk_written_bytes",
    ]
    .map(cell)
    .into();
    assert_eq!(
        saved,
        [
            "70000000000",
            "9007199254740993",
            "9007199254741003",
            "9007199254741093",
            "9007199254741993",
            "9007199254742993",
            "18446744073709551605",
            "11",
            "12",
            "13",
            "104857600",
            "125829120",
            "9007199254743993",
            "9007199254744993",
        ]
    );
}

/// Links a window of one reading for each publication of `publications`, a second apart from
/// `second`, under a run of their own.
fn registered_link_between(fixture: &Fixture, second: u64, publications: std::ops::Range<u64>) {
    // Not the first word, which the next run's fixture flips: a save reads its own run's windows,
    // and these proofs do not read.
    let mut run = fixture.writer.identity().unwrap();
    run.run.0[1] ^= 1;
    registered_link_of_run(fixture, run, second, publications);
}

/// Links a window of `run` of one reading for each publication of `publications`, a second apart
/// from `second`.
fn registered_link_of_run(
    fixture: &Fixture,
    run: collector::ring::RunIdentity,
    second: u64,
    publications: std::ops::Range<u64>,
) {
    let readings: Vec<_> = publications
        .map(
            |publication| persistence::canonical::catalog::KnownReading {
                wall_ns: (second + publication) * super::NS,
                run,
                publication,
            },
        )
        .collect();
    persistence::canonical::catalog::fixture::link_unread_windows(&fixture.root, &readings)
        .unwrap();
}
