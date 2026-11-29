use super::forged_source::{ForgedWord, WritableSource};
use super::*;
use crate::allocation_tests::{Observation as Allocations, observe};
use crate::resources::ByteBudget;
use collector::ring::{ObservationTimes, Place, Readings, Writer};
use std::io::Read;
use std::sync::Arc;

mod terminal_tests;

#[test]
fn waits_for_malformed_current_payload_then_refuses_it_when_complete() {
    // Goal: open timing does not certify payload, and staging refuses that same payload.
    // Method: corrupt a real current publication, wait, finish without publishing, then drain.
    let mut source = Scenario::new();
    source.publish(0);
    source.corrupt_payload(1);

    assert!(matches!(source.pass().unwrap(), Progress::Waiting));
    source.ring.0.finish();
    assert_invalid_payload(source.pass());

    assert!(
        source
            .store
            .saved_newest(&source.registered.identity)
            .unwrap()
            .is_none()
    );
    assert_eq!(source.state.losses, Losses::default());
}

#[test]
fn refuses_malformed_boundary_before_sealing_the_earlier_minute() {
    // Goal: full lookahead validation still protects a minute's commit.
    // Method: make the first next-minute publication malformed after a valid earlier reading.
    let mut source = Scenario::new();
    source.publish(0);
    source.publish(60);
    source.corrupt_payload(2);

    assert_invalid_payload(source.pass());

    assert!(
        source
            .store
            .saved_newest(&source.registered.identity)
            .unwrap()
            .is_none()
    );
}

#[test]
fn seals_a_valid_prefix_before_a_later_malformed_newest_payload() {
    // Goal: a valid boundary permits the earlier prefix without committing malformed payload.
    // Method: follow a valid next-minute boundary by a malformed publication in that minute.
    let mut source = Scenario::new();
    source.publish(0);
    source.publish(60);
    source.publish(61);
    source.corrupt_payload(3);

    assert!(matches!(source.pass().unwrap(), Progress::Sealed));

    let saved = source
        .store
        .saved_newest(&source.registered.identity)
        .unwrap()
        .unwrap();
    assert_eq!(saved.identity.window, 0);
    assert_eq!((saved.publication_first, saved.publication_end), (1, 2));
    source.ring.0.finish();
    assert_invalid_payload(source.pass());
    assert!(
        source
            .store
            .saved(&WindowIdentity {
                run: source.registered.identity,
                window: 1,
            })
            .unwrap()
            .is_none()
    );
}

#[test]
fn skips_malformed_old_payload_when_its_minute_is_already_committed() {
    // Goal: committed progress remains authoritative after payload validation moves later.
    // Method: seal, corrupt the saved reading, restart the worker and drain the valid successor.
    let mut source = Scenario::new();
    source.publish(0);
    source.publish(60);
    assert!(matches!(source.pass().unwrap(), Progress::Sealed));
    source.corrupt_payload(1);
    source.state = RunState::default();

    assert!(matches!(source.pass().unwrap(), Progress::Waiting));

    assert_eq!(source.state.next_publication, 2);
    source.ring.0.finish();
    assert!(matches!(source.pass().unwrap(), Progress::Sealed));
    assert_eq!(
        source
            .store
            .saved_newest(&source.registered.identity)
            .unwrap()
            .unwrap()
            .identity
            .window,
        1
    );
}

#[test]
fn counts_an_overwritten_unread_malformed_publication_as_loss() {
    // Goal: overwritten malformed data is disclosed as loss, never claimed as validated data.
    // Method: corrupt publication one, overwrite it in a four-slot ring, finish and drain.
    let mut source = Scenario::new();
    source.publish(0);
    source.corrupt_payload(1);
    source.publish(1);
    source.publish(2);
    source.publish(3);
    source.publish(4);
    source.state.loaded = true;
    source.state.next_publication = 1;
    source.ring.0.finish();

    assert!(matches!(source.pass().unwrap(), Progress::Sealed));

    let saved = source
        .store
        .saved_newest(&source.registered.identity)
        .unwrap()
        .unwrap();
    assert_eq!((saved.publication_first, saved.publication_end), (2, 6));
    assert_eq!(saved.losses.publications, 1);
    assert_eq!(saved.losses.events, 0);
}

