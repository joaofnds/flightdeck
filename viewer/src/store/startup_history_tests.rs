//! The launch's history, which it installs one minute a step after its first View.
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::ThreadId;

use super::*;

#[test]
fn a_launch_reads_its_history_on_the_store_thread() {
    // Goal: the launch reads the history it fills in after its first View on the store's thread,
    // not on threads beside it, so it holds the decoding of one minute at a time. The tests of a
    // seal that changes during the history pin the one minute a step.
    // Method: launch `history_fixture` as the store starts a launch, name the thread that reads
    // each file while the history installs its minutes, and check each is the store's thread.
    let mut run = history_run(history_fixture());
    let reading = Reading::leaked();
    run.stage.startup.capture = reading.capture();
    run.reach_phase(Phase::History);

    reading.on.store(true, Ordering::Release);
    run.install_history();
    reading.on.store(false, Ordering::Release);

    let threads = reading.threads.lock().unwrap();
    let store = std::thread::current().id();
    assert!(!threads.is_empty());
    assert!(threads.iter().all(|(_, id)| *id == store));
}

#[test]
fn a_seal_that_changes_during_the_history_is_refused_at_its_minute() {
    // Goal: a minute of the history whose seal changed after the launch found it is refused
    // through the launch's witness, and the minutes before it stay installed.
    // Method: launch `history_fixture` to its history, change the fourth minute's seal, turn
    // until the launch fails, and check the failure and the minutes installed.
    let mut run = history_run(history_fixture());
    run.reach_phase(Phase::History);
    let marker = run.fixture.marker(3);
    crate::store::tests::change_saved_manifest(&run.fixture.root, &marker);
    for _ in 0..3 {
        assert!(!run.turn());
    }

    let result = run.try_turn();

    assert!(
        matches!(result, Err(Failure::Read(Refused::Commitment(error)))
        if error.kind() == std::io::ErrorKind::InvalidData)
    );
    assert_eq!(run.stage.startup.history_index, 3);
    assert_eq!(installed_publications(&run), installed_before_minute_3());
    run.assert_pairing();
}

#[test]
fn a_seal_that_changes_after_its_minute_installs_fails_the_launch() {
    // Goal: a minute whose seal changes once the history installed it fails the launch before
    // the launch completes.
    // Method: launch `history_fixture` and install its history, change the seal of its fourth
    // minute, turn once more, and check the failure.
    let mut run = history_run(history_fixture());
    run.reach_phase(Phase::History);
    run.install_history();
    let marker = run.fixture.marker(3);
    crate::store::tests::change_saved_manifest(&run.fixture.root, &marker);

    let result = run.try_turn();

    assert!(
        matches!(result, Err(Failure::Read(Refused::Commitment(error)))
        if error.kind() == std::io::ErrorKind::InvalidData)
    );
    assert!(run.stage.startup.phase == Phase::History);
}

#[test]
fn a_minute_whose_files_are_refused_fails_the_launch_at_that_minute() {
    // Goal: a minute of the history whose files cannot be read fails the launch with the
    // capture's refusal, and the minutes before it stay installed.
    // Method: launch `history_fixture` with a capture that refuses each file of its fourth
    // minute, turn until the launch fails, and check the failure and the minutes installed.
    let mut run = history_run(history_fixture());
    let refused = minute_files(&run.fixture.marker(3));
    run.stage.startup.capture = Box::leak(Box::new(move |file: std::fs::File, crc, budget: &_| {
        let inode = std::os::unix::fs::MetadataExt::ino(&file.metadata().unwrap());
        if refused.contains(&inode) {
            return Err(AdmissionRefusal::Io {
                kind: std::io::ErrorKind::PermissionDenied,
                raw_os_error: None,
            });
        }
        AdmittedTable::from_file_budgeted(file, crc, budget)
    }));
    run.reach_phase(Phase::History);
    for _ in 0..3 {
        assert!(!run.turn());
    }

    let result = run.try_turn();

    assert!(matches!(
        result,
        Err(Failure::Read(Refused::Input(AdmissionRefusal::Io {
            kind: std::io::ErrorKind::PermissionDenied,
            raw_os_error: None,
        })))
    ));
    assert_eq!(run.stage.startup.history_index, 3);
    assert_eq!(installed_publications(&run), installed_before_minute_3());
    run.assert_pairing();
}

