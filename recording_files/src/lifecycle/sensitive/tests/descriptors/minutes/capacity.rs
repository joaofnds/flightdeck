use super::*;
use std::net::SocketAddrV6;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const MIB: u64 = 1024 * 1024;

/// One process's rows, drawn at random so that they hardly compress.
struct Dense {
    bytes: Vec<u8>,
    count: u32,
}

fn random(seed: &mut u64) -> u8 {
    *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    seed.to_le_bytes()[7]
}

fn dense_files() -> Dense {
    let mut bytes = Vec::with_capacity(512 * 1024);
    let mut seed = 41_u64;
    for number in 0..480 {
        let mut path = [b'/'; 1000];
        for byte in &mut path[1..] {
            *byte = random(&mut seed).max(1);
        }
        let detail = Detail::File {
            path: &path,
            device: 42,
            inode: 90,
        };
        assert!(rows::append(&mut bytes, 512 * 1024, number, detail));
    }
    Dense { bytes, count: 480 }
}

fn dense_sockets() -> Dense {
    let mut bytes = Vec::with_capacity(1024 * 1024);
    let mut seed = 41_u64;
    let mut address = || {
        let octets: [u8; 16] = std::array::from_fn(|_| random(&mut seed));
        let port = u16::from_le_bytes([random(&mut seed), random(&mut seed)]);
        SocketAddrV6::new(octets.into(), port, 0, 0).into()
    };
    for number in 0..8_000 {
        let detail = Detail::Internet {
            local: address(),
            peer: Some(address()),
            transport: 6,
            state: Some(4),
        };
        assert!(rows::append(&mut bytes, 1024 * 1024, number, detail));
    }
    Dense {
        bytes,
        count: 8_000,
    }
}

fn write(store: &mut Store, dense: &Dense, second: u64) -> Result<(), Error> {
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
            listed: dense.count,
            ..Coverage::default()
        },
        count: dense.count,
        rows: &dense.bytes,
    }];
    let sample = Sample {
        place,
        sampled_ns: now.continuous_ns,
        interval,
        processes: &processes,
    };

    store.save_minute(&store.enroll()?, &now, &[sample])
}

fn fill(store: &mut Store, dense: &Dense) -> u64 {
    for minute in 0..320 {
        let second = minute * 60 + 1;
        match write(store, dense, second) {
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
    let dense = dense_files();
    let refused = fill(&mut store, &dense);
    let paths = scratch.0.join("trial-paths");
    let size = allocated(&paths);
    assert!((126 * MIB..128 * MIB).contains(&size), "{size} bytes");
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
    write(&mut store, &dense, next).unwrap();
    store.revoke().unwrap();

    assert_eq!(prior.count, 480);
    assert_eq!(gap, Err(Error::Missing));
    assert_eq!(std::fs::read_dir(paths).unwrap().count(), 0);
}

#[test]
fn a_socket_archive_is_full_at_half_the_room_open_files_get() {
    // Goal: a larger limit for open files leaves the one for sockets as it was.
    // Method: fill with hard-to-compress addresses until a minute is refused.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Network, GRANT, &at(1)).unwrap();

    fill(&mut store, &dense_sockets());

    let size = allocated(&scratch.0.join("trial-peers"));
    assert!((62 * MIB..64 * MIB).contains(&size), "{size} bytes");
}