macro_rules! terminal_newest_bypass {
    ($name:ident, $finish:expr, $pid_zero:expr, $retired:expr) => {
        #[test]
        fn $name() {
            // Goal: a known terminal source recovers a valid prefix without reading its newest.
            // Method: corrupt only a later sequence beyond a valid next-minute boundary.
            let mut source = Scenario::new();
            source.publish(0);
            source.publish(60);
            source.publish(61);
            source.change_slot_word(3, 0, 0);
            if $finish {
                source.ring.0.finish();
            }
            if $pid_zero {
                source.registered.collector_pid = 0;
            }

            let result = source.pass_retired($retired).unwrap();

            assert!(matches!(result, Progress::Sealed));
            assert_eq!(
                source
                    .store
                    .saved_newest(&source.registered.identity)
                    .unwrap()
                    .unwrap()
                    .identity
                    .window,
                0
            );
        }
    };
}

terminal_newest_bypass!(
    completed_sources_bypass_corrupt_newest_timing,
    true,
    false,
    false
);
terminal_newest_bypass!(
    pid_zero_sources_bypass_corrupt_newest_timing,
    false,
    true,
    false
);
terminal_newest_bypass!(
    retired_sources_bypass_corrupt_newest_timing,
    false,
    false,
    true
);

#[test]
fn refuses_continuous_time_before_the_run_origin() {
    // Goal: timing-only selection preserves elapsed clock ordering refusal.
    // Method: publish coherent clocks before the source's declared continuous origin.
    let mut source = Scenario::new();
    source.ring.publish(
        0,
        &ObservationTimes {
            continuous_ns: 0,
            ..source.times
        },
    );

    let result = source.pass();

    assert!(matches!(
        result,
        Err(crate::Error::Bound("continuous time order"))
    ));
    assert!(
        source
            .store
            .saved_newest(&source.registered.identity)
            .unwrap()
            .is_none()
    );
}

#[test]
fn rechecks_a_producer_death_without_another_publication() {
    // Goal: a cached publication number cannot keep a dead producer's partial minute open.
    // Method: wait on a real live child, reap it, and run the same source's next pass.
    let mut child = std::process::Command::new("/bin/cat")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut source = Scenario::new();
    source.registered.collector_pid = child.id();
    source.publish(0);
    let waiting = source.pass();
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(matches!(waiting.unwrap(), Progress::Waiting));

    let result = source.pass().unwrap();

    assert!(matches!(result, Progress::Sealed));
    assert_eq!(source.state.next_publication, 2);
    assert_eq!(
        source
            .store
            .saved_newest(&source.registered.identity)
            .unwrap()
            .unwrap()
            .publication_end,
        2
    );
}

#[test]
fn seals_completion_without_another_publication_after_waiting() {
    // Goal: completion remains observable even when publication numbering is unchanged.
    // Method: wait on a valid partial minute, finish the source, then query its next pass.
    let mut source = Scenario::new();
    source.publish(0);
    assert!(matches!(source.pass().unwrap(), Progress::Waiting));
    source.ring.0.finish();

    let result = source.pass().unwrap();

    assert!(matches!(result, Progress::Sealed));
    assert_eq!(source.state.next_publication, 2);
    assert!(matches!(source.pass().unwrap(), Progress::Complete));
}

#[test]
fn seals_the_tables_derived_from_a_window_with_it() {
    // Goal: a window's derived tables are part of what it seals.
    // Method: seal a real minute with the persister's own deriver, then read it from the window.
    let mut source = Scenario::new();
    source.writers.derive = Box::leak(Box::<crate::sealed_apps::SealedApps>::default());
    source.publish(0);
    source.publish(60);

    assert!(matches!(source.pass().unwrap(), Progress::Sealed));

    let sealed = source
        .store
        .saved_newest(&source.registered.identity)
        .unwrap()
        .unwrap();
    assert!(sealed.tables.iter().any(|table| table.name == "app_ranks"));
    assert!(sealed.tables.len() > crate::schema::TABLES.len());
    let path = source
        .root
        .0
        .join(&sealed.data_directory)
        .join("app_ranks.parquet");
    assert!(path.is_file());
}

#[test]
fn seals_a_window_without_its_derived_tables_when_deriving_fails() {
    // Goal: a failed derivation loses only what a reader can derive again.
    // Method: fail after writing part of a derived table, then read the saved window.
    let mut source = Scenario::new();
    source.writers.derive = &RanksStub { fails: true };
    source.publish(0);
    source.publish(60);

    assert!(matches!(source.pass().unwrap(), Progress::Sealed));

    let sealed = source
        .store
        .saved_newest(&source.registered.identity)
        .unwrap()
        .unwrap();
    assert_eq!(sealed.tables.len(), crate::schema::TABLES.len());
    let path = source
        .root
        .0
        .join(&sealed.data_directory)
        .join("app_ranks.parquet");
    assert!(!path.exists());
}

