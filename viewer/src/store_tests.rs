use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use super::{Failure, Highest, MachinePlace, Store, View};
use crate::live::identity_fixture::Fixture;

const COMPLETE_CAPTURE_BYTES_MAX: usize = 64 * 1024 * 1024;

/// Where the manifest starts in the bytes of a window's commitment file, since a registered
/// window's follows the 512 bytes of its proof.
pub(super) fn saved_manifest_start(bytes: &[u8]) -> usize {
    if bytes[..8] == *b"FDCAN002" { 512 } else { 0 }
}

/// Makes the commitment file at `marker` read as a sound manifest other than the one it held.
/// The proof binds a manifest's identity, range and losses to its own, but not its clocks.
pub(super) fn change_saved_manifest(root: &std::path::Path, marker: &std::path::Path) {
    let original = persistence::read_committed(root, marker).unwrap();
    let mut bytes = fs::read(marker).unwrap();
    assert_eq!(&bytes[..8], b"FDCAN002");
    // The manifest's identities follow its magic and two words. Eight words of window, range and
    // losses come next, and then a word saying it has a wall clock, and its first bound.
    let wall_ns_max = saved_manifest_start(&bytes)
        + b"FDSEAL01".len()
        + 2 * size_of::<u64>()
        + 3 * size_of::<collector::ring::Identity>()
        + 10 * size_of::<u64>();
    let wall_ns = u64::from_le_bytes(bytes[wall_ns_max..wall_ns_max + 8].try_into().unwrap());
    bytes[wall_ns_max..wall_ns_max + 8].copy_from_slice(&(wall_ns + 1).to_le_bytes());
    fs::write(marker, bytes).unwrap();
    assert_ne!(persistence::read_committed(root, marker).unwrap(), original);
}

#[test]
fn a_sealed_sample_refusal_preserves_machine_observations_and_valid_input() {
    // Goal: presentation capacity cannot erase a valid measured predecessor.
    // Method: read a sealed A/B/C minute where B exceeds Sample's bound, then check C directly.
    let mut fixture = Fixture::new_mode(true, 2_000, None);
    publish_named_processes(&mut fixture, 0, &[b"small"], 1);
    publish_named_processes(&mut fixture, 1, &[&vec![b'x'; 1_000]], 2_000);
    publish_named_processes(&mut fixture, 2, &[b"small"], 1);
    let refused =
        super::Missing::Refused(persistence::Error::Bound("live App sample bytes").to_string());
    fixture.seal();

    let actual = sealed_payload_view(&fixture);

    assert_eq!(
        actual
            .seconds
            .iter()
            .map(|second| second.publication)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(actual.left_out, None);
    assert_eq!(actual.apps[1].processes.as_ref().unwrap_err(), &refused);
    assert_eq!(
        actual.apps[2].processes.as_ref().unwrap().previous,
        actual.apps[1]
            .observation
            .map(|observation| observation.stamp)
    );
    assert_eq!(actual.apps[2].elapsed_ns, Some(1_000_000_000));
    assert_eq!(actual.apps[1].observation.unwrap().stamp.publication, 2);
}

#[test]
fn both_adapters_preserve_the_exact_observation_when_apps_exceed_the_bound() {
    // Goal: an App-count refusal belongs to its original publication, including before ingestion.
    // Method: construct the refused second from the ring sample, then compare sealed-only output.
    let mut fixture = Fixture::new_mode(true, 2_049, None);
    expand_program_dictionary(&mut fixture);
    let names: Vec<_> = (0..2_049).map(|index| format!("process-{index}")).collect();
    let names: Vec<_> = names.iter().map(String::as_bytes).collect();
    publish_named_processes(&mut fixture, 0, &names, 2_049);
    let mut ring = super::ring::Ring::new(fixture.root.clone());
    ring.follow().unwrap();
    let identity = fixture.writer.identity().unwrap();
    ring.read(|_, _, apps| {
        let super::apps::TickApps::Loaded(second) = apps else {
            panic!("the store's read loads each tick's Apps");
        };
        let observation = second.observation.unwrap();
        assert_eq!(second.missing, Some(super::Missing::TooMany));
        assert_eq!(observation.stamp.run, identity.run.0);
        assert_eq!(observation.stamp.publication, 1);
        true
    })
    .unwrap();
    let store = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let expected = view_where(&store, |view| view.seconds.len() == 1);
    fixture.seal();

    let actual = sealed_payload_view(&fixture);

    assert_eq!(actual.seconds, expected.seconds);
    assert_saved_app_readings(&actual, &expected);
    assert_eq!(
        actual.apps[0].processes.as_ref().unwrap_err(),
        &super::Missing::TooMany
    );
    assert_eq!(actual.apps[0].observation.unwrap().stamp.publication, 1);
}

pub(super) fn expand_program_dictionary(fixture: &mut Fixture) {
    expand_program_dictionary_to(fixture, 2_050);
}

/// Moves `fixture` to a writer whose program dictionary holds `entries` programs.
pub(super) fn expand_program_dictionary_to(fixture: &mut Fixture, entries: u64) {
    use collector::recording::{RegisteredRun, Registry};
    use collector::ring::{DictionaryCapacity, Place, RingReader, Writer};
    let reader = RingReader::open_generation(fixture.writer.name()).unwrap();
    let identity = fixture.writer.identity().unwrap();
    let writer = Writer::create_with_identity(
        &Place {
            lock_path: fixture.root.join("many-names.lock"),
            name_prefix: format!("/fdmany{}", std::process::id()),
        },
        reader.shape(),
        DictionaryCapacity {
            entries,
            arena_bytes: 128 * 1024,
        },
        &identity,
        0,
    )
    .unwrap();
    Registry {
        runs: vec![RegisteredRun {
            identity,
            ring_name: writer.name().to_owned(),
            collector_pid: 0,
        }],
        evictions: 0,
    }
    .write(&fixture.root)
    .unwrap();
    collector::ring::unlink_generation(fixture.writer.name()).unwrap();
    fixture.writer = writer;
}

fn sealed_payload_view(fixture: &Fixture) -> Arc<View> {
    let budget = Arc::new(super::ByteBudget::new(256 * 1024 * 1024));
    let mut held = super::Held::without_recording_with_payload(Arc::clone(&budget));
    let operation = Arc::new(crate::cancellation::Cancellation::default())
        .operation(0)
        .unwrap();
    held.left_out =
        super::recording::load_payload(&fixture.root, &budget, &operation, |run, second, apps| {
            assert!(held.take(run, second, apps));
        })
        .unwrap()
        .left_out;
    let mailbox = super::Mailbox::new();
    held.publish(&mailbox);
    mailbox.take().unwrap()
}

fn assert_saved_app_readings(saved: &View, live: &View) {
    use super::native::Origin;
    assert_eq!(saved.apps.len(), live.apps.len());
    assert!(saved.apps.len() <= super::SECONDS_MAX);
    for (saved, live) in saved.apps.seconds().zip(live.apps.seconds()) {
        assert_eq!(
            saved.origin(),
            Origin::Saved(persistence::Losses::default())
        );
        assert_eq!(live.origin(), Origin::Live(persistence::Losses::default()));
        assert_app_facts_equal(saved, live);
    }
}

/// Asserts `actual` and `expected` hold the same readings, wherever each came from, and read the
/// same Apps, whether their blocks hold them plain or packed.
pub(super) fn assert_app_facts_equal(actual: super::Second<'_>, expected: super::Second<'_>) {
    let mut actual_cursor = super::AppsCursor::default();
    let mut expected_cursor = super::AppsCursor::default();
    assert_eq!(actual_cursor.apps(actual), expected_cursor.apps(expected));

    let (actual, expected) = (actual.stored(), expected.stored());
    assert_eq!(actual.processes, expected.processes);
    assert_eq!(actual.missing, expected.missing);
    assert_eq!(actual.observation, expected.observation);
    assert_eq!(actual.consecutive, expected.consecutive);
    assert_eq!(actual.elapsed_ns, expected.elapsed_ns);
    assert_eq!(actual.membership_complete, expected.membership_complete);
    assert_eq!(actual.ungrouped_members, expected.ungrouped_members);
    assert_eq!(
        actual.live_ungrouped_members,
        expected.live_ungrouped_members
    );
    assert_eq!(actual.usage_refused, expected.usage_refused);
    assert_eq!(actual.usage_gone, expected.usage_gone);
    assert_eq!(actual.totals, expected.totals);
}

#[test]
fn both_adapters_keep_distinct_nonzero_read_and_write_intervals() {
    // Goal: neither payload copier substitutes reads for writes or cumulative counters for deltas.
    // Method: publish unequal increments above 2^53 and assert each process and App value directly.
    let mut fixture = Fixture::new();
    let mut usage = collector::processes::Usage {
        awake_ns_at_start: 0,
        user_ns: 0,
        system_ns: 0,
        energy_nj: 0,
        instructions: 0,
        super_instructions: 0,
        cycles: 0,
        idle_wakeups: 0,
        interrupt_wakeups: 0,
        pageins: 0,
        resident_bytes: 11,
        footprint_bytes: 12,
        disk_read_bytes: 9_007_199_254_740_993,
        disk_written_bytes: 9_007_199_254_741_993,
    };
    fixture.publish_with_usage(100, &usage);
    usage.disk_read_bytes += 17;
    usage.disk_written_bytes += 43;
    fixture.publish_with_usage(100, &usage);
    let store = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let ring = view_where(&store, |view| view.seconds.len() == 2);
    fixture.seal();

    let sealed = sealed_payload_view(&fixture);

    assert_directional_payload(&ring);
    assert_directional_payload(&sealed);
}

fn assert_directional_payload(view: &View) {
    let payload = view.apps[1].processes.as_ref().unwrap();
    let index = payload.iter().position(|process| process.pid == 7).unwrap();
    let process = &payload[index];
    assert_eq!(process.disk_read_bytes(), crate::apps::Amount::Known(17));
    assert_eq!(process.disk_written_bytes(), crate::apps::Amount::Known(43));
    let app = payload.app(usize::try_from(payload.app_index(index).unwrap()).unwrap());
    assert_eq!(
        app.disk_read_bytes,
        crate::live_app_response::Measure {
            known: 17,
            measured_members: 1,
            unavailable_members: 0,
            overflowed: false,
        }
    );
    assert_eq!(
        app.disk_written_bytes,
        crate::live_app_response::Measure {
            known: 43,
            measured_members: 1,
            unavailable_members: 0,
            overflowed: false,
        }
    );
}

pub(super) fn publish_named_processes(
    fixture: &mut Fixture,
    tick: u64,
    names: &[&[u8]],
    count: i32,
) {
    use collector::ring::{
        IdentityObservation, IdentityPublication, ObservationTimes, ProcessCreation,
        ProcessIdentity, Readings, UsageAvailability,
    };
    let programs = publish_named_processes_programs(fixture, names);
    let processes: Vec<_> = (1..=count)
        .map(|pid| IdentityObservation {
            pid,
            usage: UsageAvailability::Refused,
            identity: ProcessIdentity::Measured {
                creation: ProcessCreation {
                    unique_id: u64::try_from(pid).unwrap(),
                    pid_version: 1,
                },
                program: programs[usize::try_from(pid - 1).unwrap() % programs.len()],
            },
        })
        .collect();
    let memory = collector::machine::Memory::default();
    fixture
        .writer
        .publish_with_identity(
            &Readings {
                run_tick: tick,
                cpus: &[],
                memory: &memory,
                interfaces: &[],
                ioreport: None,
                smc: None,
                processes: &[],
                processes_refused: u32::try_from(count).unwrap(),
                processes_gone: 0,
                coalitions: &[],
                events: &[],
                dropped: collector::ring::Dropped::default(),
            },
            Some(&ObservationTimes {
                wall_ns: 100_000_000_000,
                continuous_ns: tick * 1_000_000_000,
                awake_ns: tick * 1_000_000_000,
            }),
            &IdentityPublication {
                processes: &processes,
                events: &[],
            },
        )
        .unwrap();
}

fn publish_named_processes_programs(
    fixture: &mut Fixture,
    names: &[&[u8]],
) -> Vec<collector::ring::ProgramReference> {
    names
        .iter()
        .map(|name| {
            let mut program = None;
            fixture
                .writer
                .intern_program(
                    &collector::ring::ProgramBytes {
                        executable_name: name,
                        app_path: None,
                    },
                    &mut program,
                )
                .unwrap();
            program.unwrap()
        })
        .collect()
}

#[test]
fn a_view_identifies_the_second_publication_and_its_unattributed_process() {
    // Goal: wall seconds do not identify publications or exclude unattributed processes.
    // Method: publish two legacy ticks in one second and select the exact second sibling.
    let mut fixture = Fixture::new_mode(false, 2, None);
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(100);

    let store = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let view = view_where(&store, |view| view.seconds.len() == 2);
    let alternatives = view.alternatives(100);
    assert_eq!(alternatives.len(), 2);
    assert_eq!(alternatives[1].stamp.publication, 2);
    let selected = view.observation(&alternatives[1]).unwrap();
    let processes = selected.processes().unwrap();
    assert_eq!(processes.len(), 1);
    let process = processes.iter().next().unwrap();
    assert_eq!(process.pid(), 7);
    assert_eq!(process.app_index(), None);
    assert_eq!(selected.observation(), Some(alternatives[1]));
}

#[test]
fn sealed_payloads_match_ring_payloads_including_refused_processes() {
    // Goal: sealing preserves every typed process and App measure, including refusal.
    // Method: retain a ring View and compare its two same-second ticks with the sealed adapter.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(100);
    let ring = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let expected = view_where(&ring, |view| view.seconds.len() == 2);
    fixture.seal();

    let actual = sealed_payload_view(&fixture);

    assert_saved_app_readings(&actual, &expected);
    let processes = actual.apps[1].processes.as_ref().unwrap();
    assert_eq!(processes.len(), 2);
    assert_eq!(processes[0].pid, 1);
    assert_eq!(
        processes[0].cpu_ns(),
        crate::apps::Amount::Unavailable(crate::apps::Unavailable::Refused)
    );
}

#[test]
fn an_older_sample_keeps_its_identity_and_ranked_apps_without_a_recording() {
    // Goal: a thirty-minute-back hover uses resident machine readings and rankings together.
    // Method: advance a store directly, then inspect its sampled payload with no source reader.
    let budget = Arc::new(super::ByteBudget::new(1024 * 1024));
    let mut held = super::Held::without_recording_with_payload(Arc::clone(&budget));
    for second in 100..=1_900 {
        let reading = second_at(second);
        let mut apps = ranked_second(&reading, Some(&budget));
        assert!(held.take(&RUN, &reading, super::apps::TickApps::Loaded(&mut apps)));
    }

    let view = published(&mut held);
    let sample = view
        .sampled
        .iter()
        .find(|sample| sample.machine.wall_ns == 100_000_000_000)
        .unwrap();

    assert_eq!(
        sample.observation,
        super::take_observation(&RUN, &second_at(100))
    );
    assert_eq!(
        sample.machine.publication,
        sample.observation.stamp.publication
    );
    assert_eq!(
        sample.ranks().unwrap(),
        super::SampledRanks::from(&ranked_second(&second_at(100), None).ranks().unwrap())
    );
    let ranks = sample.ranks().unwrap();
    let entries: Vec<_> = ranks.metrics[3].entries().collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].app.bytes, b"process");
    assert_eq!(entries[0].amount, 100);
    assert_eq!(entries[0].rate, Some(100.0));
    assert_eq!(entries[0].measured_members, 1);
    assert_eq!(entries[0].unavailable_members, 0);
}

