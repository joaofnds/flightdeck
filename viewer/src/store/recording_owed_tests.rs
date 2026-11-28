use std::sync::Arc;

use super::staged::PARTS_LOADERS_MAX;
use super::{Parts, RowsKept, find, load_parts};
use crate::cancellation::Cancellation;
use crate::live::identity_fixture::Fixture;
use crate::live_app_response::{Metric, Rankable};
use crate::store::apps::TickApps;
use crate::store::{AppsSecond, ByteBudget, Missing};

#[test]
fn a_store_shows_the_rates_of_a_minutes_first_second_after_a_restart() {
    // Goal: a persister restarted between two minutes costs the store's route no App rate.
    // Method: seal run ticks 59 and 60 in two minutes in two recordings, through one derivation and
    // through one for each minute, add up their Apps as a store does, and compare what each
    // second's stretch holds.
    let seconds_through = |derive: &dyn persistence::worker::Derive| {
        let mut fixture = Fixture::new();
        fixture.start_at_run_tick(59);
        fixture.publish_with_system_rows(1059);
        fixture.publish_with_system_rows(1060);
        fixture.seal_minute_derived(0, derive);
        fixture.seal_minute_derived(1, derive);
        capture(&fixture)
    };
    let stayed = seconds_through(&persistence::sealed_apps::SealedApps::default());

    let restarted = seconds_through(&persistence::canonical::ready_fixture::Restarted);

    assert_eq!(restarted.len(), 2);
    assert_eq!(restarted[0].elapsed_ns, None);
    assert_eq!(restarted[1].elapsed_ns, Some(1_000_000_000));
    assert_eq!(restarted, stayed);
}