#[test]
fn refuses_a_persistence_shape_bound_before_waiting_on_an_empty_source() {
    // Goal: avoiding reading buffers does not weaken the tighter persistence admission, and a run
    // no window could hold is one the worker goes on without.
    // Method: create an empty ring above the process staging limit and run the actual worker.
    let root = Directory::new();
    let store = Store::open(&root.0).unwrap();
    let mut registered = registered(store.recording());
    registered.collector_pid = std::process::id();
    let ring = WaitingRing::new(&root, &mut registered, 65_537);
    let writers = Writers {
        encoder: Encoder,
        derive: &Underived,
    };
    let mut state = RunState::default();

    let result = persist_one(&store, &writers, &registered, false, &mut state);

    assert!(matches!(result, Ok(Progress::Unavailable)));
    assert!(matches!(state.source, SourceState::Unavailable));
    assert!(store.saved_newest(&registered.identity).unwrap().is_none());
    drop(ring);
}

#[test]
fn refuses_same_owner_usage_without_sealing_or_retiring() {
    // Goal: refused producer usage cannot prove that an unchanged owner has terminated.
    // Method: deny only other-process rusage in an isolated child and run the real worker.
    refused_usage_process();
}

fn refused_usage_process() {
    const PARENT: &str = "FLIGHTDECK_TIMING_REFUSED_PARENT";
    const PROFILE: &str = concat!(
        "(version 1)(allow default)(deny process-info-rusage)",
        "(allow process-info-rusage (target self))"
    );
    const TEST: &str =
        "worker::tests::timing_tests::refuses_same_owner_usage_without_sealing_or_retiring";
    if let Some(parent) = std::env::var_os(PARENT) {
        refused_usage_observation(parent.to_str().unwrap().parse().unwrap());
        return;
    }

    let root = Directory::new();
    let output_path = root.0.join("child-output");
    let output = std::fs::File::create(&output_path).unwrap();
    let mut command = std::process::Command::new("/usr/bin/sandbox-exec");
    command
        .args(["-p", PROFILE])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
        .env(PARENT, std::process::id().to_string())
        .stdin(std::process::Stdio::null())
        .stdout(output)
        .stderr(std::process::Stdio::inherit());
    let timebase = collector::clock::Timebase::read().unwrap();
    let mut child =
        collector::recording::child::Persister::spawn_command(&mut command, timebase).unwrap();

    assert!(child.finish(Duration::from_secs(20)).unwrap().successful());
    assert!(std::fs::metadata(&output_path).unwrap().len() <= 8_192);
    let output = std::fs::read_to_string(output_path).unwrap();

    print!("{output}");
    assert_eq!(
        output
            .lines()
            .filter(|line| *line == "refused usage observed")
            .count(),
        1
    );
}

fn refused_usage_observation(parent: u32) {
    let mut source = Scenario::new();
    source.publish(0);
    source.registered.collector_pid = parent;
    Registry {
        runs: vec![source.registered.clone()],
        evictions: 0,
    }
    .write(&source.root.0)
    .unwrap();
    let pid = i32::try_from(parent).unwrap();
    let timebase = collector::clock::Timebase::read().unwrap();
    assert!(matches!(
        processes::read_usage(timebase, pid).unwrap(),
        Err(Unreadable::Refused)
    ));
    assert!(!crate::resources::producer_owner_changed(pid).unwrap());
    drop(source.store);

    let result = run(&source.root.0, WORKING_BYTES_MAX, &Underived);

    assert!(matches!(result, Err(crate::Error::Io(error))
        if error.kind() == io::ErrorKind::PermissionDenied));
    let store = Store::open(&source.root.0).unwrap();
    assert!(
        store
            .saved_newest(&source.registered.identity)
            .unwrap()
            .is_none()
    );
    assert!(
        !Registry::completed(
            &source.root.0,
            &source.registered.identity,
            &source.registered.ring_name
        )
        .unwrap()
    );
    let retained = Registry::read(&source.root.0).unwrap();
    assert_eq!(retained.runs.len(), 1);
    assert_eq!(retained.runs[0].identity, source.registered.identity);
    println!("\nrefused usage observed");
}

