use super::*;

const MEASURED: [u8; 16] = [15, 3, 9, 4, 8, 1, 0, 12, 0, 200, 1, 100, 7, 0, 1, 1];

const EXIT: ExitEvidence = ExitEvidence {
    watched_unique_id: NonZeroU64::new(9),
    pid_version: Some(2),
    parent: Some(Parent {
        unique_id: NonZeroU64::new(8).unwrap(),
        original_pid_version: -1,
    }),
    exit_awake_ns: Ok(12),
    cpu: Ok(FinalCPU {
        user_ns: Some(200),
        system_ns: Some(100),
        start_awake_ns: Some(7),
    }),
    image: Ok(Image {
        first_tick: 1,
        last_tick: 1,
    }),
};

#[test]
fn an_exit_keeps_the_counters_and_the_image_that_was_observed() {
    // Goal: decode the published layout independently of the writer.
    // Method: read the literal bytes of a matched exit with one image observation.
    let mut cursor = Cursor::new(&MEASURED);

    let result = ExitEvidence::read(&mut cursor);

    assert_eq!(result, Ok(EXIT));
    assert!(cursor.is_empty());
}

#[test]
fn an_exit_uses_the_same_layout_in_both_files() {
    // Goal: keep exit bytes stable between writes and across versions.
    // Method: encode the same literal example the reader decodes.
    let mut bytes = [0; MEASURED.len()];

    EXIT.write(&mut Writer::new(&mut bytes)).unwrap();

    assert_eq!(bytes, MEASURED);
}

#[test]
fn all_eight_combinations_of_overflow_keep_the_other_fields_including_zeros() {
    // Goal: a single overflow only removes that reading.
    // Method: start with three zero readings and generate every subset of missing fields.
    for mask in 0_u8..8 {
        let exit = ExitEvidence {
            exit_awake_ns: Err(ExitTimeUnavailable::Overflow),
            cpu: Ok(FinalCPU {
                user_ns: (mask & 1 == 0).then_some(0),
                system_ns: (mask & 2 == 0).then_some(0),
                start_awake_ns: (mask & 4 == 0).then_some(0),
            }),
            ..EXIT
        };
        let mut bytes = [0; EXIT_BYTES_MAX];

        exit.write(&mut Writer::new(&mut bytes)).unwrap();

        assert_eq!(bytes[7], mask);
        assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Ok(exit));
    }
}

#[test]
fn the_largest_exit_fits_in_one_payload() {
    // Goal: the bound holds even at the limits of each integer type.
    // Method: choose values that all require the longest possible varints.
    let exit = ExitEvidence {
        watched_unique_id: Some(NonZeroU64::MAX),
        pid_version: Some(i32::MIN),
        parent: Some(Parent {
            unique_id: NonZeroU64::new(u64::MAX - 1).unwrap(),
            original_pid_version: i32::MAX,
        }),
        exit_awake_ns: Ok(u64::MAX),
        cpu: Ok(FinalCPU {
            user_ns: Some(u64::MAX),
            system_ns: Some(u64::MAX),
            start_awake_ns: Some(u64::MAX - 1),
        }),
        image: Ok(Image {
            first_tick: u64::MAX - 1,
            last_tick: u64::MAX,
        }),
    };
    let mut bytes = [0; EXIT_BYTES_MAX];
    let mut writer = Writer::new(&mut bytes);

    exit.write(&mut writer).unwrap();

    assert_eq!(writer.length(), EXIT_BYTES_MAX);
    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Ok(exit));
}

#[test]
fn a_refused_usage_read_keeps_the_matched_parent_and_program() {
    // Goal: unavailable counters do not discard independent observations.
    // Method: read a matched creation whose usage and clock are absent.
    let bytes = [10, 3, 9, 4, 8, 1, 1, 8, 0, 1, 1];
    let expected = ExitEvidence {
        cpu: Err(FinalCPUUnavailable::UsageRefused),
        exit_awake_ns: Err(ExitTimeUnavailable::Unread),
        ..EXIT
    };

    let result = ExitEvidence::read(&mut Cursor::new(&bytes));

    assert_eq!(result, Ok(expected));
}

#[test]
fn a_failed_creation_read_keeps_the_watch_and_both_failure_reasons() {
    // Goal: distinguish a failed identity check from a failed path lookup.
    // Method: read a changed creation with its program withheld as unsupported.
    let bytes = [6, 0, 9, 1, 13, 5, 4];
    let expected = ExitEvidence {
        watched_unique_id: NonZeroU64::new(9),
        pid_version: None,
        parent: None,
        exit_awake_ns: Err(ExitTimeUnavailable::Unread),
        cpu: Err(FinalCPUUnavailable::Creation(ProgramUnavailable::Changed)),
        image: Err(ProgramUnavailable::Unsupported),
    };

    let result = ExitEvidence::read(&mut Cursor::new(&bytes));

    assert_eq!(result, Ok(expected));
}