fn ranked_second(
    second: &super::MachineSecond,
    budget: Option<&Arc<super::ByteBudget>>,
) -> super::AppsSecond {
    let mut apps = super::AppsSecond::default();
    match budget {
        Some(budget) => apps.apps.replace_admitted(1, budget).unwrap(),
        None => apps.apps = super::AppRows::with_capacity(1),
    }
    apps.observation = Some(super::take_observation(&RUN, second));
    apps.missing = None;
    apps.elapsed_ns = Some(1_000_000_000);
    let measure = crate::live_app_response::Measure {
        known: second.publication,
        measured_members: 1,
        unavailable_members: 0,
        overflowed: false,
    };
    let app = crate::live_app_response::App {
        key: crate::live_app_response::Key::new(
            crate::live_app_response::KeyKind::Executable,
            b"process".to_vec(),
        )
        .unwrap(),
        display_name: String::from("process"),
        members: 1,
        live_members: 1,
        membership_complete: true,
        cpu_ns: measure,
        energy_nj: measure,
        gpu_ns: measure,
        disk_read_bytes: measure,
        disk_written_bytes: measure,
        disk_io_bytes: measure,
        resident_bytes: measure,
        footprint_bytes: measure,
    };
    let name = Arc::new(
        crate::live_app_response::RankedApp::new(
            crate::live_app_response::KeyKind::Executable,
            b"process".to_vec(),
        )
        .unwrap(),
    );
    apps.apps.push(super::AppRow::new(&app, name));
    apps
}

#[test]
fn a_missed_tick_resets_process_rates_in_both_adapters() {
    // Goal: a skipped collector tick breaks process rates even with adjacent publications.
    // Method: skip one tick, then compare ring and recorded payloads at that observation.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.skip_run_ticks(1);
    fixture.publish_with_system_rows(102);
    let ring = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let expected = view_where(&ring, |view| view.seconds.len() == 2);
    fixture.seal();

    let actual = sealed_payload_view(&fixture);

    assert_eq!(expected.apps[1].elapsed_ns, None);
    assert_saved_app_readings(&actual, &expected);
}

#[test]
fn an_exhausted_ingestion_budget_accepts_no_partial_observation() {
    // Goal: an over-budget observation never publishes partial machine or process facts.
    // Method: queue a query with no admitted bytes, pause the Store while it starts, and check
    // that it answers only that it needs a load and publishes nothing.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let budget = Arc::new(super::ByteBudget::new(0));

    let store = Store::start_with_budget(&fixture.root, Arc::clone(&budget)).unwrap();
    let handle = store.query_handle();
    handle
        .submit(super::QueryRequest {
            epoch: 0,
            source: None,
            selection: super::QuerySelection::FollowLatest,
        })
        .unwrap();
    store.set_active(false);
    let deadline = Instant::now() + Duration::from_secs(10);
    for _ in 0..1000 {
        if store.is_paused() {
            break;
        }
        assert!(Instant::now() < deadline, "budgeted Store never paused");
        thread::sleep(Duration::from_millis(10));
    }

    assert!(store.is_paused());
    assert!(handle.pending());
    assert!(matches!(
        handle.take().unwrap().outcome,
        super::QueryOutcome::NeedsLoad(super::QueryNeedsLoad::UncheckedCoverage)
    ));
    assert!(store.take().is_none());
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_recording_the_store_cannot_read_says_why_until_the_cause_clears() {
    // Goal: a Store that cannot start tells the page why and reads again once it can, rather than
    // closing every page for as long as the window stays open.
    // Method: wall off the recording's identity, ask for the newest reading, then restore it.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let identity = fixture.root.join("identity");
    let mode = fs::metadata(&identity).unwrap().permissions();
    fs::set_permissions(&identity, fs::Permissions::from_mode(0o000)).unwrap();
    let budget = Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX));
    let store = Store::start_with_budget(&fixture.root, budget).unwrap();
    let handle = store.query_handle();

    let refused = latest_reply(&handle);
    fs::set_permissions(&identity, mode).unwrap();
    let restored = ready_context(&handle);

    assert!(matches!(
        refused,
        super::QueryOutcome::Unavailable(super::QueryUnavailable::SourceFailure(
            Failure::Recording(ErrorKind::PermissionDenied)
        ))
    ));
    assert_eq!(
        restored.source.recording,
        fixture.writer.identity().unwrap().recording
    );
}

/// Two saved minutes and a run that goes on past them, with `minute` of them damaged, under a
/// Store that follows the newest second.
fn damaged_minute_store(minute: u64) -> (Fixture, Store, super::QueryHandle) {
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.seal_minute(0);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(160);
    fixture.seal_minute(1);
    fixture.skip_run_ticks(59);
    for second in 220..228 {
        fixture.publish_with_system_rows(second);
    }
    empty_ticks_file(&fixture, minute);
    let budget = Arc::new(super::ByteBudget::new(256 * 1024 * 1024));
    let store = Store::start_with_budget(&fixture.root, budget).unwrap();
    let handle = store.query_handle();

    (fixture, store, handle)
}

#[test]
fn a_damaged_saved_minute_costs_only_its_own_seconds() {
    // Goal: a saved minute that reads badly leaves every other second and the live Mac to show.
    // Method: damage the older of two saved minutes, start the Store and follow the newest.
    let (_fixture, _store, handle) = damaged_minute_store(0);

    let context = ready_context(&handle);

    assert_eq!(context.selected_second(), 227);
    assert!(context.retains_second(160));
    assert!(!context.retains_second(100));
}

#[test]
fn a_damaged_newest_saved_minute_leaves_the_live_mac_to_show() {
    // Goal: with no saved reading to begin the ring from, the page still follows the live Mac,
    // since the Store already says it left a minute out.
    // Method: damage the newer of two saved minutes, start the Store and follow the newest.
    let (_fixture, _store, handle) = damaged_minute_store(1);

    let context = ready_context(&handle);

    assert_eq!(context.selected_second(), 227);
    assert!(context.retains_second(100));
    assert!(!context.retains_second(160));
}

#[test]
fn a_store_shown_again_over_a_damaged_minute_reads_no_saved_minute() {
    // Goal: a minute the Store left out costs no read of the hour each time the window shows.
    // Method: damage the older of two saved minutes, start the Store, hide it, take the saved
    // minutes offline, publish a second, then show it.
    let (mut fixture, store, _handle) = damaged_minute_store(0);
    let started = view_where(&store, |view| {
        view.left_out.is_some() && view.seconds.last().unwrap().wall_ns == 227_000_000_000
    });
    let left_out = started.left_out;
    drop(started);
    store.set_active(false);
    super::activity_tests::wait_until_paused(&store);
    fs::rename(fixture.root.join("data"), fixture.root.join("offline_data")).unwrap();
    fixture.publish_with_system_rows(228);

    store.set_active(true);
    let resumed = view_where(&store, |view| {
        view.seconds.last().unwrap().wall_ns == 228_000_000_000
    });

    assert_eq!(left_out, Some(Failure::Refused));
    assert_eq!(resumed.left_out, left_out);
    assert_eq!(resumed.failure, None);
    assert_eq!(resumed.seconds.first().unwrap().wall_ns, 160_000_000_000);
}

/// Two saved minutes and twenty seconds after them, which lap the fixture's eight-slot ring, so a
/// Store's ring cannot follow on from the newest saved minute, with `damaged` of them damaged.
fn lapped_ring_store(damaged: Option<u64>) -> (Fixture, Store, super::QueryHandle) {
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.seal_minute(0);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(160);
    fixture.seal_minute(1);
    fixture.skip_run_ticks(59);
    for second in 220..240 {
        fixture.publish_with_system_rows(second);
    }
    if let Some(minute) = damaged {
        empty_ticks_file(&fixture, minute);
    }
    let budget = Arc::new(super::ByteBudget::new(256 * 1024 * 1024));
    let store = Store::start_with_budget(&fixture.root, budget).unwrap();
    until_caught_up(&store);
    let handle = store.query_handle();

    (fixture, store, handle)
}

/// A store over two saved minutes of one run, the first of them damaged, and a newer run that laps
/// its ring before it seals a minute.
fn next_run_lapped_store() -> (Fixture, Fixture, Store, super::QueryHandle) {
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.seal_minute(0);
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(160);
    fixture.seal_minute(1);
    empty_ticks_file(&fixture, 0);
    let mut next = Fixture::new_mode(false, 2, Some(&fixture));
    for second in 1000..1020 {
        next.publish_with_system_rows(second);
    }
    let budget = Arc::new(super::ByteBudget::new(256 * 1024 * 1024));
    let store = Store::start_with_budget(&fixture.root, budget).unwrap();
    until_caught_up(&store);
    let handle = store.query_handle();

    (fixture, next, store, handle)
}

#[test]
fn a_ring_that_lost_seconds_after_the_newest_saved_minute_answers_no_page() {
    // Goal: a Store whose ring lost seconds the saved minutes do not hold answers no page over
    // them, so the page reads the saved minutes. Method: lap the ring before the Store starts.
    let (_fixture, _store, handle) = lapped_ring_store(None);

    let reply = latest_reply(&handle);

    assert!(
        matches!(reply, super::QueryOutcome::NeedsLoad(_)),
        "{reply:?}"
    );
}

#[test]
fn a_damaged_older_minute_does_not_excuse_a_ring_that_lost_seconds() {
    // Goal: a damaged minute older than the newest saved one leaves the ring to prove it follows
    // on from the newest, so the Store answers no page over seconds its ring lost.
    // Method: damage the older of two saved minutes and lap the ring before the Store starts.
    let (_fixture, _store, handle) = lapped_ring_store(Some(0));

    let reply = latest_reply(&handle);

    assert!(
        matches!(reply, super::QueryOutcome::NeedsLoad(_)),
        "{reply:?}"
    );
}

#[test]
fn a_damaged_minute_of_an_earlier_run_does_not_excuse_a_new_runs_ring_that_lost_seconds() {
    // Goal: a run that has sealed no minute has only its ring to prove it holds every reading, so
    // a damaged minute of an earlier run leaves the Store answering no page over seconds the ring
    // lost. Method: damage the earlier run's first minute and lap the newer run's ring before the
    // Store starts.
    let (_fixture, _next, _store, handle) = next_run_lapped_store();

    let reply = latest_reply(&handle);

    assert!(
        matches!(reply, super::QueryOutcome::NeedsLoad(_)),
        "{reply:?}"
    );
}

#[test]
fn a_second_of_a_damaged_saved_minute_is_left_to_the_saved_minutes() {
    // Goal: the Store answers no second it left out, so the saved minutes say why it is unreadable.
    // Method: ask for a second of the damaged minute once the Store follows the newest.
    let (_fixture, _store, handle) = damaged_minute_store(0);
    ready_context(&handle);

    handle
        .submit(super::QueryRequest {
            epoch: 0,
            source: None,
            selection: super::QuerySelection::Second {
                second: 100,
                alternative: 0,
            },
        })
        .unwrap();
    let reply = next_reply(&handle);

    assert!(matches!(
        reply,
        super::QueryOutcome::Unavailable(super::QueryUnavailable::NoObservation)
    ));
}

#[test]
fn a_store_started_where_no_recording_exists_rests_between_its_attempts() {
    // Goal: a Store on a Mac whose collector never made the recording looks for it once a wait
    // rather than spinning a core. Method: start a Store on a root that does not exist, let a
    // second pass, then the turns its startup took against the one a wait allows over the time
    // that passed, with room for twice as many, since a loaded machine only stretches the waits.
    let root = std::env::temp_dir().join(format!("flightdeck-no-recording-{}", std::process::id()));
    assert!(!root.exists());
    let started = Instant::now();
    let store = Store::start_with_budget(
        &root,
        Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX)),
    )
    .unwrap();

    thread::sleep(Duration::from_secs(1));

    assert_rests_between_turns(&store, started, super::WAIT);
}

#[test]
fn a_store_started_on_another_recordings_runs_rests_between_its_attempts() {
    // Goal: a Store whose recording's register names runs of another recording, which no later
    // attempt clears, looks again once a wait rather than spinning a core. Method: a recording
    // whose identity file is then replaced by another identity, a Store started on it, a second,
    // then the turns its startup took against the one a wait allows, with room for twice as many.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let mut foreign = collector::recording::read_identity(&fixture.root).unwrap();
    foreign.0[0] ^= 1;
    fs::write(
        fixture.root.join("identity"),
        format!("{}\n", collector::recording::identity_text(foreign)),
    )
    .unwrap();
    let started = Instant::now();
    let store = Store::start_with_budget(
        &fixture.root,
        Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX)),
    )
    .unwrap();

    thread::sleep(Duration::from_secs(1));

    assert_rests_between_turns(&store, started, super::WAIT);
}

#[test]
fn a_store_started_on_another_recordings_runs_starts_once_its_identity_is_written_back() {
    // Goal: a Store that waits between its looks at a register naming another recording's runs
    // still looks, so it starts once the recording reads well again. Method: replace a
    // recording's identity with another, start a Store, ask for the newest reading, wait three
    // waits, write the identity back, then the recording the Store's first ready context reads.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let identity = fixture.root.join("identity");
    let own = fs::read(&identity).unwrap();
    let mut foreign = collector::recording::read_identity(&fixture.root).unwrap();
    foreign.0[0] ^= 1;
    fs::write(
        &identity,
        format!("{}\n", collector::recording::identity_text(foreign)),
    )
    .unwrap();
    let budget = Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX));
    let store = Store::start_with_budget(&fixture.root, budget).unwrap();
    let handle = store.query_handle();
    handle.submit(latest_request()).unwrap();
    thread::sleep(3 * super::WAIT);
    let while_foreign = handle.take();

    // A rename puts the whole identity in place at once, so the Store never reads it half written,
    // under the private mode the Store requires of it.
    let written = fixture.root.join("identity.written");
    fs::write(&written, own).unwrap();
    fs::set_permissions(&written, fs::metadata(&identity).unwrap().permissions()).unwrap();
    fs::rename(&written, &identity).unwrap();
    let restored = ready_context(&handle);

    assert!(while_foreign.is_none());
    assert_eq!(
        restored.source.recording,
        fixture.writer.identity().unwrap().recording
    );
}