#[test]
fn preserves_unknown_loss_after_a_registered_object_disappears() {
    // Goal: an absent source earns no receipt and its unknown loss reaches the next seal.
    // Method: unlink a real ring and drain its successor in a child with no concurrent spawns.
    missing_source_process();
}

fn missing_source_process() {
    const ISOLATED: &str = "FLIGHTDECK_MISSING_SOURCE_ISOLATED";
    const TEST: &str = concat!(
        "worker::tests::timing_tests::",
        "preserves_unknown_loss_after_a_registered_object_disappears"
    );
    const COMPLETED: &str = "missing source unknown loss observed";
    if let Some(root) = std::env::var_os(ISOLATED) {
        missing_source_observation(Path::new(&root));
        println!("\n{COMPLETED}");
        return;
    }

    // A concurrent fork can retain a dropped Store's CLOEXEC lock until exec.
    // Create this scenario only after exec, away from the other tests' process spawns.
    let fixture = MissingSource::new();
    let output_path = fixture.root.0.join("child-output");
    let output = std::fs::File::create(&output_path).unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
        .env(ISOLATED, &fixture.root.0)
        .stdin(std::process::Stdio::null())
        .stdout(output)
        .stderr(std::process::Stdio::inherit());
    let timebase = collector::clock::Timebase::read().unwrap();
    let mut child =
        collector::recording::child::Persister::spawn_command(&mut command, timebase).unwrap();

    let finished = child.finish(Duration::from_secs(20)).unwrap();
    assert!(std::fs::metadata(&output_path).unwrap().len() <= 8_192);
    let output = std::fs::read_to_string(output_path).unwrap();

    print!("{output}");
    assert!(finished.successful());
    assert_eq!(output.lines().filter(|line| *line == COMPLETED).count(), 1);
}

fn missing_source_observation(root: &Path) {
    let mut source = Scenario::at(Directory(root.join("source")));
    source.publish(0);
    let successor_root = Directory(root.join("successor"));
    let mut successor = registered(source.store.recording());
    successor.identity.run = Identity([7, 8]);
    let mut ring = WaitingRing::new(&successor_root, &mut successor, 1);
    ring.publish(0, &source.times);
    ring.0.finish();
    Registry {
        runs: vec![source.registered.clone(), successor.clone()],
        evictions: 0,
    }
    .write(&source.root.0)
    .unwrap();
    drop(source.ring);
    assert!(matches!(
        RingReader::open_generation(&source.registered.ring_name),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    ));
    drop(source.store);

    let result = run(&source.root.0, WORKING_BYTES_MAX, &Underived);

    assert!(matches!(result.unwrap(), Outcome::Complete));
    let store = Store::open(&source.root.0).unwrap();
    assert!(
        store
            .saved_newest(&source.registered.identity)
            .unwrap()
            .is_none()
    );
    let saved = store.saved_newest(&successor.identity).unwrap().unwrap();
    assert_eq!((saved.publication_first, saved.publication_end), (1, 2));
    assert_eq!(
        saved.losses,
        Losses {
            unknown: true,
            ..Losses::default()
        }
    );
    assert!(
        !Registry::completed(
            &source.root.0,
            &source.registered.identity,
            &source.registered.ring_name
        )
        .unwrap()
    );
    let retained = Registry::read(&source.root.0).unwrap();
    assert!(
        retained
            .runs
            .iter()
            .any(|run| run.identity == source.registered.identity)
    );
}

struct MissingSource {
    root: Directory,
}

impl MissingSource {
    fn new() -> Self {
        let fixture = Self {
            root: Directory::new(),
        };
        for name in ["source", "successor"] {
            collector::recording::private::create_private_dir(&fixture.root.0.join(name)).unwrap();
        }
        fixture
    }

    fn unlink(root: &Path) {
        let file = match std::fs::File::open(root.join("ring.lock")) {
            Ok(file) => file,
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::NotFound);
                return;
            }
        };
        let mut name = String::new();
        file.take(u64::try_from(collector::ring::GENERATION_BUFFER_SIZE).unwrap())
            .read_to_string(&mut name)
            .unwrap();
        let Some((_, generation)) = name.rsplit_once('.') else {
            return;
        };
        if generation.is_empty() {
            return;
        }

        // Startup names generation zero before creating any object. A killed child may
        // leave that name or a completed name; this fresh fixture makes at most one writer.
        let mut buffer = [0; collector::ring::GENERATION_BUFFER_SIZE];
        for generation in 1..=collector::ring::GENERATION_SCAN_MAX {
            let name = collector::ring::generation_name(&name, generation, &mut buffer).unwrap();
            if let Err(error) = collector::ring::unlink_generation(name) {
                assert_eq!(error.kind(), io::ErrorKind::NotFound);
            }
        }
    }
}