#[test]
fn a_ring_the_collector_overruns_during_the_history_misses_its_lost_tick_and_completes() {
    // Goal: where the collector publishes more ticks than the ring holds while the history has
    // minutes left, the launch counts the tick the ring lost as missed and goes on to complete,
    // since only a return reloads its hour.
    // Method: launch `history_fixture` to its history, publish nine ticks into the eight-slot
    // ring, complete the launch, and check which of those ticks the span holds.
    let mut run = TurnStage::under(
        history_fixture(),
        OVERRUN_TICKS.len(),
        OVERRUN_TICKS,
        crate::store::BYTES_MAX,
    );
    run.reach_phase(Phase::History);
    for [_, run_tick, wall_second] in &OVERRUN_TICKS[HISTORY_TICKS.len()..] {
        run.fixture
            .publish_with_usage(*wall_second, &usage(*run_tick));
    }

    run.complete();

    let held: Vec<_> = run
        .stage
        .held
        .apps
        .held()
        .map(|apps| apps.observation.unwrap().stamp.publication)
        .filter(|publication| *publication > 12)
        .collect();
    assert_eq!(held, (14..=21).collect::<Vec<_>>());
}

#[test]
fn a_hide_during_the_history_installs_no_minute_and_a_show_goes_on() {
    // Goal: a window hidden while the history has minutes left pauses the launch before it reads
    // a minute, and the launch goes on from the same minute once the window shows again.
    // Method: launch `history_fixture` to its history, hide, turn once, show, then install the
    // history and complete the launch.
    let mut run = history_run(history_fixture());
    run.reach_phase(Phase::History);
    let history_index = run.stage.startup.history_index;
    run.shared.active.store(false, Ordering::Release);

    assert!(!run.turn());
    assert_eq!(run.stage.startup.history_index, history_index);
    assert!(!run.shared.paused.load(Ordering::Acquire));

    run.shared.active.store(true, Ordering::Release);
    run.install_history();
    run.complete();
}

#[test]
fn a_seal_that_changes_after_its_minute_is_read_is_refused_at_its_minute() {
    // Goal: a minute whose seal changes after the history read its files and before it checks
    // the seal fails the launch at that minute, before the launch installs a later one, though
    // the failed launch holds the seconds of the minute it refused.
    // Method: launch `history_fixture` to its history, turn three times, then read the fourth
    // minute with a capture that changes its seal once it has read that minute's files, and
    // check the failure, the minute it stopped at and the seconds it installed.
    let mut run = history_run(history_fixture());
    run.reach_phase(Phase::History);
    for _ in 0..3 {
        assert!(!run.turn());
    }
    run.stage.startup.capture = seal_changing_capture(&run.fixture, 3);

    let result = run.try_turn();

    assert!(
        matches!(result, Err(Failure::Read(Refused::Commitment(error)))
        if error.kind() == std::io::ErrorKind::InvalidData)
    );
    assert_eq!(run.stage.startup.history_index, 3);
    let installed: Vec<u64> = (1..=8).chain(SELECTED_PUBLICATIONS).collect();
    assert_eq!(installed_publications(&run), installed);
}

#[test]
fn a_history_minute_installs_once_the_packing_thread_brought_the_ready_blocks_back() {
    // Goal: the history installs each minute only once the packing thread has brought the ready
    // plain blocks back within `BLOCKS_OUT_MAX`, so the launch's plain rows stay inside their
    // bound.
    // Method: seal the minutes of `history_fixture` with each second in thirty wall seconds of
    // its own, so installing a minute readies the blocks of its two seconds and of the second
    // before them, beside a packing thread that answers only after a pause, so a ready block
    // stays plain unless the launch waits for it. Install the history and count the ready plain
    // blocks after each turn, to which the minute the turn installed adds at most those three.
    let mut run = TurnStage::under(
        history_fixture_of(usage, SPREAD_TICKS),
        SPREAD_TICKS.len(),
        SPREAD_TICKS,
        crate::store::BYTES_MAX,
    );
    let packing = PacedPacking::start(&mut run);
    run.reach_phase(Phase::History);

    let end = run.stage.startup.selected.unwrap();
    for _ in 0..MINUTES_MAX * 2 {
        if run.stage.startup.history_index == end {
            break;
        }
        assert!(!run.turn());
        let ready = run.stage.held.apps.ready_plain_count();
        assert!(ready <= crate::store::packing::BLOCKS_OUT_MAX + 3);
    }
    assert_eq!(run.stage.startup.history_index, end);
    run.complete();
    packing.stop();
}