#[test]
fn only_the_exact_length_preserves_an_exit_and_the_next_record() {
    // Goal: a forged length cannot swallow following bytes or split a field.
    // Method: exercise every possible length with enough trailing bytes for the longest one.
    let mut bytes = [0; 256];
    bytes[..MEASURED.len()].copy_from_slice(&MEASURED);
    for length in 0..=u8::MAX {
        bytes[0] = length;
        let mut cursor = Cursor::new(&bytes);

        let result = ExitEvidence::read(&mut cursor);

        assert_eq!(result.is_ok(), length == MEASURED[0], "length {length}");
    }
}

#[test]
fn every_truncated_exit_is_refused() {
    // Goal: a short read cannot expose partial evidence.
    // Method: cut the literal exit at each byte before its end.
    for end in 0..MEASURED.len() {
        let result = ExitEvidence::read(&mut Cursor::new(&MEASURED[..end]));

        assert_eq!(result, Err(Refusal), "end {end}");
    }
}

#[test]
fn an_unrecognized_tag_or_flag_is_refused() {
    // Goal: no single-byte field in this exit may use an unknown high bit.
    // Method: flip the high bit of each byte in a short exit with an unverified watch.
    let exit = [5, 0, 0, 1, 11, 2];
    assert_eq!(
        ExitEvidence::read(&mut Cursor::new(&exit)).unwrap().cpu,
        Err(FinalCPUUnavailable::UnverifiedWatch)
    );

    for (index, tag) in exit.iter().enumerate() {
        let mut bytes = exit;
        bytes[index] = tag | 128;

        assert_eq!(
            ExitEvidence::read(&mut Cursor::new(&bytes)),
            Err(Refusal),
            "index {index}"
        );
    }
}

#[test]
fn a_parent_cannot_have_a_zero_kernel_id() {
    // Goal: a relationship always identifies a specific parent process.
    // Method: replace only the parent's ID in the literal fixture.
    let mut bytes = MEASURED;
    bytes[4] = 0;

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn the_reader_requires_a_matching_watch_for_lifetime_cpu() {
    // Goal: a pid version cannot establish identity alone.
    // Method: remove the watch while keeping the observed version and counters.
    let mut bytes = MEASURED;
    bytes[2] = 0;

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn the_reader_requires_an_exit_witness_for_lifetime_cpu() {
    // Goal: a live usage read gives no final counters.
    // Method: substitute a measured zero for the exit clock.
    let mut bytes = MEASURED;
    bytes[7] = 0;

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn the_reader_refuses_a_reversed_image_interval() {
    // Goal: a program cannot be last seen earlier than it was first seen.
    // Method: move the first tick past the last one.
    let mut bytes = MEASURED;
    bytes[14] = 2;

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn an_unmatched_watch_cannot_claim_a_parent() {
    // Goal: retain no relationship to a replacement process at the same pid.
    // Method: read a changed creation with only the parent flag set.
    let bytes = [7, 2, 9, 8, 1, 1, 12, 5];

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn an_unmatched_watch_cannot_claim_an_image() {
    // Goal: retain no program read for another process.
    // Method: give a changed creation the interval of a successful path read.
    let bytes = [7, 0, 9, 1, 12, 0, 1, 1];

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn the_writer_refuses_contradictory_evidence_before_emitting_any_bytes() {
    // Goal: a failed measurement cannot claim that a matching watch changed.
    // Method: supply different-creation status with a matched version.
    let exit = ExitEvidence {
        cpu: Err(FinalCPUUnavailable::DifferentCreation),
        ..EXIT
    };
    let mut bytes = [0; EXIT_BYTES_MAX];
    let mut writer = Writer::new(&mut bytes);

    let result = exit.write(&mut writer);

    assert_eq!(result, Err(Refusal));
    assert_eq!(writer.length(), 0);
}

#[test]
fn the_child_cannot_be_its_own_parent() {
    // Goal: a parent must identify another process.
    // Method: change the parent to the watched kernel ID.
    let mut bytes = MEASURED;
    bytes[4] = 9;

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn a_process_cannot_exit_before_it_starts() {
    // Goal: an impossible lifetime cannot verify CPU.
    // Method: move only the exit before the start on the same awake clock.
    let mut bytes = MEASURED;
    bytes[7] = 6;

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn a_failed_final_read_cannot_have_a_native_exit_clock() {
    // Goal: the clock and counters come from the same call.
    // Method: combine a measured exit with a gone status.
    let bytes = [11, 3, 9, 4, 8, 1, 0, 12, 9, 0, 1, 1];

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn start_overflow_cannot_hide_a_contradictory_live_start() {
    // Goal: a start observed while alive still bounds the measured exit.
    // Method: omit the final start and put the known start past the exit.
    let mut exit = EXIT;
    exit.cpu.as_mut().unwrap().start_awake_ns = None;
    let identity = crate::second::ProcessIdentity {
        pid: 3,
        unique_id: 9,
        pid_version: 2,
        start_awake_ns: 17,
    };

    let result = exit.check_event(&identity, true, 1, 1);

    assert_eq!(result, Err(Refusal));
}