impl Drop for MissingSource {
    fn drop(&mut self) {
        // The child is declared after this owner and is reaped before these resources go.
        for name in ["source", "successor"] {
            Self::unlink(&self.root.0.join(name));
        }
    }
}

fn assert_invalid_payload(result: Result<Progress>) {
    assert!(matches!(result, Err(crate::Error::Io(error))
        if error.kind() == io::ErrorKind::InvalidData));
}

struct Scenario {
    store: Store,
    registered: RegisteredRun,
    ring: WaitingRing,
    state: RunState,
    writers: Writers<'static>,
    times: ObservationTimes,
    snapshot: Option<WritableSource>,
    root: Directory,
}

impl Scenario {
    fn new() -> Self {
        Self::at(Directory::new())
    }

    fn at(root: Directory) -> Self {
        Self::at_retention(root, 4, 5)
    }

    fn at_retention(root: Directory, slots: u64, events: u64) -> Self {
        let store = Store::open(&root.0).unwrap();
        let mut registered = registered(store.recording());
        registered.collector_pid = std::process::id();
        let ring = WaitingRing::with_retention(&root, &mut registered, 1, slots, events);
        Self {
            store,
            registered,
            ring,
            state: RunState::default(),
            writers: Writers {
                encoder: Encoder,
                derive: &Underived,
            },
            times: waiting_times(),
            snapshot: None,
            root,
        }
    }

    fn publish(&mut self, run_tick: u64) {
        self.ring.publish(
            run_tick,
            &ObservationTimes {
                continuous_ns: 1 + run_tick * 1_000_000_000,
                ..self.times
            },
        );
    }

    /// Publishes a tick that logged no event.
    fn publish_quiet(&mut self, run_tick: u64) {
        self.ring.publish_events(
            run_tick,
            &ObservationTimes {
                continuous_ns: 1 + run_tick * 1_000_000_000,
                ..self.times
            },
            &[],
        );
    }

    /// Publishes a tick that logged `count` execs of the process it reads.
    fn publish_execs(&mut self, run_tick: u64, count: u64) {
        let events: Vec<Event> = (0..count).map(|_| Event::Exec { pid: 41 }).collect();
        self.ring.publish_events(
            run_tick,
            &ObservationTimes {
                continuous_ns: 1 + run_tick * 1_000_000_000,
                ..self.times
            },
            &events,
        );
    }

    fn pass(&mut self) -> Result<Progress> {
        self.pass_retired(false)
    }

    fn pass_retired(&mut self, retired: bool) -> Result<Progress> {
        if let Some(snapshot) = self.snapshot.as_ref() {
            snapshot.refresh();
        }
        persist_one(
            &self.store,
            &self.writers,
            &self.registered,
            retired,
            &mut self.state,
        )
    }

    fn corrupt_payload(&mut self, publication: u64) {
        self.change_slot_word(publication, 9, 2);
    }

    fn change_slot_word(&mut self, publication: u64, slot_word: usize, value: u64) {
        // This fixture has a v6 header and one of every base capacity including identity.
        const SLOT_WORDS: usize = 43 + 2 + 10 + 1 + 2 + 1 + 18 + 10 + 6;
        let reader = RingReader::open_generation(self.ring.0.name()).unwrap();
        assert_eq!(reader.source_layout_version(), 6);
        assert_eq!(reader.shape().process_capacity, 1);
        assert_eq!(reader.shape().slot_count, 4);
        let slot = 44 + usize::try_from((publication - 1) % 4).unwrap() * SLOT_WORDS;
        let snapshot = WritableSource::new(
            self.ring.0.name(),
            reader.mapped_size_bytes(),
            ForgedWord {
                watched: slot,
                expected: 2 * publication,
                index: slot + slot_word,
                value,
            },
        );
        self.registered.ring_name.clone_from(&snapshot.name);
        self.snapshot = Some(snapshot);
    }
}

