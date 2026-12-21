use super::*;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn dense() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(512 * 1024);
    let mut seed = 41_u64;
    for number in 0..480 {
        let mut path = [b'/'; 1000];
        for byte in &mut path[1..] {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            *byte = seed.to_le_bytes()[7].max(1);
        }
        let detail = Detail::File {
            path: &path,
            device: 42,
            inode: 90,
        };
        assert!(rows::append(&mut bytes, 512 * 1024, number, detail));
    }
    bytes
}

fn write(store: &mut Store, bytes: &[u8], second: u64) -> Result<(), Error> {
    let now = at(second);
    let place = Place {
        tick: second,
        wall_ns: now.wall_ns,
        ..PLACE
    };
    let interval = Interval {
        first_ns: now.continuous_ns,
        last_ns: now.continuous_ns,
    };
    let processes = [Observation {
        identity: PROCESS,
        coverage: Coverage {
            listed: 480,
            ..Coverage::default()
        },
        count: 480,
        rows: bytes,
    }];
    let sample = Sample {
        place,
        sampled_ns: now.continuous_ns,
        interval,
        processes: &processes,
    };

    store.save_minute(&store.enroll()?, &now, &[sample])
}

fn fill(store: &mut Store, bytes: &[u8]) -> u64 {
    for minute in 0..160 {
        let second = minute * 60 + 1;
        match write(store, bytes, second) {
            Ok(()) => (),
            Err(Error::Full) => return second,
            Err(error) => panic!("{error:?}"),
        }
    }
    panic!("expected to reach the byte limit");
}

fn allocated(root: &Path) -> u64 {
    let mut blocks = root.metadata().unwrap().blocks();
    for entry in std::fs::read_dir(root).unwrap().take(770) {
        blocks += entry.unwrap().metadata().unwrap().blocks();
    }
    blocks * 512
}

#[test]
fn a_full_archive_keeps_history_then_accepts_a_minute_after_expiry_and_deletes_all() {
    // Fill with hard-to-compress paths and advance the clock to expire only the first minute.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let bytes = dense();
    let refused = fill(&mut store, &bytes);
    let paths = scratch.0.join("trial-paths");
    let size = allocated(&paths);
    assert!((62 * 1024 * 1024..64 * 1024 * 1024).contains(&size));
    drop(store);

    let mut store = Store::open_minutes(
        &scratch.0,
        Source::Files,
        GRANT,
        &at(refused),
        RetentionPeriod::DEFAULT,
    )
    .unwrap();
    let first = Place { tick: 1, ..PLACE };
    let prior = store
        .lookup_interval(&at(refused), first, PROCESS, SECOND, |_, _| {})
        .unwrap();
    let missing = Place {
        tick: refused,
        wall_ns: at(refused).wall_ns,
        ..PLACE
    };
    let gap = store.lookup_interval(
        &at(refused),
        missing,
        PROCESS,
        refused * SECOND,
        |_, _| panic!(),
    );
    let next = super::super::super::LIMIT + 1;
    write(&mut store, &bytes, next).unwrap();
    store.revoke().unwrap();

    assert_eq!(prior.count, 480);
    assert_eq!(gap, Err(Error::Missing));
    assert_eq!(std::fs::read_dir(paths).unwrap().count(), 0);
}
