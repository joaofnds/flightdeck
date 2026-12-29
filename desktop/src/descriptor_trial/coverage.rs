//! Pair a controlled child's ordinary samples with scripted Internet observations.
//! Keep the real file history separate so one incomplete list cannot mask the other.
use super::{Appender, History, Samples, Source, Store, Timebase, current_time, descriptors, io};
use recording_files::lifecycle::sensitive::descriptors::{
    Coverage, Detail,
    minutes::{Interval, Observation, Sample},
    rows,
};
use std::path::Path;

pub(super) fn capture<const N: usize>(
    root: &Path,
    appender: &mut Appender,
    files: &mut descriptors::Trial<N>,
) -> io::Result<History> {
    let &[Ok(identity)] = files.enrollment() else {
        return Err(io::Error::other("expected one controlled child"));
    };
    let mut store = Store::allow_minutes(root, Source::Network, &current_time()?)
        .map_err(|_| io::Error::other("cannot start coverage archive"))?;
    let grant = store
        .enroll_minutes()
        .map_err(|_| io::ErrorKind::PermissionDenied)?;
    let mut history = History::default();
    let mut samples = Samples::new(Timebase::read()?)?;
    for tick in 1..=4 {
        samples.take(appender, files, &mut history, tick, None)?;
        let place = descriptors::place_of(appender.position(tick), &samples.second)
            .ok_or_else(|| io::Error::other("missing coverage tick"))?;
        let sampled_ns = samples.second.tick.continuous_ns;
        let mut bytes = Vec::with_capacity(64);
        let coverage = capture_list(tick, &mut bytes);
        let observation = Observation {
            identity,
            coverage,
            count: u32::from(!bytes.is_empty()),
            rows: &bytes,
        };
        let sample = Sample {
            place,
            sampled_ns,
            interval: Interval {
                first_ns: sampled_ns,
                last_ns: sampled_ns,
            },
            processes: &[observation],
        };
        store
            .save_minute(&grant, &current_time()?, &[sample])
            .map_err(|_| io::Error::other("cannot save coverage tick"))?;
    }
    samples.collector.stop_following()?;
    Ok(history)
}

fn capture_list(tick: u64, bytes: &mut Vec<u8>) -> Coverage {
    let mut scan = Coverage::default();
    match tick {
        1 => {}
        2 => {
            scan.listed = 1;
            scan.denied = 1;
        }
        3 => {
            scan.listed = 2;
            scan.missed = 1;
            let listener = Detail::Internet {
                local: ([127, 0, 0, 1], 12345).into(),
                peer: None,
                transport: 6,
                state: Some(1),
            };
            assert!(rows::append(bytes, 64, 9, listener));
        }
        4 => {
            scan.listed = 8193;
            scan.truncated = true;
        }
        _ => unreachable!(),
    }
    scan
}