/// The publication, run tick and wall second of each tick of `history_fixture`.
const HISTORY_TICKS: &[[u64; 3]] = &[
    [1, 0, 1000],
    [2, 59, 1001],
    [3, 60, 1002],
    [4, 119, 1003],
    [5, 120, 1004],
    [6, 179, 1005],
    [7, 180, 1006],
    [8, 239, 1007],
    [9, 240, 1008],
    [10, 299, 1009],
    [11, 300, 1010],
    [12, 359, 1011],
];

/// The ticks of `history_fixture` and the nine the collector publishes after them, one more
/// than the ring holds.
const OVERRUN_TICKS: &[[u64; 3]] = &[
    [1, 0, 1000],
    [2, 59, 1001],
    [3, 60, 1002],
    [4, 119, 1003],
    [5, 120, 1004],
    [6, 179, 1005],
    [7, 180, 1006],
    [8, 239, 1007],
    [9, 240, 1008],
    [10, 299, 1009],
    [11, 300, 1010],
    [12, 359, 1011],
    [13, 360, 1012],
    [14, 361, 1013],
    [15, 362, 1014],
    [16, 363, 1015],
    [17, 364, 1016],
    [18, 365, 1017],
    [19, 366, 1018],
    [20, 367, 1019],
    [21, 368, 1020],
];

/// The minutes `history_fixture` seals.
const HISTORY_MINUTES: u64 = 6;

/// The publications of `history_fixture` the launch installs before its history, those of the
/// minute it selects to show first.
const SELECTED_PUBLICATIONS: [u64; 2] = [11, 12];

/// Six minutes of one run, each holding its first and its last second, so each minute's first
/// second follows the last second of the minute before it and takes its rates from it. A live
/// span of every second reaches into the oldest minute, so the history holds five minutes. The
/// wall seconds follow one another, so the span closes no block the launch waits to see packed,
/// since no packing thread runs beside the test.
fn history_fixture() -> Fixture {
    history_fixture_reading(usage)
}

/// The minutes of `history_fixture`, each second of which reads `reading` of its run tick.
fn history_fixture_reading(reading: fn(u64) -> collector::processes::Usage) -> Fixture {
    history_fixture_of(reading, HISTORY_TICKS)
}

/// The minutes of `history_fixture`, each second of which reads `reading` of its run tick and
/// stands at the wall second `ticks` gives it.
fn history_fixture_of(
    reading: fn(u64) -> collector::processes::Usage,
    ticks: &[[u64; 3]],
) -> Fixture {
    let mut fixture = Fixture::new();
    for (minute, [first, last]) in (0..HISTORY_MINUTES).zip(ticks.as_chunks::<2>().0) {
        assert_eq!(first[1], minute * 60);
        assert_eq!(last[1], minute * 60 + 59);
        fixture.publish_with_usage(first[2], &reading(first[1]));
        fixture.skip_run_ticks(58);
        fixture.publish_with_usage(last[2], &reading(last[1]));
        fixture.seal_minute(minute);
    }
    fixture
}

/// The ticks of `history_fixture` at the wall seconds their run ticks give, so each second
/// falls in thirty wall seconds of its own and closes the block before it.
const SPREAD_TICKS: &[[u64; 3]] = &[
    [1, 0, 990],
    [2, 59, 1049],
    [3, 60, 1050],
    [4, 119, 1109],
    [5, 120, 1110],
    [6, 179, 1169],
    [7, 180, 1170],
    [8, 239, 1229],
    [9, 240, 1230],
    [10, 299, 1289],
    [11, 300, 1290],
    [12, 359, 1349],
];

/// How long the packing thread of `PacedPacking` waits before it answers what the store's
/// thread handed it, far longer than a minute takes to install, so the blocks a minute readies
/// wait to be packed unless the launch waits for them.
const PACKING_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

/// A packing thread that answers what the store's thread handed it only after a pause, until
/// the test stops it.
struct PacedPacking {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl PacedPacking {
    /// Gives `run` a span of Apps whose blocks this thread packs.
    fn start(run: &mut TurnStage) -> Self {
        let capacity = run.ticks.len();
        let (store_end, mut packing_end) = crate::store::packing::pair(
            Arc::clone(&run.budget),
            crate::store::payload::packed::APP_ROWS_PACKED_ALWAYS,
        );
        let buffers = Buffers::new(
            2 * (capacity + crate::store::block::BLOCK_DEPARTED_MAX),
            AppsSecond::default,
        );
        run.stage.held.apps = crate::store::block::BlockSpan::new(capacity, buffers, store_end);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            // A launch of `history_fixture` takes far fewer pauses than this.
            for _ in 0..10_000 {
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(PACKING_PAUSE);
                packing_end.answer_handed();
            }
            panic!("the test did not stop its packing thread");
        });