#[test]
fn empty_waiting_allocation_is_independent_of_process_capacity() {
    // Goal: an empty open source needs no shape-sized reading buffers while waiting.
    // Method: measure actual warmed worker passes over equal inputs in two admitted shapes.
    let times = waiting_times();
    let small = waiting_allocations(1, None, &times);
    let large = waiting_allocations(64, None, &times);

    assert_eq!(small.allocated_bytes, large.allocated_bytes);
    assert_eq!(small.deallocated_bytes, large.deallocated_bytes);
    assert_eq!(small.allocations, large.allocations);
    assert_eq!(small.deallocations, large.deallocations);
    assert_eq!(small.reallocations, large.reallocations);
}

#[test]
fn populated_waiting_allocation_is_independent_of_process_capacity() {
    // Goal: deciding an open minute's readiness does not allocate payload storage.
    // Method: measure actual warmed worker passes with equal publications and larger capacity.
    let times = waiting_times();
    let small = waiting_allocations(1, Some(7), &times);
    let large = waiting_allocations(64, Some(7), &times);

    assert_eq!(small.allocated_bytes, large.allocated_bytes);
    assert_eq!(small.deallocated_bytes, large.deallocated_bytes);
    assert_eq!(small.allocations, large.allocations);
    assert_eq!(small.deallocations, large.deallocations);
    assert_eq!(small.reallocations, large.reallocations);
}

fn waiting_times() -> ObservationTimes {
    ObservationTimes {
        wall_ns: 1_000_000_000_000,
        continuous_ns: 1,
        awake_ns: collector::recording::observation_times(
            collector::clock::Timebase::read().unwrap(),
        )
        .unwrap()
        .awake_ns,
    }
}

fn waiting_allocations(
    process_capacity: u64,
    run_tick: Option<u64>,
    times: &ObservationTimes,
) -> Allocations {
    let root = Directory::new();
    let store = Store::open(&root.0).unwrap();
    let mut registered = registered(store.recording());
    registered.collector_pid = std::process::id();
    let mut ring = WaitingRing::new(&root, &mut registered, process_capacity);
    if let Some(run_tick) = run_tick {
        ring.publish(run_tick, times);
    }
    let writers = Writers {
        encoder: Encoder,
        derive: &Underived,
    };
    let mut state = RunState::default();
    assert!(matches!(
        persist_one(&store, &writers, &registered, false, &mut state).unwrap(),
        Progress::Waiting
    ));
    let budget = ByteBudget::new(1024 * 1024);
    let warm = observe(&budget, || ());
    assert_eq!(warm.1.allocations, 0);
    let (result, allocation) = observe(&budget, || {
        persist_one(&store, &writers, &registered, false, &mut state)
    });

    assert!(matches!(result.unwrap(), Progress::Waiting));
    let admitted = RingReader::open_generation(ring.0.name()).unwrap();
    eprintln!(
        "waiting capacity={process_capacity} tick={run_tick:?} pid={} times={times:?} \
         root_len={} name_len={} calls={} bytes={} frees={} freed={} reallocs={}",
        registered.collector_pid,
        root.0.as_os_str().len(),
        registered.ring_name.len(),
        allocation.allocations,
        allocation.allocated_bytes,
        allocation.deallocations,
        allocation.deallocated_bytes,
        allocation.reallocations,
    );
    eprintln!(
        "waiting layout={} source_extent_bytes={} allocation_layouts={:?}",
        admitted.source_layout_version(),
        admitted.mapped_size_bytes(),
        &allocation.layouts[..allocation.allocations],
    );
    allocation
}

struct WaitingRing(Writer);

impl WaitingRing {
    fn new(root: &Directory, registered: &mut RegisteredRun, process_capacity: u64) -> Self {
        Self::with_retention(root, registered, process_capacity, 4, 5)
    }

    fn with_retention(
        root: &Directory,
        registered: &mut RegisteredRun,
        process_capacity: u64,
        slots: u64,
        events: u64,
    ) -> Self {
        let place = Place {
            lock_path: root.0.join("ring.lock"),
            name_prefix: "/fdwait".to_owned(),
        };
        let shape = Shape {
            slot_count: slots,
            cpu_capacity: 1,
            interface_capacity: 1,
            core_capacity: 1,
            state_capacity: 1,
            fan_capacity: 1,
            process_capacity,
            coalition_capacity: 1,
            event_capacity: events,
        };
        let writer = Writer::create_with_system(
            &place,
            shape,
            collector::ring::DictionaryCapacity {
                entries: 2,
                arena_bytes: 128,
            },
            &registered.identity,
            1,
        )
        .unwrap();
        registered.ring_name = writer.name().to_owned();
        Self(writer)
    }