#[test]
fn a_store_started_on_a_recording_it_cannot_read_rests_between_its_attempts() {
    // Goal: a Store that cannot read its recording's identity reads it again once a retry wait
    // rather than spinning a core. Method: wall off a recording's identity, start a Store, let
    // two seconds pass, then the turns its startup took against the one a retry wait allows,
    // with room for twice as many, and restore the identity.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let identity = fixture.root.join("identity");
    let mode = fs::metadata(&identity).unwrap().permissions();
    fs::set_permissions(&identity, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(fs::read(&identity).is_err());
    let started = Instant::now();
    let store = Store::start_with_budget(
        &fixture.root,
        Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX)),
    )
    .unwrap();

    thread::sleep(Duration::from_secs(2));

    assert_rests_between_turns(&store, started, super::STARTUP_RETRY_WAIT);
    fs::set_permissions(&identity, mode).unwrap();
}

/// Asserts that `store`, started at `started`, took no more than twice the turns of its startup
/// that one `wait` between them allows over the time since, and two more for the turns at either
/// end, and never restarted, since no turn went through.
fn assert_rests_between_turns(store: &Store, started: Instant, wait: Duration) {
    let turns = store.startup_turns();
    let elapsed_ms = started.elapsed().as_millis();
    let allowed = 2 * elapsed_ms / wait.as_millis() + 2;
    assert!(
        u128::from(turns) <= allowed,
        "{turns} turns in {elapsed_ms} ms"
    );
    assert!(turns >= 2, "{turns} turns in {elapsed_ms} ms");
    assert_eq!(store.startup_restarts(), 0);
}

#[test]
fn a_startup_whose_recording_changed_after_it_took_some_in_lets_go_of_it() {
    // Goal: a startup that took part of the recording in and then finds the recording changed
    // lets go of all it took in, once, rather than go on from it. Method: a Store whose budget
    // leaves a megabyte of room, so its startup takes the catalog in and waits for room, hidden
    // there, given another identity and the room, and shown, then its restarts and the bytes
    // it holds, which fall back to none, as before it took anything in, and that it still looks.
    // Each look holds the startup's own state while it lists the recording, so the bytes reach
    // none between looks.
    let mut fixture = Fixture::new();
    for minute in 0..6 {
        fixture.publish_with_system_rows(100 + minute * 60);
        fixture.seal_minute(minute);
        fixture.skip_run_ticks(59);
    }
    let total = 256 * 1024 * 1024;
    let budget = Arc::new(super::ByteBudget::new(total));
    let kept = budget.reserve(total - 1024 * 1024).unwrap();
    let store = Store::start_with_budget(&fixture.root, Arc::clone(&budget)).unwrap();
    wait_for("the startup to take something in", || {
        budget.used() > kept.bytes()
    });
    store.set_active(false);
    super::activity_tests::wait_until_paused(&store);
    let mut foreign = collector::recording::read_identity(&fixture.root).unwrap();
    foreign.0[0] ^= 1;
    fs::write(
        fixture.root.join("identity"),
        format!("{}\n", collector::recording::identity_text(foreign)),
    )
    .unwrap();
    drop(kept);

    store.set_active(true);

    wait_for("the startup to restart", || store.startup_restarts() > 0);
    let turns = store.startup_turns();
    thread::sleep(3 * super::WAIT);
    assert_eq!(store.startup_restarts(), 1);
    wait_for("the store to hold nothing between its looks", || {
        budget.used() == 0
    });
    // A startup still looking for its recording, rather than a thread that ended and let go.
    assert!(store.startup_turns() > turns);
}

/// Waits until `condition` holds, failing the test with `what` if it does not within ten seconds.
fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    for _ in 0..1_000 {
        if condition() {
            return;
        }
        assert!(Instant::now() < deadline, "waited too long for {what}");
        thread::sleep(Duration::from_millis(10));
    }
    panic!("waited too long for {what}");
}

#[test]
fn a_recording_not_yet_made_holds_a_query_with_no_failure() {
    // Goal: the first launch opens the window before the collector makes the recording, which is
    // no failure of the recording, so the page waits for its readings.
    // Method: ask while the recording's directory is away, then bring it back and take the reply.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let away = fixture.root.with_extension("away");
    fs::rename(&fixture.root, &away).unwrap();
    let budget = Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX));
    let store = Store::start_with_budget(&fixture.root, budget).unwrap();
    let handle = store.query_handle();
    handle.submit(latest_request()).unwrap();
    thread::sleep(3 * super::WAIT);
    let while_away = handle.take();

    fs::rename(&away, &fixture.root).unwrap();
    let reply = next_reply(&handle);

    assert!(while_away.is_none());
    assert!(!matches!(reply, super::QueryOutcome::Unavailable(_)));
}

fn latest_request() -> super::QueryRequest {
    super::QueryRequest {
        epoch: 0,
        source: None,
        selection: super::QuerySelection::FollowLatest,
    }
}

#[test]
fn a_query_that_comes_with_a_new_reading_is_answered_from_it() {
    // Goal: a page opened as a reading arrives shows at once, rather than being told the Store has
    // not caught up and asking again a poll later.
    // Method: ask the Store right after each of many publications, which reaches it while the
    // ring holds a reading it has not taken, and count the answers that tell the page to wait.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let store = Store::start_with_budget(
        &fixture.root,
        Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX)),
    )
    .unwrap();
    let handle = store.query_handle();
    ready_context(&handle);
    until_caught_up(&store);

    let told_to_wait = (0_u64..7)
        .filter(|index| {
            fixture.publish_with_system_rows(101 + index);
            matches!(latest_reply(&handle), super::QueryOutcome::NeedsLoad(_))
        })
        .count();

    assert_eq!(told_to_wait, 0);
}

#[test]
fn a_woken_store_answers_without_waiting_out_its_wait_on_the_ring() {
    // Goal: a page that shows nothing until the Store answers is not kept waiting by the Store's
    // wait on a ring that publishes nothing.
    // Method: ask soon after each answer, which finds the Store in that wait, and take the quickest
    // answer. A wait that lasts costs every one of them most of `WAIT`, however fast the machine,
    // and one quick answer shows it ended, however busy the machine is for the others.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let store = Store::start_with_budget(
        &fixture.root,
        Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX)),
    )
    .unwrap();
    let handle = store.query_handle();
    ready_context(&handle);

    let quickest = (0..10)
        .map(|_attempt| {
            thread::sleep(Duration::from_millis(10));
            let started = Instant::now();
            handle.submit(latest_request()).unwrap();
            handle.wake_store();
            next_reply(&handle);
            started.elapsed()
        })
        .min()
        .unwrap();

    assert!(quickest < super::WAIT / 2);
}

#[test]
fn a_parked_store_answers_a_page() {
    // Goal: a recording that goes on past a closed window still answers a window that opens.
    // Method: park the Store, as the last window's close does, and ask it.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let store = Store::start_with_budget(
        &fixture.root,
        Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX)),
    )
    .unwrap();
    let handle = store.query_handle();
    ready_context(&handle);
    store.set_active(false);
    super::activity_tests::wait_until_paused(&store);

    let reply = latest_reply(&handle);

    assert!(matches!(reply, super::QueryOutcome::Ready(_)));
}

#[test]
fn a_store_whose_every_reading_lies_in_a_damaged_minute_says_so() {
    // Goal: a Store left with no second because its one saved minute reads badly says that, where
    // it would otherwise say nothing was ever recorded.
    // Method: damage the only minute of a recording whose next run has published nothing, and ask.
    let mut first = Fixture::new();
    first.publish_with_system_rows(100);
    first.seal_minute(0);
    empty_ticks_file(&first, 0);
    let next = Fixture::new_mode(false, 2, Some(&first));
    let budget = Arc::new(super::ByteBudget::new(256 * 1024 * 1024));
    let store = Store::start_with_budget(&next.root, budget).unwrap();
    let handle = store.query_handle();

    let outcome = reply_past_the_load(&handle);

    assert!(matches!(
        outcome,
        super::QueryOutcome::Unavailable(super::QueryUnavailable::SourceFailure(Failure::Refused))
    ));
}

