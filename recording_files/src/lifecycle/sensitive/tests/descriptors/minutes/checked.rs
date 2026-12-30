use super::*;

#[test]
fn a_save_reads_an_older_minute_once_and_an_opening_reads_it_again() {
    // Damage a kept minute after the writer checked it. The next save must not depend on it, since
    // reading a full history at every save costs more than the save. The next opening removes it.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    for second in [90, 150, 210] {
        save_empty_list(&mut store, second).unwrap();
    }
    let kept = scratch
        .0
        .join("trial-paths")
        .join((90 * SECOND).to_string());
    let mut bytes = std::fs::read(&kept).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&kept, bytes).unwrap();

    let saved = save_empty_list(&mut store, 270);
    let left = kept.exists();
    drop(store);
    let opened = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(271),
        RetentionPeriod::DEFAULT,
    );

    assert_eq!(saved, Ok(()));
    assert!(left);
    assert!(matches!(opened, Err(Error::PendingDeletion)));
    assert!(!kept.exists());
}

#[test]
fn a_save_never_reads_back_the_minute_its_own_writer_sealed_last() {
    // Damage the newest minute behind the writer's back. The next save already knows when it ended,
    // so only the next opening finds the damage.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_empty_list(&mut store, 90).unwrap();
    let newest = scratch
        .0
        .join("trial-paths")
        .join((90 * SECOND).to_string());
    let mut bytes = std::fs::read(&newest).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&newest, bytes).unwrap();

    let saved = save_empty_list(&mut store, 150);
    drop(store);
    let opened = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(151),
        RetentionPeriod::DEFAULT,
    );

    assert_eq!(saved, Ok(()));
    assert!(matches!(opened, Err(Error::PendingDeletion)));
}

#[test]
fn a_save_after_its_last_minute_was_removed_follows_the_one_before_it() {
    // A writer remembers when the minute it sealed last ended, and no other minute answers to that.
    // Remove the newest minute behind the writer's back and save between the two.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_empty_list(&mut store, 90).unwrap();
    save_empty_list(&mut store, 150).unwrap();
    let removed = (150 * SECOND).to_string();
    std::fs::remove_file(scratch.0.join("trial-paths").join(removed)).unwrap();

    let saved = save_empty_list_at(&mut store, 120, &at(151));

    assert_eq!(saved, Ok(()));
}

#[test]
fn a_scan_that_a_reopened_archive_holds_cannot_be_saved_again() {
    // The order of minutes holds across writers. Reopen the archive, so its new writer has sealed
    // nothing, and save the same second again.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    save_empty_list(&mut store, 90).unwrap();
    drop(store);
    let mut store = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(91),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();

    let again = save_empty_list_at(&mut store, 90, &at(92));

    assert_eq!(again, Err(Error::Damaged));
    assert_eq!(save_empty_list(&mut store, 150), Ok(()));
}

#[test]
fn a_cut_past_the_first_tick_of_a_whole_minute_forgets_its_lists() {
    // Hold two ticks almost a minute apart, the furthest one file reaches, and expire the first.
    const LAST_TICK: u64 = 60 * SECOND + SECOND / 2;
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut before = Vec::with_capacity(128);
    let mut after = Vec::with_capacity(128);
    let samples = [
        Sample {
            place: PLACE,
            sampled_ns: SECOND,
            interval: FIRST,
            processes: &[observation(PROCESS, MARKER, &mut before)],
        },
        Sample {
            place: Place { tick: 61, ..PLACE },
            sampled_ns: LAST_TICK,
            interval: Interval {
                first_ns: LAST_TICK,
                last_ns: LAST_TICK,
            },
            processes: &[observation(PROCESS, NEW, &mut after)],
        },
    ];
    store
        .save_minute(&store.enroll().unwrap(), &at(61), &samples)
        .unwrap();
    drop(store);
    let mut cut = at(61);
    cut.continuous_ns += FIRST.first_ns - SECOND + 1;

    drop(
        Store::open_minutes(
            &scratch.0,
            Source::Files,
            GRANT,
            &cut,
            RetentionPeriod::from_seconds(60).unwrap(),
        )
        .unwrap(),
    );

    let kept = saved_at(&scratch.0, LAST_TICK);
    assert_eq!([copies(&kept, MARKER), copies(&kept, NEW)], [0, 1]);
}

#[test]
fn a_minute_checked_before_the_cut_reached_it_still_loses_its_expired_lists() {
    // Keep one writer open while a later save checks the minute and the next expires its first
    // tick. A lookup refuses a minute that still holds an expired list.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    store
        .maintain(&at(1), RetentionPeriod::from_seconds(120).unwrap())
        .unwrap();
    let mut before = Vec::with_capacity(128);
    let mut after = Vec::with_capacity(128);
    let expiring = [observation(PROCESS, MARKER, &mut before)];
    let staying = [observation(PROCESS, NEW, &mut after)];
    let samples = [(100, &expiring), (102, &staying)].map(|(second, processes)| Sample {
        place: Place {
            tick: second,
            ..PLACE
        },
        sampled_ns: second * SECOND,
        interval: Interval {
            first_ns: second * SECOND,
            last_ns: second * SECOND,
        },
        processes,
    });
    store
        .save_minute(&store.enroll().unwrap(), &at(103), &samples)
        .unwrap();
    save_empty_list(&mut store, 160).unwrap();

    save_empty_list(&mut store, 221).unwrap();

    let mut paths = Vec::new();
    let place = samples[1].place;
    store
        .lookup_interval(&at(221), place, PROCESS, 102 * SECOND, |_, detail| {
            let Detail::File { path, .. } = detail else {
                unreachable!("the store holds files alone")
            };
            paths.push(path.to_vec());
        })
        .unwrap();
    assert_eq!(paths, [NEW]);
}
