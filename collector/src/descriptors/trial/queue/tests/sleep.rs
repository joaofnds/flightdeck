use super::*;
use recording_files::directory::Directory;
use recording_files::names::Name;

#[test]
fn settings_history_can_start_a_save_after_the_trial_deadline() {
    // Advance the scanner through the trial deadline with no process
    // selected. The writer should receive an empty save and report that gap.
    use crate::descriptors::PendingScans;
    use recording_files::lifecycle::AppendPosition;
    let parent = enable("scanner-sleep");
    let position = AppendPosition {
        run: [3; 16],
        boot: 1,
        tick: 0,
        part: None,
    };
    let mut scans = PendingScans::eligible([resume(&parent, 1)], position, 1).unwrap();

    scans.expire();
    scans.start_save(&at(663), Source::Files).unwrap();

    assert_eq!(
        scans.finish().finish_save(Source::Files),
        Err(SaveError::Gap(Gap::Missed))
    );
}

#[test]
fn settings_history_saves_an_unsent_minute_after_eleven_minutes_asleep() {
    // Let the worker drain a synthetic file list, advance its clock while
    // paused and read the original observation after restarting the writer.
    let parent = enable("sleep");
    let (mut writer, clock) = start(&parent);
    let mut bytes = shared_file();
    let mut row = tick(2, 0..bytes.len());
    writer.offer(std::slice::from_mut(&mut row), &mut bytes, 0);
    let paused = writer.pause();

    clock.store(at(663).continuous_ns, Ordering::Release);
    writer.start_save(&at(663)).unwrap();
    drop(paused);
    writer.finish_save().unwrap();
    writer.stopped(writer.stop(&at(663))).unwrap();
    drop(writer);

    let mut store = resume(&parent, 664);
    let saved = store
        .lookup_interval(
            &at(664),
            row.place,
            row.identity,
            row.sampled_ns,
            |number, detail| {
                assert_eq!(number, 3);
                assert!(matches!(detail, Detail::File { inode: 23, .. }));
            },
        )
        .unwrap();
    assert_eq!(saved.count, 1);
    assert_eq!(saved.interval, row.interval);
}

#[test]
fn a_shared_list_survives_expiry_of_its_first_tick() {
    // Cross the hour deadline only for the first of two identical lists.
    let parent = enable("sleep-across-retention");
    let (mut writer, clock) = start(&parent);
    let mut bytes = shared_file();
    let mut second = tick(3, 0..bytes.len());
    writer.offer(&mut [tick(2, 0..bytes.len())], &mut bytes, 0);
    writer.offer(std::slice::from_mut(&mut second), &mut bytes, 0);
    let paused = writer.pause();

    clock.store(at(3602).continuous_ns, Ordering::Release);
    writer.start_save(&at(3602)).unwrap();
    drop(paused);
    writer.finish_save().unwrap();
    drop(writer);

    let mut store = resume(&parent, 3602);
    let saved = store
        .lookup_interval(
            &at(3602),
            second.place,
            second.identity,
            second.sampled_ns,
            |_, detail| {
                assert!(matches!(detail, Detail::File { inode: 23, .. }));
            },
        )
        .unwrap();
    assert_eq!(saved.interval, second.interval);
}

#[test]
fn a_list_past_retention_on_wake_makes_room_for_the_next_list() {
    // Two different lists cannot fit together. Wake after one hour with
    // the first still unsaved and check that the new one reaches the archive.
    let parent = enable("sleep-past-retention");
    let (mut writer, clock) = start(&parent);
    offer_large(&mut writer, 2);
    let paused = writer.pause();

    wake(&parent, writer, &clock, paused);
}

#[test]
fn a_list_still_queued_at_sleep_expires_before_the_next_list_drains() {
    // Pause before the first offer so both lists reach the writer on wake.
    let parent = enable("queued-at-sleep");
    let (mut writer, clock) = start(&parent);
    let paused = writer.pause();
    offer_large(&mut writer, 2);

    wake(&parent, writer, &clock, paused);
}

fn wake(parent: &Directory, mut writer: Writer, clock: &AtomicU64, paused: SyncSender<()>) {
    clock.store(at(3603).continuous_ns, Ordering::Release);
    offer_large(&mut writer, 3602);
    writer.start_save(&at(3603)).unwrap();
    drop(paused);
    assert_eq!(
        writer.finish_save(),
        Err(SaveError::Storage(Error::Expired))
    );
    drop(writer);

    let mut store = resume(parent, 3604);
    let row = tick(3602, 0..0);
    let saved = store
        .lookup_interval(
            &at(3604),
            row.place,
            row.identity,
            row.sampled_ns,
            |_, detail| {
                assert!(matches!(detail, Detail::File { inode: 3602, .. }));
            },
        )
        .unwrap();
    assert_eq!(saved.count, 2100);
}

fn period() -> RetentionPeriod {
    RetentionPeriod::from_seconds(3600).unwrap()
}

fn enable(name: &str) -> Directory {
    let root = Directory::open(scratch::directory()).unwrap();
    let name = Name::text(name);
    root.make_directory(&name).unwrap();
    let parent = root.open_real_directory(&name).unwrap();
    parent.make_directory(&Name::text("recording")).unwrap();
    Store::enable_in(&parent, Source::Files, &at(1), period()).unwrap();

    parent
}

fn resume(parent: &Directory, second: u64) -> Store {
    Store::resume_in(parent, Source::Files, &at(second), period())
        .unwrap()
        .unwrap()
}

fn start(parent: &Directory) -> (Writer, Arc<AtomicU64>) {
    let store = resume(parent, 1);
    let destination = Destination {
        enrollment: store.enroll_minutes().unwrap(),
        store,
        next: 0,
    };
    let clock = Arc::new(AtomicU64::new(at(3).continuous_ns));
    let time = Arc::clone(&clock);
    let lifetime = Lifetime::eligible(std::slice::from_ref(&destination.store));
    let control = Arc::new(Control::with_lifetime(
        Choices {
            files: true,
            network: false,
        },
        lifetime,
    ));
    let writer = Writer::start(destination, control, Arc::default(), SECOND_NS, move || {
        Some(time.load(Ordering::Acquire))
    })
    .unwrap();

    (writer, clock)
}