#[test]
fn a_loader_keeps_the_rows_a_replay_takes_of_each_second() {
    // Goal: the App rows a loader keeps of each second from its minute's App parts are those a
    // replay of the minute's processes takes, so a View drawn from App parts shows the points a
    // replay would. Where the second came from is the store's to say, from the span's second the
    // rows replace, so the loader names no origin.
    // Method: seal run ticks 58 to 61 in two minutes with the persister restarted between them,
    // two measured processes of one App whose CPU time adds up past what a measure holds at the
    // second tick, then compare each second's Apps, but for its processes and its origin, as a
    // loader that keeps every second's rows holds them and as a replay of the recording takes
    // them.
    let fixture = restarted_fixture();
    let budget = Arc::new(ByteBudget::new(crate::store::BYTES_MAX));

    let kept = kept_rows(&fixture, 0, &budget);
    let replayed = replayed_rows(&fixture);

    assert_eq!(kept.len(), 4);
    assert!(replayed[1].overflowed);
    assert_eq!(
        kept,
        replayed
            .into_iter()
            .map(|second| {
                let (wall_ns, mut rows) = second.rows;
                rows.metadata.origin = crate::store::native::Origin::Unknown;
                (wall_ns, Some(rows))
            })
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_loader_keeps_rows_from_the_second_named_on_where_its_budget_admits_them() {
    // Goal: a loader keeps no rows of a second before the one it is named, and holds why it keeps
    // none where its budget refuses them, so a launch reserves memory only for the seconds its
    // first View shows.
    // Method: keep the rows of the restarted recording from its third second on, once with room
    // for them and once with a budget of no bytes.
    let fixture = restarted_fixture();
    let since_ns = 1_060_000_000_000;
    let room = Arc::new(ByteBudget::new(crate::store::BYTES_MAX));
    let none = Arc::new(ByteBudget::new(0));

    let admitted = kept_rows(&fixture, since_ns, &room);
    let refused = kept_rows(&fixture, since_ns, &none);

    let kept_at = |kept: &[(u64, Option<AppsSecond>)]| {
        kept.iter()
            .map(|(wall_ns, rows)| (*wall_ns, rows.as_ref().map(|rows| rows.missing.clone())))
            .collect::<Vec<_>>()
    };
    let before = [(1_058_000_000_000, None), (1_059_000_000_000, None)];
    assert_eq!(
        kept_at(&admitted),
        [
            &before[..],
            &[(since_ns, Some(None)), (1_061_000_000_000, Some(None))]
        ]
        .concat()
    );
    assert_eq!(
        kept_at(&refused),
        [
            &before[..],
            &[
                (since_ns, Some(Some(Missing::Budget))),
                (1_061_000_000_000, Some(Some(Missing::Budget)))
            ]
        ]
        .concat()
    );
    assert!(refused[2].1.as_ref().unwrap().apps.is_empty());
}

/// A recording of run ticks 58 to 61 in two minutes with the persister restarted between them,
/// and two measured processes of one App whose CPU time adds up past what a measure holds at the
/// second tick.
fn restarted_fixture() -> Fixture {
    let mut fixture = Fixture::new_mode(true, 8, None);
    fixture.measured_also = Some(8);
    fixture.start_at_run_tick(58);
    let mut usage = collector::processes::Usage {
        awake_ns_at_start: 0,
        user_ns: 100,
        system_ns: 200,
        energy_nj: 300,
        instructions: 0,
        super_instructions: 0,
        cycles: 0,
        idle_wakeups: 0,
        interrupt_wakeups: 0,
        pageins: 0,
        resident_bytes: 1024,
        footprint_bytes: 2048,
        disk_read_bytes: 0,
        disk_written_bytes: 0,
    };
    fixture.publish_with_usage(1058, &usage);
    usage.user_ns += 1 << 63;
    fixture.publish_with_usage(1059, &usage);
    usage.user_ns += 500_000_000;
    fixture.publish_with_usage(1060, &usage);
    usage.user_ns += 500_000_000;
    fixture.publish_with_usage(1061, &usage);
    fixture.seal_minute_derived(0, &persistence::canonical::ready_fixture::Restarted);
    fixture.seal_minute_derived(1, &persistence::canonical::ready_fixture::Restarted);

    fixture
}

/// A second's Apps as a replay takes them, and whether the CPU time of the App of pid 7
/// overflowed there.
struct Replayed {
    rows: (u64, AppsSecond),
    overflowed: bool,
}

/// The wall clock of each second of `fixture`'s sealed minutes, oldest first, and its Apps as a
/// loader that keeps the rows of each second from wall clock `since_ns` on, admitted by `budget`,
/// holds them.
fn kept_rows(
    fixture: &Fixture,
    since_ns: u64,
    budget: &Arc<ByteBudget>,
) -> Vec<(u64, Option<AppsSecond>)> {
    let found = found_oldest_first(fixture);
    let rows_kept = RowsKept::Since {
        wall_ns: since_ns,
        budget,
    };

    let batch = super::load_batch(&fixture.root, &found, rows_kept);

    assert_eq!(batch.left_out, None);
    batch
        .seconds
        .into_iter()
        .map(|loaded| (loaded.second.wall_ns, loaded.second.rows))
        .collect()
}

/// The wall clock and the Apps of each second of `fixture`'s sealed minutes, oldest first, as a
/// replay of their processes takes them, with no processes.
fn replayed_rows(fixture: &Fixture) -> Vec<Replayed> {
    let budget = Arc::new(ByteBudget::new(crate::store::BYTES_MAX));
    let operation = Arc::new(Cancellation::default()).operation(0).unwrap();
    let mut seconds = Vec::new();

    let outcome = super::load_payload(&fixture.root, &budget, &operation, |_, second, apps| {
        let TickApps::Loaded(apps) = apps else {
            panic!("the fixture supplies complete process payloads");
        };
        let mut rows = std::mem::replace(apps, AppsSecond::with_room());
        let processes = std::mem::replace(&mut rows.processes, Err(Missing::Unread));
        let payload = processes.unwrap();
        let process = payload
            .processes()
            .find(|process| process.pid() == 7)
            .unwrap();
        let app = usize::try_from(process.app_index().unwrap()).unwrap();
        let overflowed = rows.apps.as_slice()[app].measure(Metric::Cpu).overflowed;
        seconds.push(Replayed {
            rows: (second.wall_ns, rows),
            overflowed,
        });
    })
    .unwrap();

    assert_eq!(outcome.left_out, None);
    seconds
}

/// What adding up the Apps of a stretch handed over, which names no recording.
#[derive(Debug, PartialEq)]
struct Captured {
    elapsed_ns: Option<u64>,
    /// The stretch's App rows, as `Debug` writes them out.
    rows: String,
}

/// What the loaders of a launch add up of the Apps of every sealed minute of `fixture`, oldest
/// first.
fn capture(fixture: &Fixture) -> Vec<Captured> {
    let found = found_oldest_first(fixture);
    let parts = Parts {
        root: &fixture.root,
        found: &found,
        loaders_max: PARTS_LOADERS_MAX,
        rows_kept: RowsKept::Never,
    };
    let (loaded, ()) = load_parts(&parts, || ());
    let mut captured = Vec::new();
    let failure = loaded.take(|_, _, apps| {
        let TickApps::Folded(folded) = apps else {
            return;
        };
        captured.push(Captured {
            elapsed_ns: folded.apps.elapsed_ns(),
            rows: format!("{:?}", folded.apps.apps()),
        });
    });
    assert_eq!(failure, None);
    captured
}

/// The sealed minutes of the loaded hour of `fixture`, oldest first, as a launch reads them.
fn found_oldest_first(fixture: &Fixture) -> Vec<super::Found> {
    let mut found = Vec::new();
    find(&fixture.root, &mut found, None).unwrap();
    found.reverse();
    found
}