    fn publish(&mut self, run_tick: u64, times: &ObservationTimes) {
        let started = [Event::Start {
            pid: 41,
            coalition: None,
        }];
        self.publish_events(run_tick, times, &started);
    }

    /// Publishes a tick that logged `events`, each of the process it reads and at most one of
    /// them its start.
    fn publish_events(&mut self, run_tick: u64, times: &ObservationTimes, events: &[Event]) {
        let mut identity = IdentityObservation::EMPTY;
        publish_readable_identity_process(&mut self.0, &mut identity);
        identity.usage = collector::ring::UsageAvailability::Measured;
        let event_identity = IdentityObservation {
            usage: collector::ring::UsageAvailability::NotApplicable,
            ..identity
        };
        let event_identities = vec![event_identity; events.len()];
        self.0
            .publish_with_disks(
                &Readings {
                    run_tick,
                    cpus: &[],
                    memory: &collector::machine::Memory::default(),
                    interfaces: &[],
                    ioreport: None,
                    smc: None,
                    processes: &[waiting_process()],
                    processes_refused: 0,
                    processes_gone: 0,
                    coalitions: &[],
                    events,
                    dropped: collector::ring::Dropped::default(),
                },
                Some(times),
                &collector::ring::IdentityPublication {
                    processes: &[identity],
                    events: &event_identities,
                },
                &collector::ring::SupplementalReadings {
                    battery: Some(&collector::battery::BatteryReading::default()),
                    disks: Some(&collector::disks::DiskSnapshot::default()),
                    system: Some(&collector::ring::SystemPublication {
                        reading: &collector::system::SystemReading::default(),
                        machine: &collector::system::MachineFacts::default(),
                        clock: None,
                        process_gpu_ns: &[Some(17)],
                    }),
                },
            )
            .unwrap();
    }
}

fn waiting_process() -> processes::Process {
    processes::Process {
        pid: 41,
        usage: processes::Usage {
            awake_ns_at_start: 1,
            user_ns: 2,
            system_ns: 3,
            energy_nj: 4,
            instructions: 5,
            super_instructions: 6,
            cycles: 7,
            idle_wakeups: 8,
            interrupt_wakeups: 9,
            pageins: 10,
            resident_bytes: 11,
            footprint_bytes: 12,
            disk_read_bytes: 13,
            disk_written_bytes: 14,
        },
        task: processes::Task {
            threads: 15,
            faults: 16,
            context_switches: 17,
            mach_syscalls: 18,
            unix_syscalls: 19,
        },
    }
}

impl Drop for WaitingRing {
    fn drop(&mut self) {
        collector::ring::unlink_generation(self.0.name()).unwrap();
    }
}

#[test]
fn recovery_at_each_minute_offset_keeps_the_normal_seal_boundary() {
    // Goal: a persister restart at any offset preserves the active minute and exact saved tail.
    // Method: reset only worker state at all sixty offsets against the actual ring/seal path.
    for offset in 0..60 {
        let mut source = Scenario::new();
        source.publish(0);
        if offset > 0 {
            source.publish(offset);
        }
        assert!(matches!(source.pass().unwrap(), Progress::Waiting));
        source.state = RunState::default();
        assert!(matches!(source.pass().unwrap(), Progress::Waiting));
        assert!(
            source
                .store
                .saved_newest(&source.registered.identity)
                .unwrap()
                .is_none()
        );
        source.publish(60);
        assert!(matches!(source.pass().unwrap(), Progress::Sealed));
        let boundary = if offset == 0 { 2 } else { 3 };
        assert_exact_window(&source, 0, 1..boundary, 1..boundary, Losses::default());
        source.state = RunState::default();
        assert!(matches!(source.pass().unwrap(), Progress::Waiting));
        assert_eq!(source.state.committed, boundary - 1);
        source.ring.0.finish();
        assert!(matches!(source.pass().unwrap(), Progress::Sealed));
        assert_exact_window(
            &source,
            1,
            boundary..boundary + 1,
            boundary..boundary + 1,
            Losses::default(),
        );
        assert!(matches!(source.pass().unwrap(), Progress::Complete));
        eprintln!(
            "minute_offset={offset} first_window=1..{boundary} \
             final_window={boundary}..{} no_early_seal=true",
            boundary + 1
        );
    }
}

