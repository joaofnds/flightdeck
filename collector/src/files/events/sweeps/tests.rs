use super::*;
use crate::allocator_count::allocator_calls_in;
use crate::files::tests::process;

#[test]
fn uneven_readings_keep_their_order_across_blocks_and_leave_no_stale_rows() {
    // Split different lengths at the same block edge, then reuse the
    // returned storage for just one PID while inspecting the gathered copy.
    let (mut pool, release) = Pool::new(12_000);
    let mut rows = Rows::new(12_000);
    let listing: Vec<i32> = (1..=12_000).collect();
    let readings: Vec<_> = (1..=1025).map(|pid| process(pid, 11)).collect();
    let identities: Vec<_> = (1..=2049)
        .map(|pid| IdentityObservation {
            pid,
            ..IdentityObservation::EMPTY
        })
        .collect();
    let swept = [(32, 32768), (64, 33210)];
    let interval = Interval {
        before: 32768,
        through: 33210,
        ..Interval::default()
    };

    let calls = allocator_calls_in(|| {
        let first = pool
            .capture(&readings, &identities, &listing, &swept, &interval)
            .unwrap();
        rows.gather(&first);
        release.try_send(first).unwrap();
        let next = pool.capture(&[], &[], &[37], &[], &interval).unwrap();

        assert_eq!(rows.processes, readings);
        assert_eq!(rows.identities, identities);
        assert_eq!(rows.listing, listing);
        assert_eq!(
            rows.swept,
            [
                SweptChunk {
                    last_pid: 32,
                    events_admitted: 0
                },
                SweptChunk {
                    last_pid: 64,
                    events_admitted: 442
                },
            ]
        );
        rows.gather(&next);
        release.try_send(next).unwrap();
    });

    assert_eq!(calls, 0);
    assert_eq!(rows.listing, [37]);
    assert!(rows.processes.is_empty());
    assert!(rows.identities.is_empty());
    assert!(rows.swept.is_empty());
}