/// The first answer past those that say the Store still loads, failing after ten seconds.
fn reply_past_the_load(handle: &super::QueryHandle) -> super::QueryOutcome {
    let deadline = Instant::now() + Duration::from_secs(10);
    for _ in 0..1000 {
        let outcome = latest_reply(handle);
        if !matches!(outcome, super::QueryOutcome::NeedsLoad(_)) {
            return outcome;
        }
        assert!(Instant::now() < deadline, "the Store kept loading");
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the Store kept loading within its attempts");
}

fn latest_reply(handle: &super::QueryHandle) -> super::QueryOutcome {
    handle.submit(latest_request()).unwrap();
    next_reply(handle)
}

pub(super) fn next_reply(handle: &super::QueryHandle) -> super::QueryOutcome {
    let deadline = Instant::now() + Duration::from_secs(10);
    for _ in 0..1000 {
        if let Some(reply) = handle.take() {
            return reply.outcome;
        }
        assert!(Instant::now() < deadline, "the Store did not reply");
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the Store did not reply within its attempts");
}

/// Waits until the Store has ended its startup and holds no View it has not handed over. A query
/// it answers before then finds it behind any reading that arrives, as its startup reads none.
fn until_caught_up(store: &Store) {
    let deadline = Instant::now() + Duration::from_secs(10);
    for _ in 0..1000 {
        drop(store.take());
        if !store.pending() {
            return;
        }
        assert!(Instant::now() < deadline, "the Store did not catch up");
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the Store did not catch up within its attempts");
}

fn ready_context(handle: &super::QueryHandle) -> Arc<super::QueryContext> {
    let deadline = Instant::now() + Duration::from_secs(10);
    for _ in 0..1000 {
        if let super::QueryOutcome::Ready(context) = latest_reply(handle) {
            return context;
        }
        assert!(Instant::now() < deadline, "the Store did not read again");
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the Store did not read again within its attempts");
}

#[test]
fn a_view_retains_its_payload_and_byte_reservations_after_the_store_stops() {
    // Goal: releasing the producer cannot recycle or uncharge a retained reader's payload.
    // Method: stop the store with a View held, inspect its processes, then release the View.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);
    let budget = Arc::new(super::ByteBudget::new(COMPLETE_CAPTURE_BYTES_MAX));
    let store = Store::start_with_budget(&fixture.root, Arc::clone(&budget)).unwrap();
    let view = view_where(&store, |view| view.seconds.len() == 2);

    drop(store);

    let first = view.apps[0].processes.as_ref().unwrap();
    let second = view.apps[1].processes.as_ref().unwrap();
    let machines: usize = view
        .seconds
        .iter()
        .map(|second| second.complete().unwrap().bytes())
        .sum();
    let metadata: usize = view.apps.iter().map(|apps| apps.metadata.bytes()).sum();
    let rows: usize = view
        .apps
        .iter()
        .map(|apps| apps.apps.reserved_bytes())
        .sum();
    for (first, second) in view.apps[0].apps.iter().zip(&view.apps[1].apps) {
        assert!(Arc::ptr_eq(&first.name, &second.name));
    }
    let names: usize = view.apps[0]
        .apps
        .iter()
        .map(|app| app.name.reserved_bytes())
        .sum();
    let process_names: usize = first
        .iter()
        .filter_map(super::ProcessRow::executable_name)
        .map(super::ProcessName::reserved_bytes)
        .sum();
    let process_rows = super::startup_tests::row_bytes(&[first, second]);
    assert_eq!(
        budget.used(),
        first.bytes()
            + second.bytes()
            + machines
            + metadata
            + rows
            + names
            + process_names
            + process_rows
    );
    for (first, second) in first.iter().zip(second.iter()) {
        assert!(std::ptr::eq(
            first.executable_name().unwrap(),
            second.executable_name().unwrap()
        ));
    }
    assert_eq!(second[1].pid, 7);
    drop(view);
    assert_eq!(budget.used(), 0);
}

#[test]
fn an_exact_selection_rejects_a_sibling_with_different_clocks() {
    // Goal: publication identity cannot silently accept inconsistent recorded clocks.
    // Method: change only the selected sibling's awake clock before looking it up.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let store = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let view = view_where(&store, |view| view.seconds.len() == 1);
    let mut selected = view.alternatives(100)[0];
    selected.stamp.awake_ns = Some(99);

    assert!(view.observation(&selected).is_none());
}

#[test]
fn sealed_legacy_processes_remain_queryable_without_app_attribution() {
    // Goal: the process decoder retains rows that App parts cannot represent.
    // Method: seal two legacy ticks and compare their complete payloads with the ring.
    let mut fixture = Fixture::new_mode(false, 2, None);
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(100);
    let ring = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let expected = view_where(&ring, |view| view.seconds.len() == 2);
    fixture.seal();

    let actual = sealed_payload_view(&fixture);

    assert_saved_app_readings(&actual, &expected);
    assert_eq!(
        actual.apps[1].processes.as_ref().unwrap().app_index(0),
        None
    );
}

#[test]
fn a_sealed_minute_keeps_process_rates_from_its_predecessor_minute() {
    // Goal: a loader boundary does not discard the preceding tick's process baseline.
    // Method: seal adjacent ticks in different minutes and compare with their ring payloads.
    let mut fixture = Fixture::new();
    fixture.skip_run_ticks(59);
    fixture.publish_with_system_rows(159);
    fixture.publish_with_system_rows(160);
    let ring = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let expected = view_where(&ring, |view| view.seconds.len() == 2);
    fixture.seal_minute(0);
    fixture.seal_minute(1);

    let actual = sealed_payload_view(&fixture);

    assert_saved_app_readings(&actual, &expected);
    assert_eq!(actual.apps[1].elapsed_ns, Some(1_000_000_000));
    assert_eq!(
        actual.apps[1].processes.as_ref().unwrap().previous,
        actual.apps[0]
            .observation
            .map(|observation| observation.stamp)
    );
}

#[test]
fn a_sampled_refusal_reserves_its_owned_reason() {
    // Goal: unavailable rankings cannot allocate an uncharged error message.
    // Method: sample a refused observation whose reason is larger than its row storage.
    let reading = second_at(100);
    let mut apps = ranked_second(&reading, None);
    apps.apps.clear();
    apps.missing = Some(super::Missing::Refused("x".repeat(16_384)));
    let budget = Arc::new(super::ByteBudget::new(1024 * 1024));
    let mut sample = super::SampledSecond::empty();

    sample.take(&reading, &apps, &budget);

    assert_eq!(sample.ranks().unwrap_err(), apps.missing.as_ref().unwrap());
    assert!(budget.used() >= size_of::<super::SampledSecond>() + 16_384);
}

#[test]
fn a_sampled_refusal_charges_the_bytes_its_reason_holds() {
    // Goal: a sample charges a refused second's reason byte for byte.
    // Method: take two refused seconds whose reasons differ by 16,384 bytes into samples, each
    // on a budget of its own, and compare the bytes the two budgets charge.
    let reading = second_at(100);

    let short = refused_sample_charge(&reading, String::from("x"));
    let long = refused_sample_charge(&reading, "x".repeat(16_385));

    assert_eq!(long - short, 16_384);
}

/// The bytes a sample charges where it takes the second of `reading`, refused for `reason`.
fn refused_sample_charge(reading: &super::MachineSecond, reason: String) -> usize {
    let mut apps = ranked_second(reading, None);
    apps.apps.clear();
    apps.missing = Some(super::Missing::Refused(reason));
    let budget = Arc::new(super::ByteBudget::new(1024 * 1024));
    let mut sample = super::SampledSecond::empty();

    sample.take(reading, &apps, &budget);

    assert!(sample.ranks().is_err());
    budget.used()
}

#[test]
fn an_unread_sample_ranked_from_loaded_rankings_charges_what_taking_its_apps_charges() {
    // Goal: a launch charges a sampled second's rankings as a sample that takes the same Apps
    // charges them, names included.
    // Method: rank an unread sample from the rankings loaded of a second with a named App and of
    // one with no Apps, take the named second into another sample, each on a budget of its own,
    // and compare the charges.
    let reading = second_at(100);
    let named = ranked_second(&reading, None);
    let mut unnamed = ranked_second(&reading, None);
    unnamed.apps.clear();
    let unread = super::SampledSecond::unread(&reading, named.observation.unwrap());
    let taken_budget = Arc::new(super::ByteBudget::new(1024 * 1024));
    let mut taken = super::SampledSecond::empty();
    taken.take(&reading, &named, &taken_budget);
    let named_budget = Arc::new(super::ByteBudget::new(1024 * 1024));
    let unnamed_budget = Arc::new(super::ByteBudget::new(1024 * 1024));

    let named_sample = unread.with_ranks(&super::sampled::LoadedRanks::of(&named), &named_budget);
    let unnamed_sample =
        unread.with_ranks(&super::sampled::LoadedRanks::of(&unnamed), &unnamed_budget);

    assert!(named_sample.ranks().is_ok());
    assert!(unnamed_sample.ranks().is_ok());
    assert_eq!(named_budget.used(), taken_budget.used());
    assert!(named_budget.used() > unnamed_budget.used());
}

#[test]
fn an_unread_sample_whose_rankings_the_budget_refuses_says_so() {
    // Goal: an older second whose rankings the budget refuses says so, rather than that nothing
    // read it, and holds no bytes for them. Method: rank an unread sample from the rankings
    // loaded of a second with a named App, on a budget that has no bytes left.
    let reading = second_at(100);
    let named = ranked_second(&reading, None);
    let unread = super::SampledSecond::unread(&reading, named.observation.unwrap());
    let budget = Arc::new(super::ByteBudget::new(1024 * 1024));
    let lease = budget.reserve(budget.maximum()).unwrap();

    let sample = unread.with_ranks(&super::sampled::LoadedRanks::of(&named), &budget);

    assert_eq!(sample.ranks(), Err(&super::Missing::Budget));
    drop(lease);
    assert_eq!(budget.used(), 0);
    drop(sample);
}

#[test]
fn a_retained_older_sample_stays_immutable_after_its_tail_expires() {
    // Goal: recycling the sampled tail never changes a sample held by an older reader.
    // Method: retain just its first sample, advance past the tail, and inspect both Views.
    let budget = Arc::new(super::ByteBudget::new(4 * 1024 * 1024));
    let mut held = super::Held::without_recording_with_payload(Arc::clone(&budget));
    for second in 100..=1_900 {
        let reading = second_at(second);
        let mut apps = ranked_second(&reading, Some(&budget));
        assert!(held.take(&RUN, &reading, super::apps::TickApps::Loaded(&mut apps)));
    }
    let view = published(&mut held);
    let sample = Arc::clone(&view.sampled[0]);
    drop(view);

    for second in 1_901..=4_000 {
        let reading = second_at(second);
        let mut apps = ranked_second(&reading, Some(&budget));
        assert!(held.take(&RUN, &reading, super::apps::TickApps::Loaded(&mut apps)));
        drop(published(&mut held));
    }
    let view = published(&mut held);

    assert!(
        view.sampled
            .iter()
            .all(|sample| sample.machine.publication > 100)
    );
    assert_eq!(sample.machine.publication, 100);
    assert_eq!(
        sample.ranks().unwrap(),
        super::SampledRanks::from(&ranked_second(&second_at(100), None).ranks().unwrap())
    );
}

#[test]
fn both_adapters_keep_gone_and_refused_processes_without_app_identity() {
    // Goal: identity-only process rows survive when neither process can join an App.
    // Method: publish unavailable rows, seal them, and compare typed payloads and reasons.
    let mut fixture = Fixture::new();
    publish_unavailable_processes(&mut fixture, 0);
    publish_unavailable_processes(&mut fixture, 1);
    let ring = Store::start_with_payload(&fixture.root, COMPLETE_CAPTURE_BYTES_MAX).unwrap();
    let expected = view_where(&ring, |view| view.seconds.len() == 2);
    fixture.seal();

    let actual = sealed_payload_view(&fixture);

    assert_saved_app_readings(&actual, &expected);
    let rows = actual.apps[1].processes.as_ref().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.app_index(0), None);
    assert_eq!(rows.app_index(1), None);
    assert_eq!(
        rows[0].cpu_ns(),
        crate::apps::Amount::Unavailable(crate::apps::Unavailable::Gone)
    );
    assert_eq!(
        rows[1].cpu_ns(),
        crate::apps::Amount::Unavailable(crate::apps::Unavailable::Refused)
    );
}

fn publish_unavailable_processes(fixture: &mut Fixture, tick: u64) {
    use collector::ring::{
        IdentityObservation, IdentityPublication, IdentityUnavailable, ObservationTimes,
        ProcessCreation, ProcessIdentity, Readings, UsageAvailability,
    };
    let processes = [
        IdentityObservation {
            pid: 1,
            usage: UsageAvailability::Gone,
            identity: ProcessIdentity::Unavailable {
                creation: Some(ProcessCreation {
                    unique_id: 1,
                    pid_version: 1,
                }),
                reason: IdentityUnavailable::Gone,
            },
        },
        IdentityObservation {
            pid: 7,
            usage: UsageAvailability::Refused,
            identity: ProcessIdentity::Unavailable {
                creation: Some(ProcessCreation {
                    unique_id: 7,
                    pid_version: 7,
                }),
                reason: IdentityUnavailable::Refused,
            },
        },
    ];
    let memory = collector::machine::Memory::default();
    let readings = Readings {
        run_tick: tick,
        cpus: &[],
        memory: &memory,
        interfaces: &[],
        ioreport: None,
        smc: None,
        processes: &[],
        processes_refused: 1,
        processes_gone: 1,
        coalitions: &[],
        events: &[],
        dropped: collector::ring::Dropped::default(),
    };
    let times = ObservationTimes {
        wall_ns: 100_000_000_000,
        continuous_ns: tick * 1_000_000_000,
        awake_ns: tick * 1_000_000_000,
    };
    fixture
        .writer
        .publish_with_identity(
            &readings,
            Some(&times),
            &IdentityPublication {
                processes: &processes,
                events: &[],
            },
        )
        .unwrap();
}

/// Empties the ticks table of the fixture's sealed minute `minute`.
pub(super) fn empty_ticks_file(fixture: &Fixture, minute: u64) {
    empty_saved_file(fixture, minute, "ticks.parquet");
}

/// Empties the App parts table of `minute` of `fixture`, which the machine readings of the minute
/// leave unread, as damage only a read of the minute's Apps meets.
pub(super) fn empty_app_parts_file(fixture: &Fixture, minute: u64) {
    empty_saved_file(fixture, minute, "app_parts.parquet");
}

/// Empties the table `file_name` that `minute` of `fixture` sealed.
fn empty_saved_file(fixture: &Fixture, minute: u64, file_name: &str) {
    let marker = fixture.marker(minute);
    let manifest = persistence::read_committed(&fixture.root, &marker).unwrap();
    let path = fixture.root.join(&manifest.data_directory).join(file_name);
    assert!(path.exists());
    fs::write(path, []).unwrap();
}

/// The highest reading `series` keeps and the reading it came from, for a test whose series read
/// one.
pub(crate) fn highest_kept(series: &Highest<MachinePlace>) -> (f64, MachinePlace) {
    let highest = series.highest().unwrap();

    (highest.value, highest.place)
}

/// The first View the store hands over that `holds` accepts, failing after ten seconds.
pub(crate) fn view_where(store: &Store, holds: impl Fn(&View) -> bool) -> Arc<View> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(view) = store.take() {
            if holds(&view) {
                return view;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the store handed over no such View"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Whether `view` comes from a store whose launch has read the processes of every second the
/// View holds, as a test that hides a started store waits for, since a launch hands over its
/// first View before it reads them.
pub(crate) fn launched(view: &View) -> bool {
    view.apps
        .seconds()
        .all(|apps| !matches!(apps.processes(), Err(super::Missing::Unread)))
}

/// Waits until `store` has ended its launch and taken a turn of its own, failing after ten
/// seconds, as a test that hides a started store waits for, since a store hidden before its
/// launch ends goes on with the launch when it shows again.
pub(crate) fn wait_until_launched(store: &Store) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while store.run_turns() == 0 {
        assert!(
            Instant::now() < deadline,
            "the store did not end its launch"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// The context of `store` that follows the newest second, failing after ten seconds, as
/// `view_where` does.
pub(crate) fn followed_context(store: &Store) -> Arc<super::QueryContext> {
    let handle = store.query_handle();
    let request = super::QueryRequest {
        epoch: 0,
        source: None,
        selection: super::QuerySelection::FollowLatest,
    };
    handle.submit(request).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(reply) = handle.take() {
            match reply.outcome {
                super::QueryOutcome::Ready(context) => return context,
                super::QueryOutcome::NeedsLoad(_) => {
                    handle.submit(request).unwrap();
                }
                super::QueryOutcome::Unavailable(reason) => {
                    panic!("unavailable context: {reason:?}")
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "the store built no followed context"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_store_holds_each_ticks_second_oldest_first() {
    // Goal: the store takes in every tick the ring holds when it starts. Method: publish three
    // ticks, start a store over the recording, and read its View that holds three seconds.
    let mut fixture = Fixture::new();
    for second in 100..103 {
        fixture.publish_with_system_rows(second);
    }

    let store = Store::start(&fixture.root).unwrap();

    let view = view_where(&store, |view| view.seconds.len() == 3);
    assert_eq!(wall_seconds_of(&view.seconds), [100, 101, 102]);
}

#[test]
fn a_tick_published_later_reaches_a_view() {
    // Goal: the store follows the ring as the collector publishes. Method: start a store over
    // one tick, wait for its View, publish a second tick, and wait for a View of both.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let store = Store::start(&fixture.root).unwrap();
    view_where(&store, |view| view.seconds.len() == 1);

    fixture.publish_with_system_rows(101);

    let view = view_where(&store, |view| view.seconds.len() == 2);
    assert_eq!(wall_seconds_of(&view.seconds), [100, 101]);
}

#[test]
fn a_second_carries_the_rates_since_the_tick_before_it() {
    // Goal: the store derives each second's rates from the run's previous tick. Method:
    // publish two consecutive ticks whose CPU was busy half the time between them.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);

    let store = Store::start(&fixture.root).unwrap();

    let view = view_where(&store, |view| view.seconds.len() == 2);
    assert_eq!(view.seconds[1].cpu_percent, Some(50.0));
}

#[test]
fn a_second_ranks_its_apps_as_the_worker_ranks_them() {
    // Goal: the page draws a second's top Apps from the View, ranked by the App rule the
    // worker runs. Method: publish three ticks, then rank the newest through the worker's
    // session and through a store's View.
    let mut fixture = Fixture::new();
    for second in 100..103 {
        fixture.publish_with_system_rows(second);
    }
    let store = Store::start(&fixture.root).unwrap();
    let view = view_where(&store, |view| view.seconds.len() == 3);
    fixture.seal();
    let mut session = crate::LiveSession::open(&fixture.root).unwrap();

    session.select(102, 0).unwrap();

    assert_eq!(view.apps[2].ranks(), Ok(session.selected_ranks().unwrap()));
}

#[test]
fn seconds_in_a_row_hold_one_name_for_each_app() {
    // Goal: an App's name is held once for every second that names it, which keeps each
    // second's Apps small. Method: publish two ticks and compare the names their seconds hold.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    fixture.publish_with_system_rows(101);

    let store = Store::start(&fixture.root).unwrap();

    let view = view_where(&store, |view| view.seconds.len() == 2);
    let (first, second) = (&view.apps[0].apps, &view.apps[1].apps);
    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 2);
    assert!(Arc::ptr_eq(&first[0].name, &second[0].name));
    assert!(Arc::ptr_eq(&first[1].name, &second[1].name));
}

#[test]
fn each_view_has_a_higher_version_than_the_one_before() {
    // Goal: the main thread tells a new View from one it drew by its version, since the store
    // writes each View's buffer again. Method: take the View of one tick, publish another, and
    // compare the versions.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(100);
    let store = Store::start(&fixture.root).unwrap();
    let first = view_where(&store, |view| view.seconds.len() == 1);

    fixture.publish_with_system_rows(101);

    let second = view_where(&store, |view| view.seconds.len() == 2);
    assert!(second.version > first.version);
}

mod while_the_store_is_steady {
    use std::thread;
    use std::time::{Duration, Instant};

    use collector::ring::RingReader;

    use super::super::ring::FOLLOW_STEPS;
    use super::super::{QUIET_BEFORE_STEADY, STEADY_WAIT, WAIT};
    use super::{Fixture, Store, view_where};

    // A steady store finds a collector started again sooner than one that looks once in ten
    // steps, with room for a few steps after its long wait.
    const _: () = assert!(
        STEADY_WAIT
            .saturating_add(WAIT.saturating_mul(4))
            .as_millis()
            < WAIT.saturating_mul(2 * FOLLOW_STEPS).as_millis()
    );

    /// A store that follows the ring of `fixture` and took its publications of 100 and 101 in,
    /// with nothing pending. The step that took 101 in may have handed the packing thread work,
    /// whose answer the store takes within one short wait after it.
    fn steady(fixture: &mut Fixture) -> Store {
        fixture.publish_with_system_rows(100);
        let store = Store::start(&fixture.root).unwrap();
        view_where(&store, |view| view.seconds.len() == 1);
        fixture.publish_with_system_rows(101);
        view_where(&store, |view| view.seconds.len() == 2);
        thread::sleep(3 * WAIT);
        store
    }

    /// Waits until `store` is in its steady wait.
    fn in_steady_wait(store: &Store) {
        let deadline = Instant::now() + 2 * STEADY_WAIT;
        for _ in 0..4_000 {
            if store.steady_waiting() {
                return;
            }
            assert!(Instant::now() < deadline, "the store began no steady wait");
            thread::sleep(Duration::from_millis(1));
        }
        panic!("the store began no steady wait");
    }

    /// A second reader of the ring of `fixture`, as the persister is, past every publication,
    /// waiting on its own thread for at most `bound` and answering how long it waited, once a
    /// short wait has let it fall asleep.
    fn other_reader_waits(fixture: &Fixture, bound: Duration) -> thread::JoinHandle<Duration> {
        let name = fixture.writer.name().to_owned();
        let waiting = thread::spawn(move || {
            let mut reader = RingReader::open_generation(&name).unwrap();
            let newest = reader.publication_newest().unwrap();
            reader.seek_publication(newest + 1).unwrap();
            let started = Instant::now();
            reader.wait(bound).unwrap();
            started.elapsed()
        });
        thread::sleep(WAIT);
        waiting
    }

    #[test]
    fn a_steady_store_takes_no_step_between_publications() {
        // Goal: a store that follows a ring and has nothing pending waits for the ring's next
        // publication rather than stepping ten times a second. Method: a steady store, then the
        // turns it takes over half its long wait with no publication, no query and no hide,
        // with room for one turn where its long wait began just before.
        let mut fixture = Fixture::new();
        let store = steady(&mut fixture);
        let turns = store.run_turns();

        thread::sleep(STEADY_WAIT / 2);

        let taken = store.run_turns() - turns;
        assert!(taken <= 1, "{taken} turns");
    }

    #[test]
    fn a_stop_ends_a_steady_stores_wait_at_once() {
        // Goal: quitting does not wait out a steady store's long wait. Method: a steady store
        // takes one more publication in and begins its long wait, then the time its drop takes
        // against half the long wait.
        let mut fixture = Fixture::new();
        let store = steady(&mut fixture);
        fixture.publish_with_system_rows(102);
        view_where(&store, |view| view.seconds.len() == 3);
        in_steady_wait(&store);
        let started = Instant::now();

        drop(store);

        assert!(
            started.elapsed() < STEADY_WAIT / 2,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_plain_query_ends_a_steady_stores_wait() {
        // Goal: the first request after a quiet stretch, which no page wakes the store for, is
        // answered as soon as it is today rather than at the end of the store's long wait.
        // Method: a steady store takes one more publication in and begins its long wait, then a
        // request submitted with no wake, and the time until its answer, against half the long
        // wait.
        let mut fixture = Fixture::new();
        let store = steady(&mut fixture);
        let handle = store.query_handle();
        fixture.publish_with_system_rows(102);
        view_where(&store, |view| view.seconds.len() == 3);
        in_steady_wait(&store);
        let started = Instant::now();

        handle.submit(super::latest_request()).unwrap();

        super::next_reply(&handle);
        assert!(
            started.elapsed() < STEADY_WAIT / 2,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_collector_started_again_is_found_within_a_second_of_its_predecessor_going_quiet() {
        // Goal: a steady store whose ring goes quiet looks for a new run as soon as its long
        // wait runs out, so a collector started again is followed within about a second.
        // Method: a steady store in its long wait, then a second run registered after the first
        // with a tick, and the time until the store's View holds that tick, against the long
        // wait and a few steps, short of the two seconds the store took while it looked at most
        // once in ten steps.
        let mut first = Fixture::new();
        let store = steady(&mut first);
        in_steady_wait(&store);
        let mut second = Fixture::new_mode(false, 2, Some(&first));
        let started = Instant::now();

        second.publish_with_system_rows(102);

        view_where(&store, |view| view.seconds.len() == 3);
        assert!(
            started.elapsed() < STEADY_WAIT + 4 * WAIT,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_show_ends_a_steady_stores_wait() {
        // Goal: a window shown again before the store noticed its hide, which dropped the
        // window's View, gets a View as soon as it did with the short wait rather than at the
        // end of the long one. Method: a steady store takes one more publication in and begins
        // its long wait, then a hide and a show, and the time until it hands over a View,
        // against half the long wait.
        let mut fixture = Fixture::new();
        let store = steady(&mut fixture);
        fixture.publish_with_system_rows(102);
        view_where(&store, |view| view.seconds.len() == 3);
        in_steady_wait(&store);
        let started = Instant::now();

        store.set_active(false);
        store.set_active(true);

        view_where(&store, |view| view.seconds.len() == 3);
        assert!(
            started.elapsed() < STEADY_WAIT / 2,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn requests_to_a_store_that_is_not_steady_wake_no_other_reader() {
        // Goal: a page the worker asks about once a second wakes no other reader of the ring,
        // as before the long wait, and only the request that ends a long wait does. Method: a
        // steady store in its long wait answers a request, which ends that wait, then a second
        // reader's wait on the ring while the store answers a request a second, which keeps it
        // from waiting long, and whether the reader waited its whole bound.
        let mut fixture = Fixture::new();
        let store = steady(&mut fixture);
        let handle = store.query_handle();
        in_steady_wait(&store);
        handle.submit(super::latest_request()).unwrap();
        super::next_reply(&handle);
        let bound = QUIET_BEFORE_STEADY + QUIET_BEFORE_STEADY / 4;
        let waiting = other_reader_waits(&fixture, bound);

        for _ in 0..2 {
            thread::sleep(QUIET_BEFORE_STEADY / 2);
            handle.submit(super::latest_request()).unwrap();
            super::next_reply(&handle);
        }

        let waited = waiting.join().unwrap();
        assert!(waited >= bound, "{waited:?}");
    }

    #[test]
    fn a_hide_wakes_no_other_reader() {
        // Goal: hiding the window wakes no other reader of the ring, so a hidden steady store
        // parks at the end of its long wait. Method: a steady store in its long wait, a second
        // reader's wait on the ring past that wait, a hide, and whether the reader waited its
        // whole bound.
        let mut fixture = Fixture::new();
        let store = steady(&mut fixture);
        in_steady_wait(&store);
        let bound = 2 * STEADY_WAIT;
        let waiting = other_reader_waits(&fixture, bound);

        store.set_active(false);

        let waited = waiting.join().unwrap();
        assert!(waited >= bound, "{waited:?}");
    }

    #[test]
    fn a_stop_of_a_parked_store_wakes_no_other_reader() {
        // Goal: quitting with the window hidden wakes no other reader of the ring, as before the
        // long wait. Method: a steady store hidden until it parks, a second reader's wait on the
        // ring, the store's drop, and whether the reader waited its whole bound.
        let mut fixture = Fixture::new();
        let store = steady(&mut fixture);
        store.set_active(false);
        super::super::activity_tests::wait_until_paused(&store);
        let bound = STEADY_WAIT;
        let waiting = other_reader_waits(&fixture, bound);

        drop(store);

        let waited = waiting.join().unwrap();
        assert!(waited >= bound, "{waited:?}");
    }
}

mod which_store_is_steady {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    use super::super::{Held, QUIET_BEFORE_STEADY, Ring, Shared, run_turn_wait_steady};
    use super::Fixture;

    /// The parts of a store that follows the ring of `fixture` with nothing pending: what it
    /// holds, with no recording behind it and a packing end the test keeps, the ring's reader past
    /// its one tick, and the shared state of a store done catching up.
    fn steady_parts(fixture: &mut Fixture) -> (Held, Ring, Shared) {
        fixture.publish_with_system_rows(100);
        let mut ring = Ring::new(fixture.root.clone());
        ring.follow().unwrap();
        ring.read(|_, _, _| true).unwrap();
        let (held, shared) = steady_held_and_shared();

        (held, ring, shared)
    }

    /// What a store with nothing pending holds, having handed over a View of all of it, and the
    /// shared state of a store done catching up.
    fn steady_held_and_shared() -> (Held, Shared) {
        let mut held = Held::without_recording();
        held.unpublished = false;
        let shared = Shared::starting();
        shared.catching_up.store(false, Ordering::Release);

        (held, shared)
    }

    #[test]
    fn a_store_that_follows_a_ring_with_nothing_pending_is_steady() {
        // Goal: a store with nothing to do until its ring publishes waits long. Method: the
        // parts of such a store, and whether it is steady.
        let mut fixture = Fixture::new();
        let (held, ring, shared) = steady_parts(&mut fixture);

        assert!(run_turn_wait_steady(&held, &ring, &shared));
    }

    #[test]
    fn a_store_that_follows_no_ring_is_not_steady() {
        // Goal: a store that follows no ring yet, whose wait sleeps its whole bound, keeps the
        // short wait. Method: a steady store's parts with a ring that has not followed one.
        let mut fixture = Fixture::new();
        let (held, _, shared) = steady_parts(&mut fixture);
        let ring = Ring::new(fixture.root.clone());

        assert!(!run_turn_wait_steady(&held, &ring, &shared));
    }

    #[test]
    fn a_store_holding_a_second_it_could_not_take_is_not_steady() {
        // Goal: a store that holds a second it could not take, whose wait sleeps its whole
        // bound, keeps the short wait, so it takes that second as soon as it does today.
        // Method: a steady store's parts over a ring whose only second the store refused to
        // take.
        let mut fixture = Fixture::new();
        fixture.publish_with_system_rows(100);
        let (held, shared) = steady_held_and_shared();
        let budget = std::sync::Arc::new(super::super::ByteBudget::new(256 * 1024 * 1024));
        let operation = std::sync::Arc::new(crate::cancellation::Cancellation::default())
            .operation(0)
            .unwrap();
        let mut ring = Ring::with_budget(fixture.root.clone(), std::sync::Arc::clone(&budget));
        ring.follow().unwrap();

        let read = ring.read_prepared(&budget, &operation, None, |_, _| false);

        assert!(matches!(
            read,
            Ok(super::super::native::NativeRead::Blocked)
        ));
        assert!(!run_turn_wait_steady(&held, &ring, &shared));
    }

    #[test]
    fn a_store_holding_what_no_view_it_handed_over_shows_is_not_steady() {
        // Goal: a store that could not hand over a View of all it holds, as when the main thread
        // holds every View buffer, keeps the short wait, since nothing tells it that a buffer
        // came free. Method: a steady store's parts, holding what it has not handed over.
        let mut fixture = Fixture::new();
        let (mut held, ring, shared) = steady_parts(&mut fixture);
        held.unpublished = true;

        assert!(!run_turn_wait_steady(&held, &ring, &shared));
    }

    #[test]
    fn a_store_asked_within_two_seconds_keeps_the_short_wait() {
        // Goal: a store a page asks about once a second keeps today's short wait, and begins
        // its long wait only once no request has come for two seconds. Method: a request
        // submitted and then cancelled, so none waits, then whether the steady wait begins at
        // once and two seconds later.
        let shared = Shared::starting();
        let handle = shared.queries.handle(std::thread::current());
        handle.submit(super::latest_request()).unwrap();
        handle.cancel().unwrap();
        let asked = Instant::now();

        let at_once = shared
            .queries
            .steady_wait_begins(asked, QUIET_BEFORE_STEADY, None);
        let later = shared.queries.steady_wait_begins(
            asked + QUIET_BEFORE_STEADY,
            QUIET_BEFORE_STEADY,
            None,
        );

        assert!(!at_once);
        assert!(later);
    }

    #[test]
    fn a_store_with_a_request_waiting_keeps_the_short_wait() {
        // Goal: a store that has a request to answer never begins its long wait, so the request
        // is not left to the end of it. Method: a request submitted long after any other, and
        // whether the steady wait begins.
        let shared = Shared::starting();
        let handle = shared.queries.handle(std::thread::current());
        handle.submit(super::latest_request()).unwrap();

        let begun = shared.queries.steady_wait_begins(
            Instant::now() + 2 * QUIET_BEFORE_STEADY,
            QUIET_BEFORE_STEADY,
            None,
        );

        assert!(!begun);
    }

    #[test]
    fn a_store_catching_up_is_not_steady() {
        // Goal: a store that has not caught up since a return keeps the short wait, so its
        // catch-up ends as soon as it does today. Method: a steady store's parts, catching up.
        let mut fixture = Fixture::new();
        let (held, ring, shared) = steady_parts(&mut fixture);
        shared.catching_up.store(true, Ordering::Release);

        assert!(!run_turn_wait_steady(&held, &ring, &shared));
    }

    #[test]
    fn a_store_told_to_catch_up_is_not_steady() {
        // Goal: a store told to catch up, as a hide tells it, keeps the short wait. Method: a
        // steady store's parts, told to catch up.
        let mut fixture = Fixture::new();
        let (held, ring, shared) = steady_parts(&mut fixture);
        shared.catch_up.store(true, Ordering::Release);

        assert!(!run_turn_wait_steady(&held, &ring, &shared));
    }

    #[test]
    fn a_store_waiting_on_the_packing_thread_is_not_steady() {
        // Goal: a store with work out at the packing thread, whose answer comes by an unpark
        // that does not end a wait on the ring, keeps the short wait. Method: a steady store's
        // parts after a reset leaves its buffers to free and an exchange hands them over to a
        // packing end nothing runs.
        let mut fixture = Fixture::new();
        let (mut held, ring, shared) = steady_parts(&mut fixture);
        held.reset();

        held.apps.exchange();

        assert!(held.apps.waits_on_packing());
        assert!(!run_turn_wait_steady(&held, &ring, &shared));
    }
}

mod when_the_collector_starts_again {
    use super::super::ring::{FOLLOW_STEPS, Ring};
    use super::{Fixture, Store, view_where, wall_seconds_of};

    #[test]
    fn the_store_follows_the_new_run() {
        // Goal: a collector that starts again is followed into its new run, after the seconds
        // of the run before. Method: publish a tick of one run, register a second run after
        // it, publish a tick there, and read the View that holds both.
        let mut first = Fixture::new();
        first.publish_with_system_rows(100);
        let store = Store::start(&first.root).unwrap();
        view_where(&store, |view| view.seconds.len() == 1);
        let mut second = Fixture::new_mode(false, 2, Some(&first));

        second.publish_with_system_rows(101);

        let view = view_where(&store, |view| view.seconds.len() == 2);
        assert_eq!(wall_seconds_of(&view.seconds), [100, 101]);
    }

    #[test]
    fn the_store_looks_for_the_new_run_once_its_ring_goes_quiet() {
        // Goal: a step reads the runs registry only once in ten, and only once the ring the
        // store follows published nothing since the last look, so a new run is followed at the
        // second look after its collector's predecessor stopped, within two seconds of steps.
        // Method: follow a run through the ring adapter and take its tick, register a second run
        // with a tick, and count the steps until the adapter hands that tick over.
        let mut first = Fixture::new();
        first.publish_with_system_rows(100);
        let mut ring = Ring::new(first.root.clone());
        ring.follow().unwrap();
        ring.read(|_, _, _| true).unwrap();
        let mut second = Fixture::new_mode(false, 2, Some(&first));
        second.publish_with_system_rows(101);

        let steps = (1..=2 * FOLLOW_STEPS + 1).find(|_| {
            ring.follow().unwrap();
            let mut taken = false;
            ring.read(|_, _, _| {
                taken = true;
                true
            })
            .unwrap();
            taken
        });

        assert_eq!(steps, Some(2 * FOLLOW_STEPS));
    }

    #[test]
    fn a_ring_gone_quiet_looks_for_the_new_run_at_its_next_step() {
        // Goal: once a steady store's long wait ran out with nothing published, the step after
        // it reads the runs registry, though the ring published since the last look, so a new
        // run is followed one step after its predecessor went quiet. Method: follow a run
        // through the ring adapter and take its tick, register a second run with a tick, tell
        // the ring it went quiet, and count the steps until the adapter hands that tick over.
        let mut first = Fixture::new();
        first.publish_with_system_rows(100);
        let mut ring = Ring::new(first.root.clone());
        ring.follow().unwrap();
        ring.read(|_, _, _| true).unwrap();
        let mut second = Fixture::new_mode(false, 2, Some(&first));
        second.publish_with_system_rows(101);

        ring.look_at_registry_next();

        let steps = (1..=2 * FOLLOW_STEPS + 1).find(|_| {
            ring.follow().unwrap();
            let mut taken = false;
            ring.read(|_, _, _| {
                taken = true;
                true
            })
            .unwrap();
            taken
        });
        assert_eq!(steps, Some(1));
    }
}

mod while_the_store_follows_the_newest_run {
    use super::super::ring::{FOLLOW_STEPS, Ring};
    use super::Fixture;

    #[test]
    fn a_look_for_a_new_run_rechecks_the_recording_identity() {
        // Goal: a reconciliation cannot qualify a source whose recording identity disappeared.
        // Method: follow a run, remove its root identity, and step through the lookup cadence.
        let mut fixture = Fixture::new();
        fixture.publish_with_system_rows(100);
        let mut ring = Ring::new(fixture.root.clone());
        ring.follow().unwrap();
        std::fs::remove_file(fixture.root.join("identity")).unwrap();

        let cached: Vec<_> = (1..FOLLOW_STEPS).map(|_| ring.follow()).collect();
        let looked = ring.follow();

        assert_eq!(
            cached,
            vec![Ok(()); usize::try_from(FOLLOW_STEPS - 1).unwrap()]
        );
        assert_eq!(
            looked,
            Err(super::super::Failure::Recording(
                std::io::ErrorKind::NotFound
            ))
        );
    }

    #[test]
    fn a_ring_that_keeps_publishing_leaves_the_registry_unread() {
        // Goal: while the ring the store follows publishes, a look for a new run reads no file,
        // since a run starts only once the collector before it stops, and a look costs the
        // store about 0.1 ms. Method: follow a run, make the registry unreadable, and step
        // through three looks with a tick published before each.
        let mut fixture = Fixture::new();
        fixture.publish_with_system_rows(100);
        let mut ring = Ring::new(fixture.root.clone());
        ring.follow().unwrap();
        std::fs::write(fixture.root.join("runs"), "unreadable").unwrap();

        let mut looks = Vec::new();
        for second in 101..104 {
            fixture.publish_with_system_rows(second);
            for _ in 0..FOLLOW_STEPS {
                ring.read(|_, _, _| true).unwrap();
                looks.push(ring.follow());
            }
        }

        assert_eq!(
            looks,
            vec![Ok(()); usize::try_from(3 * FOLLOW_STEPS).unwrap()]
        );
    }

    #[test]
    fn a_failed_look_is_tried_again_while_the_ring_publishes() {
        // Goal: a look that failed is tried again at the next look even while the ring
        // publishes, so a failure the View reports clears once the registry reads again.
        // Method: follow a run, fail a look on an unreadable registry while the ring is quiet,
        // restore the registry, publish a tick, and step to the next look.
        let mut fixture = Fixture::new();
        fixture.publish_with_system_rows(100);
        let mut ring = Ring::new(fixture.root.clone());
        ring.follow().unwrap();
        ring.read(|_, _, _| true).unwrap();
        let registry = std::fs::read(fixture.root.join("runs")).unwrap();
        std::fs::write(fixture.root.join("runs"), "unreadable").unwrap();
        let failed = (0..2 * FOLLOW_STEPS).map(|_| ring.follow()).last().unwrap();
        std::fs::write(fixture.root.join("runs"), registry).unwrap();
        fixture.publish_with_system_rows(101);
        ring.read(|_, _, _| true).unwrap();

        let looked = (0..FOLLOW_STEPS).map(|_| ring.follow()).last().unwrap();

        assert!(failed.is_err());
        assert_eq!(looked, Ok(()));
    }
}

mod when_the_folder_holds_no_recording {
    use super::{Fixture, Store, view_where};

    #[test]
    fn the_store_follows_a_recording_the_collector_makes_after_it_starts() {
        // Goal: a window that opens before the collector made its recording shows the recording
        // once the collector makes it, rather than a failure. Method: move a recording out of its
        // folder, start a store over the empty path, move the recording back, and wait for its
        // readings.
        let mut fixture = Fixture::new();
        fixture.publish_with_system_rows(100);
        let aside = fixture.root.with_extension("aside");
        std::fs::rename(&fixture.root, &aside).unwrap();
        let store = Store::start(&fixture.root).unwrap();

        std::fs::rename(&aside, &fixture.root).unwrap();

        let view = view_where(&store, |view| !view.seconds.is_empty());
        assert_eq!(view.failure, None);
    }
}

mod when_the_live_span_lets_go_of_a_second {
    use super::super::{EARLIER_MAX, Held, SECONDS_MAX};
    use super::{RUN, UNREAD, published, second_at, wall_seconds_of};

    #[test]
    fn the_store_keeps_the_first_second_of_each_ten_second_stretch() {
        // Goal: a chart of the loaded hour draws one reading in every ten seconds past the live
        // span, as the older tail draws them. Method: take in 25 seconds more than the live span
        // holds, from a wall second that starts no stretch, and read the older seconds.
        let mut held = Held::without_recording();
        let first = 1_005;
        let last = first + u64::try_from(SECONDS_MAX).unwrap() + 25;

        for wall_second in first..last {
            assert!(held.take(&RUN, &second_at(wall_second), UNREAD));
        }

        let view = published(&mut held);
        assert_eq!(wall_seconds_of(&view.earlier), [1_005, 1_010, 1_020]);
    }

    #[test]
    fn the_store_lets_go_of_the_oldest_stretch_past_the_loaded_hour() {
        // Goal: the older seconds stay within their bound. Method: let the live span go of one
        // stretch more than the older seconds hold, and read the oldest of them.
        let mut held = Held::without_recording();
        let let_go = (u64::try_from(EARLIER_MAX).unwrap() + 1) * 10;
        let last = 1_000 + u64::try_from(SECONDS_MAX).unwrap() + let_go;

        for wall_second in 1_000..last {
            assert!(held.take(&RUN, &second_at(wall_second), UNREAD));
        }

        let view = published(&mut held);
        assert_eq!(view.earlier.len(), EARLIER_MAX);
        assert_eq!(wall_seconds_of(&view.earlier[..1]), [1_010]);
    }
}

mod when_a_second_reaches_the_store_twice {
    use super::super::Held;
    use super::{RUN, UNREAD, published, second_at, wall_seconds_of};
    use collector::ring::{Identity, RunIdentity};

    #[test]
    fn the_store_holds_it_once() {
        // Goal: a tick the recording sealed and the ring still holds shows once. Method: take in
        // one run's second, then that second and the one before it again.
        let mut held = Held::without_recording();
        assert!(held.take(&RUN, &second_at(101), UNREAD));

        assert!(held.take(&RUN, &second_at(100), UNREAD));
        assert!(held.take(&RUN, &second_at(101), UNREAD));

        let view = published(&mut held);
        assert_eq!(wall_seconds_of(&view.seconds), [101]);
    }

    #[test]
    fn a_second_of_the_next_run_follows_it() {
        // Goal: a collector that starts again numbers its publications afresh, so the store
        // tells its seconds from the run's before by the run. Method: take in a second of one
        // run, then a second of another run with a lower publication.
        let mut held = Held::without_recording();
        let next = RunIdentity {
            run: Identity([4, 4]),
            ..RUN
        };
        assert!(held.take(&RUN, &second_at(101), UNREAD));

        assert!(held.take(&next, &second_at(5), UNREAD));

        let view = published(&mut held);
        assert_eq!(wall_seconds_of(&view.seconds), [101, 5]);
    }
}

mod when_the_readings_break {
    use super::super::{Held, SECONDS_MAX};
    use super::{RUN, UNREAD, published, second_at};
    use collector::ring::{Identity, RunIdentity};

    #[test]
    fn a_second_that_does_not_follow_the_one_before_starts_a_segment() {
        // Goal: a chart breaks its line where the readings break. Method: take in two pairs of
        // seconds, each second of a pair following the one before it, and read their segments.
        let mut held = Held::without_recording();

        for (wall_second, follows) in [(100, false), (101, true), (102, false), (103, true)] {
            assert!(held.take(&RUN, &following(wall_second, follows), UNREAD));
        }

        assert_eq!(segments_of(&published(&mut held).seconds), [0, 0, 1, 1]);
    }

    #[test]
    fn a_second_of_another_run_starts_a_segment() {
        // Goal: a line never joins the readings of two runs. Method: take in a second of the
        // next run that follows a second of its own run, after a second of this run.
        let mut held = Held::without_recording();
        let next = RunIdentity {
            run: Identity([4, 4]),
            ..RUN
        };

        assert!(held.take(&RUN, &following(100, false), UNREAD));
        assert!(held.take(&next, &following(5, true), UNREAD));

        assert_eq!(segments_of(&published(&mut held).seconds), [0, 1]);
    }

    #[test]
    fn an_older_second_keeps_the_segment_its_readings_had() {
        // Goal: the older seconds, one in ten, break their line where the readings between them
        // broke. Method: break the readings at a second the older seconds leave out, let the
        // live span go of three stretches, and read the older seconds' segments.
        let mut held = Held::without_recording();
        let last = 1_030 + u64::try_from(SECONDS_MAX).unwrap();

        for wall_second in 1_000..last {
            assert!(held.take(&RUN, &following(wall_second, wall_second != 1_015), UNREAD));
        }

        assert_eq!(segments_of(&published(&mut held).earlier), [0, 0, 1]);
    }

    fn following(wall_second: u64, follows: bool) -> super::super::MachineSecond {
        super::super::MachineSecond {
            elapsed_ns: follows.then_some(1),
            ..second_at(wall_second)
        }
    }

    fn segments_of(seconds: &[std::sync::Arc<super::super::MachineSecond>]) -> Vec<u64> {
        seconds.iter().map(|second| second.segment).collect()
    }
}

mod when_the_app_rule_refuses_a_tick {
    use super::super::apps::TickApps;
    use super::super::{Held, MachineSecond};
    use super::{RUN, published, second_at};
    use crate::apps::Stamp;
    use crate::live_app_response::Observation;

    #[test]
    fn its_second_holds_the_tick_it_holds_no_apps_of() {
        // Goal: a chart places a second whose Apps the App rule refused, and breaks its line
        // around it, as the worker's App histories do. Method: take in a refused tick and read
        // the tick its second names.
        let mut held = Held::without_recording();
        let second = MachineSecond {
            continuous_ns: Some(7_000_000_000),
            awake_ns: Some(6_000_000_000),
            ..second_at(100)
        };

        assert!(held.take(&RUN, &second, TickApps::Refused("too many members")));

        let tick = Observation {
            recording: [1, 1],
            stamp: Stamp {
                boot: [3, 3],
                run: [2, 2],
                publication: 100,
                continuous_ns: Some(7_000_000_000),
                awake_ns: Some(6_000_000_000),
            },
            run_tick: 100,
            wall_ns: Some(100_000_000_000),
        };
        assert_eq!(published(&mut held).apps[0].observation, Some(tick));
    }
}

mod when_a_tick_is_missed {
    use super::super::{Held, MachineSecond};
    use super::{RUN, UNREAD, published, second_at};

    #[test]
    fn the_app_charts_break_their_line_after_it() {
        // Goal: an App chart breaks its line where the worker's App histories break it, before
        // a second whose tick is not the one after the tick before it. Method: take in seconds
        // 100, 101 and 103, each with the clocks the rule compares, and read which follow.
        let mut held = Held::without_recording();

        for wall_second in [100, 101, 103] {
            assert!(held.take(&RUN, &clocked(wall_second), UNREAD));
        }

        let view = published(&mut held);
        let consecutive: Vec<bool> = view.apps.iter().map(|second| second.consecutive).collect();
        assert_eq!(consecutive, [false, true, false]);
    }

    /// The second at `wall_second`, its continuous and awake clocks that many seconds in.
    fn clocked(wall_second: u64) -> MachineSecond {
        MachineSecond {
            continuous_ns: Some(wall_second * 1_000_000_000),
            awake_ns: Some(wall_second * 1_000_000_000),
            ..second_at(wall_second)
        }
    }
}

/// What a second the tests take in directly holds of its Apps.
const UNREAD: super::apps::TickApps<'static> =
    super::apps::TickApps::Missing(&super::Missing::Unread);

/// A run of a recording, as the tests that take seconds in directly name it.
const RUN: collector::ring::RunIdentity = collector::ring::RunIdentity {
    recording: collector::ring::Identity([1, 1]),
    run: collector::ring::Identity([2, 2]),
    boot: collector::ring::Identity([3, 3]),
};

/// The second at whole wall second `wall_second`, which is also its publication.
fn second_at(wall_second: u64) -> super::MachineSecond {
    super::MachineSecond {
        publication: wall_second,
        run_tick: wall_second,
        wall_ns: wall_second * 1_000_000_000,
        ..super::MachineSecond::default()
    }
}

/// The View `held` hands over next.
fn published(held: &mut super::Held) -> Arc<View> {
    let mailbox = super::Mailbox::new();
    held.publish(&mailbox);
    mailbox.take().unwrap()
}

/// The whole wall-clock second of each of `seconds`.
fn wall_seconds_of(seconds: &[Arc<super::MachineSecond>]) -> Vec<u64> {
    seconds
        .iter()
        .map(|second| second.wall_ns / 1_000_000_000)
        .collect()
}

mod when_the_recording_holds_sealed_minutes {

    use super::{
        Failure, Fixture, Store, View, drawn, empty_ticks_file, held_through, view_where,
        wall_seconds_of,
    };
    use crate::store::MachineSecond;

    #[test]
    fn the_store_holds_the_sealed_seconds_the_ring_no_longer_holds() {
        // Goal: a window that opens draws the hour before the ring's newest ticks. Method: seal
        // a minute of three ticks, publish the next minute's ticks until the ring holds none of
        // the sealed ones, and start a store.
        let mut fixture = Fixture::new();
        for second in 100..103 {
            fixture.publish_with_system_rows(second);
        }
        fixture.seal_minute(0);
        fixture.skip_run_ticks(57);
        for second in 160..168 {
            fixture.publish_with_system_rows(second);
        }

        let store = Store::start(&fixture.root).unwrap();

        let view = view_where(&store, |view| held_through(view, 167));
        let mut expected = vec![100, 101, 102];
        expected.extend(160..168);
        assert_eq!(wall_seconds_of(&view.seconds), expected);
    }

    #[test]
    fn a_store_built_from_the_recording_holds_what_one_built_from_the_ring_holds() {
        // Goal: the ring and the recording hand the store the same seconds, the rates of a
        // sealed minute's first second included. Method: follow two minutes' ticks with a store
        // over the ring, seal both, publish until the ring holds neither, start a second store,
        // and compare the seconds the two hold.
        let mut fixture = Fixture::new();
        fixture.skip_run_ticks(57);
        let from_ring = Store::start(&fixture.root).unwrap();
        for second in 157..162 {
            fixture.publish_with_system_rows(second);
            view_where(&from_ring, |view| held_through(view, second));
        }
        fixture.seal_minute(0);
        fixture.seal_minute(1);
        fixture.skip_run_ticks(58);
        for second in 240..248 {
            fixture.publish_with_system_rows(second);
        }

        let from_recording = Store::start(&fixture.root).unwrap();

        let expected = view_where(&from_ring, |view| held_through(view, 247));
        let view = view_where(&from_recording, |view| held_through(view, 247));
        assert_eq!(seconds_of(&view), seconds_of(&expected));
        assert_eq!(view.seconds[3].cpu_percent, Some(50.0));
    }

    #[test]
    fn a_store_built_from_the_recording_holds_the_apps_one_built_from_the_ring_holds() {
        // Goal: a sealed second holds the Apps its tick gave a store that read it from the ring,
        // so the page draws the same Apps whichever way the store took the second in. Method:
        // follow two minutes' ticks with a store over the ring, seal both with their Apps,
        // publish until the ring holds only the newest sealed tick, as the collector's two-minute
        // ring holds ticks it sealed, start a second store, and compare the Apps the two hold.
        let mut fixture = Fixture::new();
        fixture.skip_run_ticks(57);
        let from_ring = Store::start(&fixture.root).unwrap();
        for second in 157..162 {
            fixture.publish_with_system_rows(second);
            view_where(&from_ring, |view| held_through(view, second));
        }
        let derive = persistence::sealed_apps::SealedApps::default();
        fixture.seal_minute_derived(0, &derive);
        fixture.seal_minute_derived(1, &derive);
        fixture.skip_run_ticks(58);
        for second in 240..247 {
            fixture.publish_with_system_rows(second);
        }

        let from_recording = Store::start(&fixture.root).unwrap();

        let expected = view_where(&from_ring, |view| held_through(view, 246));
        let view = view_where(&from_recording, |view| held_through(view, 246));
        assert_eq!(drawn(&view.apps), drawn(&expected.apps));
        assert_eq!(view.apps[3].missing, None);
    }

    #[test]
    fn a_minute_older_than_the_loaded_hour_is_left_out() {
        // Goal: the store reads the hour a chart reaches back and nothing before it. Method: seal
        // a minute, seal another more than the hour and its lead-in later, publish until the
        // ring holds neither, and start a store.
        let mut fixture = Fixture::new();
        fixture.publish_with_system_rows(100);
        fixture.seal_minute(0);
        fixture.skip_run_ticks(59);
        fixture.publish_with_system_rows(3_800);
        fixture.seal_minute(1);
        fixture.skip_run_ticks(59);
        for second in 3_900..3_908 {
            fixture.publish_with_system_rows(second);
        }

        let store = Store::start(&fixture.root).unwrap();

        let view = view_where(&store, |view| held_through(view, 3_907));
        let mut expected = vec![3_800];
        expected.extend(3_900..3_908);
        assert_eq!(wall_seconds_of(&view.seconds), expected);
    }

    #[test]
    fn a_minute_that_does_not_verify_leaves_a_gap_the_view_reports() {
        // Goal: a sealed minute whose files changed is held as missing, never as readings.
        // Method: seal two minutes, empty one file of the first, publish until the ring holds
        // neither, and start a store.
        let mut fixture = Fixture::new();
        fixture.publish_with_system_rows(100);
        fixture.seal_minute(0);
        fixture.skip_run_ticks(59);
        fixture.publish_with_system_rows(160);
        fixture.seal_minute(1);
        fixture.skip_run_ticks(59);
        for second in 220..228 {
            fixture.publish_with_system_rows(second);
        }
        empty_ticks_file(&fixture, 0);

        let store = Store::start(&fixture.root).unwrap();

        let view = view_where(&store, |view| held_through(view, 227));
        let mut expected = vec![160];
        expected.extend(220..228);
        assert_eq!(wall_seconds_of(&view.seconds), expected);
        assert_eq!(view.left_out, Some(Failure::Refused));
    }

    #[test]
    fn each_loader_decodes_about_an_even_share_of_the_hour() {
        // Goal: the minutes whose App parts a launch reads do not fall on one of its loaders,
        // since the read ends once the slowest loader is done. Method: split 44 minutes costing
        // one each and 18 costing three among the launch's loaders, and compare each of the two
        // batches' cost with an even share of 49.
        let mut costs = vec![1; 44];
        costs.extend([3; 18]);

        let batches = crate::store::recording::load_batches_split_among(
            &costs,
            crate::store::recording::staged::PARTS_LOADERS_MAX,
        );

        assert_eq!(batches.len(), 2);
        let minutes: Vec<usize> = batches.iter().flat_map(Clone::clone).collect();
        assert_eq!(minutes, (0..62).collect::<Vec<_>>());
        for batch in batches {
            assert!(costs[batch].iter().sum::<usize>() < 49 + 3);
        }
    }

    fn seconds_of(view: &View) -> Vec<MachineSecond> {
        view.seconds
            .iter()
            .map(|second| (**second).clone())
            .collect()
    }
}

/// The Apps each of Overview's App charts draws on a line of its own over the newest
/// `CHARTED_SECONDS` wall seconds of `view`, the seconds the worker chooses its own over.
pub(super) fn charted_cohorts(view: &View) -> super::Cohorts {
    let newest = view.seconds.last().unwrap();
    let last = newest.wall_ns / 1_000_000_000;
    let window = super::WallSeconds {
        first: last.saturating_sub(crate::session::CHARTED_SECONDS - 1),
        last,
    };
    let mut cohorts = super::Cohorts::with_room();

    super::Leaders::new().choose(&view.readings(), window, &mut cohorts);
    cohorts
}

mod when_the_seconds_hold_more_apps_than_a_chart_draws {
    use std::sync::Arc;

    use collector::processes::Usage;
    use serde_json::Value;

    use super::super::{
        Attribution, AttributionReading, COHORT_MAX, Cohorts, OtherReading, Resident,
        ResidentOther, View,
    };
    use super::{Fixture, Store, charted_cohorts, view_where};
    use crate::live::app_process_groups_history_tests::named;
    use crate::live_app_response::{Measure, RankedApp};
    use crate::{AppAttributionMetric, LiveSession};

    const APPS: [&[u8]; 10] = [
        b"/A.app", b"/B.app", b"/C.app", b"/D.app", b"/E.app", b"/F.app", b"/G.app", b"/H.app",
        b"/I.app", b"/J.app",
    ];

    /// The thousands of bytes each of `APPS` reads in each second, E and F the same.
    const DISK_THOUSANDS: [u64; 10] = [5, 3, 9, 1, 7, 7, 2, 8, 4, 6];

    /// The kibibytes each of `APPS` holds resident at each second, C and G the same.
    const RESIDENT_KIBIBYTES: [u64; 10] = [4, 9, 6, 2, 8, 1, 6, 3, 7, 5];

    /// The CPU time A uses in its second second on top of its own step, which makes it the App
    /// that used the most CPU over the seconds only while the chart draws that second.
    const BURST_NS: u64 = 40_000;

    /// The Apps each App chart draws on a line of its own, by name, the most first.
    #[derive(Debug, PartialEq)]
    struct Chosen {
        cpu: Vec<String>,
        power: Vec<String>,
        disk: Vec<String>,
        resident: Vec<String>,
    }

    /// What each App chart shows at each second it draws, oldest first.
    #[derive(Debug, PartialEq)]
    struct Shown {
        cpu: Vec<Attribution>,
        power: Vec<Attribution>,
        disk: Vec<Attribution>,
        resident: Vec<Resident>,
    }

    #[test]
    fn the_leaders_of_the_views_charted_seconds_are_the_apps_the_worker_chooses() {
        // Goal: the leaders chosen over the newest seconds of the store's View the charts draw
        // are the Apps the worker chooses for each of Overview's App charts, the eight that used
        // the most of each resource over those seconds, or held the most resident memory on
        // average over them, ties going to the App first in key order. Method: ten Apps over
        // five seconds, the first using the most CPU only in its second second, two of them
        // reading the same bytes and two holding the same memory, followed second by second by
        // the worker and by a store, and the Apps each chart draws compared.
        let (_fixture, session, view) = followed(rows, 5);

        let worker = chosen_by_worker(&session);

        assert_eq!(
            worker,
            Chosen {
                cpu: names_of(["A", "J", "I", "H", "G", "F", "E", "D"]),
                power: names_of(["A", "B", "C", "D", "E", "F", "G", "H"]),
                disk: names_of(["C", "H", "E", "F", "J", "A", "I", "B"]),
                resident: names_of(["B", "E", "I", "C", "G", "J", "A", "H"]),
            }
        );
        assert_eq!(chosen_by_store(&charted_cohorts(&view)), worker);
    }

    #[test]
    fn each_second_shows_the_readings_the_worker_shows_on_each_chart() {
        // Goal: each second of Overview's App charts drawn from the store shows what the
        // worker's App histories show there, each chosen App's rate and measure, or its
        // resident memory, and the other Apps added up. Method: the ten Apps over five
        // seconds, followed by the worker and by a store, and each second of each chart
        // compared.
        let (_fixture, session, view) = followed(rows, 5);

        let shown = shown_by_store(&view);

        assert_eq!(shown, shown_by_worker(&session));
    }

    #[test]
    fn a_chart_ranks_its_apps_over_only_the_seconds_it_draws() {
        // Goal: an App that used the most only in seconds older than the charts draw no longer
        // leads them, as it no longer leads the worker's. Method: A uses five seconds of CPU in
        // the second second and none after, and holds the most memory until then, B a little
        // CPU every second and the same memory throughout, and the newest seconds come sixteen
        // minutes later, so the seconds A led lie before those the charts draw.
        let mut fixture = named::dense_with_system();
        named::publish(&mut fixture, 1, &burst_rows(1));
        let store = Store::start(&fixture.root).unwrap();
        let mut view = view_where(&store, |view| view.seconds.len() == 1);

        for publication in [2, 962, 963] {
            named::publish(&mut fixture, publication, &burst_rows(publication));
            view = view_where(&store, |view| {
                super::held_through(view, 1_000 + publication)
            });
        }
        fixture.seal();
        let mut session = LiveSession::open(&fixture.root).unwrap();
        session.select(1_963, 0).unwrap();
        let cpu = chosen_by_worker_of(&session, AppAttributionMetric::Cpu);
        let resident = chosen_by_worker_of_resident(&session);

        assert_eq!(cpu, ["/B.app", "/A.app"]);
        let cohorts = charted_cohorts(&view);
        assert_eq!(chosen_by_store_of(&cohorts.cpu), cpu);
        assert_eq!(resident, ["/B.app", "/A.app"]);
        assert_eq!(chosen_by_store_of(&cohorts.resident), resident);
    }

    mod when_a_chart_draws_every_app {
        use super::{burst_rows, followed, shown_by_store, shown_by_worker};

        #[test]
        fn the_other_apps_show_what_the_worker_shows() {
            // Goal: a chart that draws every App of a second on a line of its own shows the
            // other Apps as the worker shows them, unknown at a second the ring holds, since
            // the live App rule never finds such a second's members complete. Method: A and B
            // over three seconds, which every chart draws, followed by the worker and by a
            // store, and each second compared.
            let (_fixture, session, view) = followed(burst_rows, 3);

            let shown = shown_by_store(&view);

            assert_eq!(shown, shown_by_worker(&session));
        }
    }

    mod when_an_app_holds_no_memory_at_a_second {
        use super::{exit_rows, followed, shown_by_store, shown_by_worker};

        #[test]
        fn the_charts_leave_it_out_as_the_worker_does() {
            // Goal: an App whose processes all exited before a tick holds no resident memory
            // there, so the chart of resident memory neither draws it there nor counts it among
            // the other Apps, as the worker's does. Method: A and B over three seconds, C at the
            // first two, its one process exited at the second, and D at the third only, its one
            // process exited, followed by the worker and by a store, and each second of each
            // chart compared.
            let (_fixture, session, view) = followed(exit_rows, 3);

            let shown = shown_by_store(&view);

            assert_eq!(shown, shown_by_worker(&session));
        }
    }

    mod when_the_clock_is_set_back {
        use super::super::{Store, held_through, view_where};
        use super::{burst_rows, charted_cohorts, chosen_by_store_of, named};

        #[test]
        fn the_charts_rank_their_apps_over_the_seconds_since() {
            // Goal: seconds the clock was set back past sit before the newest seconds in the
            // span but after them in time, so the charts rank their Apps over the seconds after
            // the clock went back. Method: A uses five seconds of CPU in the second second and
            // B a little every second, then a third second whose clock reads two minutes
            // earlier.
            let mut fixture = named::dense_with_system();
            let store = Store::start(&fixture.root).unwrap();
            for publication in 1..=2 {
                named::publish(&mut fixture, publication, &burst_rows(publication));
                view_where(&store, |view| held_through(view, 1_000 + publication));
            }

            named::publish_at(
                &mut fixture,
                3,
                &burst_rows(3),
                &collector::ring::ObservationTimes {
                    wall_ns: 880_000_000_000,
                    continuous_ns: 3_000_000_000,
                    awake_ns: 3_000_000_000,
                },
            );

            let view = view_where(&store, |view| held_through(view, 880));
            assert_eq!(
                chosen_by_store_of(&charted_cohorts(&view).cpu),
                ["/B.app", "/A.app"]
            );
        }
    }

    /// A recording of the Apps `rows_at` names at each publication from the first to `last`,
    /// followed second by second by a worker that selects the newest and by a store, with the
    /// store's View of them.
    fn followed(
        rows_at: fn(u64) -> Vec<named::Named<'static>>,
        last: u64,
    ) -> (Fixture, LiveSession, Arc<View>) {
        let mut fixture = named::dense_with_system();
        named::publish(&mut fixture, 1, &rows_at(1));
        let store = Store::start(&fixture.root).unwrap();
        let mut view = view_where(&store, |view| view.seconds.len() == 1);

        for publication in 2..=last {
            named::publish(&mut fixture, publication, &rows_at(publication));
            let count = usize::try_from(publication).unwrap();
            view = view_where(&store, |view| view.seconds.len() == count);
        }
        fixture.seal();
        let mut session = LiveSession::open(&fixture.root).unwrap();
        session.select(1_000 + last, 0).unwrap();

        (fixture, session, view)
    }

    /// A and B at `publication`, A having used five seconds of CPU at the second second and
    /// none since, and B a microsecond each second. A holds eight kibibytes resident up to the
    /// second second and one since, and B two throughout.
    fn burst_rows(publication: u64) -> Vec<named::Named<'static>> {
        let burst_ns = match publication {
            2.. => 5_000_000_000,
            _ => 0,
        };
        let resident_kibibytes = match publication {
            ..=2 => 8,
            _ => 1,
        };
        let a = Usage {
            resident_bytes: resident_kibibytes * 1_024,
            ..usage_of(burst_ns)
        };
        let b = Usage {
            resident_bytes: 2 * 1_024,
            ..usage_of(1_000 * publication)
        };

        vec![
            named::member(10, b"worker", b"/A.app", a),
            named::member(11, b"worker", b"/B.app", b),
        ]
    }

    /// A and B at `publication` as `burst_rows` has them, C at the first second and at the
    /// second, whose one process exited before the second's tick, and D at the third only, its
    /// one process exited too. A tick of the fixture's ring holds one exit.
    fn exit_rows(publication: u64) -> Vec<named::Named<'static>> {
        let mut rows = burst_rows(publication);
        if publication <= 2 {
            let mut row = named::member(12, b"worker", b"/C.app", usage_of(2_000 * publication));
            row.exited = publication == 2;
            rows.push(row);
        }
        if publication == 3 {
            let mut row = named::member(13, b"worker", b"/D.app", usage_of(3_000));
            row.exited = true;
            rows.push(row);
        }

        rows
    }

    /// Each of `APPS` at `publication`.
    fn rows(publication: u64) -> Vec<named::Named<'static>> {
        APPS.iter()
            .enumerate()
            .map(|(index, app)| {
                let pid = 10 + i32::try_from(index).unwrap();
                named::member(pid, b"worker", app, usage(index, publication))
            })
            .collect()
    }

    /// What App `index` of `APPS` has used by `publication`, a step of each resource a second.
    fn usage(index: usize, publication: u64) -> Usage {
        let place = u64::try_from(index).unwrap();
        let burst_ns = match (index, publication) {
            (0, 2..) => BURST_NS,
            _ => 0,
        };

        Usage {
            energy_nj: (10 - place) * 1_000 * publication,
            disk_read_bytes: DISK_THOUSANDS[index] * 1_000 * publication,
            resident_bytes: RESIDENT_KIBIBYTES[index] * 1_024,
            ..usage_of((place + 1) * 1_000 * publication + burst_ns)
        }
    }

    /// What a process has used by a second where it has used `user_ns` of CPU and nothing else
    /// a chart draws.
    fn usage_of(user_ns: u64) -> Usage {
        Usage {
            awake_ns_at_start: 0,
            user_ns,
            system_ns: 0,
            energy_nj: 0,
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
        }
    }

    fn names_of(letters: [&str; 8]) -> Vec<String> {
        letters
            .iter()
            .map(|letter| format!("/{letter}.app"))
            .collect()
    }

    fn chosen_by_worker(session: &LiveSession) -> Chosen {
        Chosen {
            cpu: chosen_by_worker_of(session, AppAttributionMetric::Cpu),
            power: chosen_by_worker_of(session, AppAttributionMetric::Power),
            disk: chosen_by_worker_of(session, AppAttributionMetric::Disk),
            resident: chosen_by_worker_of_resident(session),
        }
    }

    fn chosen_by_worker_of(session: &LiveSession, metric: AppAttributionMetric) -> Vec<String> {
        chosen_by_worker_cohort(&session.app_attribution_history(metric).unwrap())
    }

    fn chosen_by_worker_of_resident(session: &LiveSession) -> Vec<String> {
        chosen_by_worker_cohort(&session.app_resident_history().unwrap())
    }

    fn chosen_by_worker_cohort(response: &Value) -> Vec<String> {
        response["cohort"]
            .as_array()
            .unwrap()
            .iter()
            .map(|app| app["key"]["display"].as_str().unwrap().to_owned())
            .collect()
    }

    fn chosen_by_store(cohorts: &Cohorts) -> Chosen {
        Chosen {
            cpu: chosen_by_store_of(&cohorts.cpu),
            power: chosen_by_store_of(&cohorts.power),
            disk: chosen_by_store_of(&cohorts.disk),
            resident: chosen_by_store_of(&cohorts.resident),
        }
    }

    fn chosen_by_store_of(cohort: &[Arc<RankedApp>]) -> Vec<String> {
        cohort
            .iter()
            .map(|app| String::from_utf8(app.bytes.clone()).unwrap())
            .collect()
    }

    fn shown_by_store(view: &View) -> Shown {
        Shown {
            cpu: shown_by_store_of(view, AppAttributionMetric::Cpu),
            power: shown_by_store_of(view, AppAttributionMetric::Power),
            disk: shown_by_store_of(view, AppAttributionMetric::Disk),
            resident: shown_by_store_of_resident(view),
        }
    }

    fn shown_by_store_of(view: &View, metric: AppAttributionMetric) -> Vec<Attribution> {
        let cohorts = charted_cohorts(view);
        let cohort = cohorts.of(metric);
        let drawn = view.apps.seconds_from(view.apps.len() - cohorts.seconds);

        drawn
            .map(|second| second.attribution(metric, cohort))
            .collect()
    }

    fn shown_by_store_of_resident(view: &View) -> Vec<Resident> {
        let cohorts = charted_cohorts(view);
        let drawn = view.apps.seconds_from(view.apps.len() - cohorts.seconds);

        drawn
            .map(|second| second.resident(&cohorts.resident))
            .collect()
    }

    fn shown_by_worker(session: &LiveSession) -> Shown {
        Shown {
            cpu: shown_by_worker_of(session, AppAttributionMetric::Cpu),
            power: shown_by_worker_of(session, AppAttributionMetric::Power),
            disk: shown_by_worker_of(session, AppAttributionMetric::Disk),
            resident: shown_by_worker_of_resident(session),
        }
    }

    fn shown_by_worker_of(session: &LiveSession, metric: AppAttributionMetric) -> Vec<Attribution> {
        let response = session.app_attribution_history(metric).unwrap();
        response["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|point| attribution_of(point, metric))
            .collect()
    }

    fn shown_by_worker_of_resident(session: &LiveSession) -> Vec<Resident> {
        let response = session.app_resident_history().unwrap();
        response["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(resident_of)
            .collect()
    }

    /// What the worker's `point` shows on the chart of resident memory by App.
    fn resident_of(point: &Value) -> Resident {
        let mut resident = Resident {
            apps: [None; COHORT_MAX],
            other: None,
        };
        let apps = point["apps"].as_array().unwrap();
        for (measure, app) in resident.apps.iter_mut().zip(apps) {
            *measure = (!app.is_null()).then(|| measure_of(app));
        }
        let other = &point["other"];
        resident.other = (!other.is_null()).then(|| ResidentOther {
            app_count: u32::try_from(other["app_count"].as_u64().unwrap()).unwrap(),
            resident: (!other["resident_bytes"].is_null())
                .then(|| measure_of(&other["resident_bytes"])),
        });

        resident
    }

    /// What the worker's `point` shows on the chart of `metric`.
    fn attribution_of(point: &Value, metric: AppAttributionMetric) -> Attribution {
        let mut attribution = Attribution {
            apps: [None; COHORT_MAX],
            other: None,
        };
        let apps = point["apps"].as_array().unwrap();
        for (reading, app) in attribution.apps.iter_mut().zip(apps) {
            *reading = reading_of(app, metric);
        }
        attribution.other = reading_of(&point["other"], metric).map(|reading| OtherReading {
            app_count: u32::try_from(point["other"]["app_count"].as_u64().unwrap()).unwrap(),
            reading,
        });

        attribution
    }

    /// The reading the worker's `value` shows on the chart of `metric`, `None` where it is null.
    fn reading_of(value: &Value, metric: AppAttributionMetric) -> Option<AttributionReading> {
        if value.is_null() {
            return None;
        }

        let measure = &value[metric.amount()];
        Some(AttributionReading {
            rate: value[metric.rate_name()].as_f64(),
            measure: (!measure.is_null()).then(|| measure_of(measure)),
            membership_complete: value["membership_complete"].as_bool().unwrap(),
        })
    }

    fn measure_of(value: &Value) -> Measure {
        let count = |name: &str| u32::try_from(value[name].as_u64().unwrap()).unwrap();

        Measure {
            known: value["known"].as_u64().unwrap(),
            measured_members: count("measured_members"),
            unavailable_members: count("unavailable_members"),
            overflowed: value["overflowed"].as_bool().unwrap(),
        }
    }
}

/// What a page draws of one second's Apps.
type Drawn<'second> = (
    &'second super::AppRows,
    &'second super::Totals,
    &'second Option<super::Missing>,
    &'second Option<crate::live_app_response::Observation>,
    Option<u64>,
);

/// What a page draws of each of `apps`, which leaves out where the store took the second from.
fn drawn(apps: &super::AppsSpan) -> Vec<Drawn<'_>> {
    apps.iter()
        .map(|second| {
            (
                &second.apps,
                &second.totals,
                &second.missing,
                &second.observation,
                second.elapsed_ns,
            )
        })
        .collect()
}

/// Whether the newest second `view` holds is at whole wall second `wall_second`.
fn held_through(view: &View, wall_second: u64) -> bool {
    view.seconds
        .last()
        .is_some_and(|second| second.wall_ns / 1_000_000_000 == wall_second)
}

#[test]
fn a_retained_view_stops_no_ingestion_past_the_spare_slots() {
    // Goal: a View held as long as the user likes, as a hold does, leaves the store taking
    // seconds and the View as it was, even once the View and the span hold every App buffer.
    // Method: pin a full span, take as many seconds as there are spare App buffers, check that
    // none is free, take one more, and compare the buffer count, the span's seconds and the
    // View's.
    let mut held = super::Held::without_recording();
    let full = u64::try_from(super::SECONDS_MAX).unwrap();
    for second in 1..=full {
        assert!(
            held.take(&RUN, &second_at(second), UNREAD),
            "second {second}"
        );
    }
    let reader = published(&mut held);
    let spare = u64::try_from(held.apps.buffer_count() - super::SECONDS_MAX).unwrap();
    let last = full + spare;
    for second in full + 1..=last {
        assert!(
            held.take(&RUN, &second_at(second), UNREAD),
            "second {second}"
        );
    }
    assert_eq!(held.apps.free_count(), 0);
    let count = held.apps.buffer_count();

    let accepted = held.take(&RUN, &second_at(last + 1), UNREAD);

    assert!(accepted);
    assert_eq!(held.apps.buffer_count(), count);
    assert_eq!(held.span.newest().unwrap().publication, last + 1);
    let publication = |second: super::Second<'_>| second.observation().unwrap().stamp.publication;
    let span = held.apps.span();
    assert_eq!(
        span.seconds().next().map(publication),
        Some(last + 2 - full)
    );
    assert_eq!(span.newest().map(publication), Some(last + 1));
    assert_eq!(reader.seconds.last().unwrap().publication, full);
    assert_eq!(reader.apps.len(), super::SECONDS_MAX);
    assert_eq!(reader.apps.seconds().next().map(publication), Some(1));
    assert_eq!(reader.apps.newest().map(publication), Some(full));
}

#[test]
fn a_reload_finishes_while_a_view_holds_every_buffer() {
    // Goal: a new run reloads the hour while the window holds the View of the old one, since the
    // window takes no other until the reload publishes one. Method: pin a full span, reset as a
    // reload does, and take a whole span again.
    let mut held = super::Held::without_recording();
    let full = u64::try_from(super::SECONDS_MAX).unwrap();
    for second in 1..=full {
        assert!(held.take(&RUN, &second_at(second), UNREAD));
    }
    let reader = published(&mut held);

    held.reset();
    for second in full + 1..=2 * full {
        assert!(held.take(&RUN, &second_at(second), UNREAD));
    }

    assert_eq!(held.span.len(), super::SECONDS_MAX);
    assert_eq!(reader.seconds.last().unwrap().publication, full);
}

/// Frees from `lease` what leaves `budget` with `bytes` free.
pub(crate) fn free(lease: &mut super::ByteReservation, budget: &super::ByteBudget, bytes: usize) {
    let free = budget.maximum() - budget.used();
    lease.shrink_to(lease.bytes() - (bytes - free));
}