#[test]
fn recovery_after_retention_saves_surviving_publications_and_events_with_exact_loss() {
    // Goal: downtime beyond both ring bounds saves the remaining tail with explicit loss.
    // Method: write seven readings into four publication slots and five event slots, then restart.
    let mut source = Scenario::new();
    for tick in 0..7 {
        source.publish(tick);
    }
    source.state = RunState::default();
    source.ring.0.finish();
    assert!(matches!(source.pass().unwrap(), Progress::Sealed));
    assert_exact_window(
        &source,
        0,
        4..8,
        3..8,
        Losses {
            publications: 3,
            events: 2,
            unknown: false,
        },
    );
    assert!(matches!(source.pass().unwrap(), Progress::Complete));
}

#[test]
fn a_closed_run_before_its_first_observation_keeps_its_event_without_a_minute() {
    // Goal: an event published before its observation survives producer death as raw history.
    // Method: withhold only the publication header of an owned real ring, then recover it closed.
    let mut source = Scenario::new();
    source.publish(0);
    let reader = RingReader::open_generation(source.ring.0.name()).unwrap();
    let snapshot = WritableSource::new(
        source.ring.0.name(),
        reader.mapped_size_bytes(),
        ForgedWord {
            watched: 4,
            expected: 1,
            index: 4,
            value: 0,
        },
    );
    source.registered.ring_name.clone_from(&snapshot.name);
    source.snapshot = Some(snapshot);

    assert!(matches!(source.pass().unwrap(), Progress::Waiting));
    assert!(matches!(
        source.pass_retired(true).unwrap(),
        Progress::Complete
    ));

    assert!(
        source
            .store
            .saved_newest(&source.registered.identity)
            .unwrap()
            .is_none()
    );
    let page = crate::event_recovery::read_page(&source.root.0, &source.registered.identity, 1, 8)
        .unwrap();
    assert_eq!(page.rows.height(), 1);
    assert_eq!(page.rows.column("publication").unwrap().null_count(), 1);
    assert_eq!(
        page.rows.column("event").unwrap().u64().unwrap().get(0),
        Some(1)
    );
    assert_eq!(page.coverage, 1..2);
    assert_eq!(page.losses, Losses::default());
    assert_eq!(page.next, None);
    let budget = Arc::new(ByteBudget::new(1 << 28));
    let catalog = crate::canonical::catalog::Catalog::open(&source.root.0, &budget).unwrap();
    let discovered = catalog
        .event_objects_page(None, 8, &mut crate::canonical::ReadWork::default())
        .unwrap();
    assert_eq!(discovered.objects.len(), 1);
    assert_eq!(
        discovered.objects[0].recovery.run,
        source.registered.identity
    );
    assert_eq!(discovered.objects[0].recovery.rows, 1);
}

fn assert_exact_window(
    source: &Scenario,
    window: u64,
    publications: std::ops::Range<u64>,
    events: std::ops::Range<u64>,
    losses: Losses,
) {
    let manifest = source
        .store
        .saved(&WindowIdentity {
            run: source.registered.identity,
            window,
        })
        .unwrap()
        .unwrap();
    assert_eq!(
        manifest.publication_first..manifest.publication_end,
        publications
    );
    // A window's event coverage starts where the frontier ended, before any events it lost.
    assert_eq!(manifest.events_first + losses.events, events.start);
    assert_eq!(manifest.events_end, events.end);
    assert_eq!(manifest.losses, losses);
    let engine = crate::engine::Engine::new();
    for (table, column, expected) in [
        ("ticks", "publication", publications),
        ("events", "event", events),
    ] {
        let relation = if table == "events" {
            let budget = Arc::new(ByteBudget::new(128 * 1024 * 1024));
            engine
                .event_source(&source.root.0, &manifest, &budget)
                .unwrap()
        } else {
            let file = source
                .root
                .0
                .join(&manifest.data_directory)
                .join(format!("{table}.parquet"));
            engine
                .register_lazy(
                    table,
                    crate::engine::scan(&file, crate::engine::FileCrc::attempt()).unwrap(),
                )
                .unwrap();
            table.to_owned()
        };
        let saved = engine
            .query(&format!(
                "SELECT {column} FROM {relation} ORDER BY {column}"
            ))
            .unwrap();
        let actual: Vec<_> = saved
            .column(column)
            .unwrap()
            .u64()
            .unwrap()
            .into_no_null_iter()
            .collect();
        assert_eq!(actual, expected.collect::<Vec<_>>());
    }
}
