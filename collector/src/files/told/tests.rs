use super::{LINE_BYTES_MAX, Progress, Reason};

#[test]
fn progress_fits_one_pipe_write_without_allocating() {
    // Goal: Every reason and counter can travel in a single pipe write without allocating.
    // Method: Round trip the widest fields with allocator counting and leave room for a newline.
    for reason in [
        Reason::Writing,
        Reason::Recording,
        Reason::Gap,
        Reason::DiskFull,
        Reason::Reserve,
        Reason::Backlog,
        Reason::Checkpoint,
    ] {
        let appended = if reason == Reason::Recording {
            u64::MAX
        } else {
            u64::MAX.strict_sub(1)
        };
        let progress = Progress {
            sampled: u64::MAX,
            appended,
            durable: appended,
            sealed: appended,
            backlog_ns: u64::MAX,
            lost_ticks: u64::MAX,
            lost_values: u64::MAX,
            deferred: true,
            interfaces_failed: true,
            reason,
        };
        let mut buffer = [0; LINE_BYTES_MAX];

        let calls = crate::allocator_count::allocator_calls_in(|| {
            let line = progress.encode(&mut buffer);
            assert!(line.len() < LINE_BYTES_MAX);
            assert_eq!(Progress::parse(line), Some(progress));
        });

        assert_eq!(calls, 0);
    }
}

#[test]
fn progress_requires_a_complete_known_report() {
    // Goal: The reader can trust the field order and rejects corrupt or unknown reports.
    // Method: Decode a fixed report and change one field, version or delimiter at a time.
    let line = "progress 1 disk-full 7 6 5 4 3 2 1 1 0";
    let progress = Progress {
        reason: Reason::DiskFull,
        sampled: 7,
        appended: 6,
        durable: 5,
        sealed: 4,
        backlog_ns: 3,
        lost_ticks: 2,
        lost_values: 1,
        deferred: true,
        interfaces_failed: false,
    };

    assert_eq!(Progress::parse(line), Some(progress));
    assert_eq!(progress.encode(&mut [0; LINE_BYTES_MAX]), line);
    for invalid in [
        "progress 2 disk-full 7 6 5 4 3 2 1 1 0",
        "progress 1 unknown 7 6 5 4 3 2 1 1 0",
        "progress 1 recording 10 8 7 6 0 1 2 0 0",
        "progress 1 writing 7 7 5 4 3 2 1 1 0",
        "progress 1 recording 0 0 0 0 0 0 0 0 0",
        "progress 1 disk-full 7 6 5 4 3 2 1 1",
        "progress 1 disk-full 7 6 5 4 3 2 1 1 0 0",
        "progress 1 disk-full 7 6 5 4 3 2 1 2 0",
        "progress 1 disk-full 7 6 5 4 3 2 1 1 2",
        "progress 1 disk-full 7 6 5 4 3 2 +1 1 0",
        "progress 1 disk-full 7 6 5 4 18446744073709551616 2 1 1 0",
        "progress 1 disk-full 7 8 5 4 3 2 1 1 0",
        "progress 1 disk-full 7 6 7 4 3 2 1 1 0",
        "progress 1 disk-full 7 6 5 7 3 2 1 1 0",
    ] {
        assert_eq!(Progress::parse(invalid), None, "{invalid}");
    }
}