        Self { stop, thread }
    }

    fn stop(self) {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap();
    }
}

/// A launch of `fixture`, which `history_fixture` makes.
fn history_run(fixture: Fixture) -> TurnStage {
    TurnStage::new(fixture, HISTORY_TICKS.len(), HISTORY_TICKS)
}

impl TurnStage {
    /// Turns the history until it installed every minute before the selected one, which leaves
    /// it the step that certifies the launch.
    fn install_history(&mut self) {
        assert!(self.stage.startup.phase == Phase::History);
        let end = self.stage.startup.selected.unwrap();
        for _ in 0..MINUTES_MAX * 2 {
            if self.stage.startup.history_index == end {
                return;
            }
            assert!(!self.turn());
        }
        panic!("the history did not install its minutes");
    }
}

/// The publications of the seconds of the live span whose Apps the launch installed.
fn installed_publications(run: &TurnStage) -> Vec<u64> {
    run.stage
        .held
        .apps
        .held()
        .filter(|apps| apps.missing != Some(Missing::Unread))
        .map(|apps| apps.observation.unwrap().stamp.publication)
        .collect()
}

/// The publications `installed_publications` gives once the history of `history_fixture`
/// installed its first three minutes: those minutes' and the selected minute's.
fn installed_before_minute_3() -> Vec<u64> {
    (1..=6).chain(SELECTED_PUBLICATIONS).collect()
}

/// The files a step reads of a minute of `history_fixture`, the tables of its processes.
const MINUTE_FILES_READ: usize = 2;

/// A capture that changes the seal of `fixture`'s minute at `minute` once it has read every
/// file a step reads of that minute, so after the minute's read and before its check.
fn seal_changing_capture(fixture: &Fixture, minute: u64) -> &'static InputCapture<'static> {
    let root = fixture.root.clone();
    let marker = fixture.marker(minute);
    let files = minute_files(&marker);
    let read = Mutex::new(HashSet::with_capacity(MINUTE_FILES_READ));
    Box::leak(Box::new(move |file: std::fs::File, crc, budget: &_| {
        let inode = std::os::unix::fs::MetadataExt::ino(&file.metadata().unwrap());
        let input = AdmittedTable::from_file_budgeted(file, crc, budget)?;
        let mut read = read.lock().unwrap();
        if files.contains(&inode) && read.insert(inode) && read.len() == MINUTE_FILES_READ {
            crate::store::tests::change_saved_manifest(&root, &marker);
        }
        Ok(input)
    }))
}

/// The name and the id of the thread that read each file of the launch while `on` held.
struct Reading {
    on: AtomicBool,
    threads: Mutex<Vec<(String, ThreadId)>>,
}

impl Reading {
    /// A `Reading` for as long as the test runs, since the launch keeps its capture for as long
    /// as it runs.
    fn leaked() -> &'static Self {
        Box::leak(Box::new(Self {
            on: AtomicBool::new(false),
            threads: Mutex::new(Vec::new()),
        }))
    }

    fn capture(&'static self) -> &'static InputCapture<'static> {
        Box::leak(Box::new(move |file, crc, budget: &Arc<ByteBudget>| {
            if self.on.load(Ordering::Acquire) {
                let thread = std::thread::current();
                let name = thread.name().unwrap_or_default().to_owned();
                self.threads.lock().unwrap().push((name, thread.id()));
            }
            AdmittedTable::from_file_budgeted(file, crc, budget)
        }))
    }
}

/// The inodes of the files under the directory that holds `marker`, the commitment of a minute.
fn minute_files(marker: &Path) -> Vec<u64> {
    const ENTRIES_MAX: usize = 256;
    let mut directories = vec![marker.parent().unwrap().to_owned()];
    let mut inodes = Vec::new();
    for _ in 0..ENTRIES_MAX {
        let Some(directory) = directories.pop() else {
            return inodes;
        };
        for entry in std::fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let metadata = entry.metadata().unwrap();
            if metadata.is_dir() {
                directories.push(entry.path());
            } else {
                inodes.push(std::os::unix::fs::MetadataExt::ino(&metadata));
            }
        }
    }
    panic!("a minute holds more than {ENTRIES_MAX} directories");
}
