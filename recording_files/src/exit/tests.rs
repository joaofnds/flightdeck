use super::*;

const MEASURED: [u8; 16] = [15, 3, 9, 4, 8, 1, 0, 12, 0, 200, 1, 100, 7, 0, 1, 1];

const VERIFIED: FinalCPU = FinalCPU {
    user_ns: Some(200),
    system_ns: Some(100),
    start_awake_ns: Some(7),
};

const EXIT: ExitEvidence = ExitEvidence {
    watched_unique_id: NonZeroU64::new(9),
    pid_version: Some(2),
    parent: Some(Parent {
        unique_id: NonZeroU64::new(8).unwrap(),
        original_pid_version: -1,
    }),
    exit_awake_ns: Ok(12),
    cpu: ExitCPU::Verified(VERIFIED),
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
            cpu: ExitCPU::Verified(FinalCPU {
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
        cpu: ExitCPU::Verified(FinalCPU {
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
        cpu: ExitCPU::Unavailable(FinalCPUUnavailable::UsageRefused),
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
        cpu: ExitCPU::Unavailable(FinalCPUUnavailable::Creation(ProgramUnavailable::Changed)),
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
        ExitCPU::Unavailable(FinalCPUUnavailable::UnverifiedWatch)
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
        cpu: ExitCPU::Unavailable(FinalCPUUnavailable::DifferentCreation),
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
    let exit = ExitEvidence {
        cpu: ExitCPU::Verified(FinalCPU {
            start_awake_ns: None,
            ..VERIFIED
        }),
        ..EXIT
    };
    let identity = crate::second::ProcessIdentity {
        pid: 3,
        unique_id: 9,
        pid_version: 2,
        start_awake_ns: 17,
    };

    let result = exit.check_event(&identity, true, 1, 1);

    assert_eq!(result, Err(Refusal));
}

/// A matched exit whose final read failed after an earlier read saw 200 and 100 ns.
const MINIMUM: [u8; 13] = [12, 1, 9, 4, 1, 14, 9, 200, 1, 100, 0, 1, 1];

const MINIMUM_EXIT: ExitEvidence = ExitEvidence {
    watched_unique_id: NonZeroU64::new(9),
    pid_version: Some(2),
    parent: None,
    exit_awake_ns: Err(ExitTimeUnavailable::Unread),
    cpu: ExitCPU::Minimum {
        user_ns: 200,
        system_ns: 100,
        reason: FinalCPUUnavailable::UsageGone,
    },
    image: Ok(Image {
        first_tick: 1,
        last_tick: 1,
    }),
};

/// A watch whose creation read failed, so only the watch backs the minimum.
const UNMATCHED_MINIMUM: [u8; 10] = [9, 0, 9, 1, 14, 13, 3, 5, 6, 4];

#[test]
fn a_minimum_keeps_the_observed_cpu_apart_from_the_final_counters() {
    // Goal: decode the published minimum layout independently of the writer.
    // Method: read the literal bytes of a matched exit whose final usage read found it gone.
    let mut cursor = Cursor::new(&MINIMUM);

    let result = ExitEvidence::read(&mut cursor);

    assert_eq!(result, Ok(MINIMUM_EXIT));
    assert!(cursor.is_empty());
}

#[test]
fn a_minimum_uses_the_same_layout_in_both_files() {
    // Goal: keep minimum bytes stable between writes and across versions.
    // Method: encode the same literal example the reader decodes.
    let mut bytes = [0; MINIMUM.len()];

    MINIMUM_EXIT.write(&mut Writer::new(&mut bytes)).unwrap();

    assert_eq!(bytes, MINIMUM);
}

#[test]
fn a_minimum_keeps_the_detail_of_a_failed_creation_read() {
    // Goal: a minimum carries the same failure detail as an unavailable reading.
    // Method: read a watch whose creation read found the process gone, with zero minimums.
    let mut bytes = UNMATCHED_MINIMUM;
    bytes[7] = 0;
    bytes[8] = 0;
    let expected = ExitEvidence {
        watched_unique_id: NonZeroU64::new(9),
        pid_version: None,
        parent: None,
        exit_awake_ns: Err(ExitTimeUnavailable::Unread),
        cpu: ExitCPU::Minimum {
            user_ns: 0,
            system_ns: 0,
            reason: FinalCPUUnavailable::Creation(ProgramUnavailable::Gone),
        },
        image: Err(ProgramUnavailable::Unsupported),
    };

    let result = ExitEvidence::read(&mut Cursor::new(&bytes));

    assert_eq!(result, Ok(expected));
}

#[test]
fn every_unavailable_reason_keeps_its_previous_code() {
    // Goal: the minimum tag leaves the bytes of older unavailable readings unchanged.
    // Method: write each reason with evidence it is valid under and compare its CPU bytes.
    let without_watch = ExitEvidence {
        watched_unique_id: None,
        pid_version: None,
        parent: None,
        exit_awake_ns: Err(ExitTimeUnavailable::Unread),
        cpu: ExitCPU::Unavailable(FinalCPUUnavailable::UnverifiedWatch),
        image: Err(ProgramUnavailable::Unsupported),
    };
    let watch_of_another = ExitEvidence {
        watched_unique_id: NonZeroU64::new(9),
        ..without_watch
    };
    let unwitnessed = ExitEvidence {
        exit_awake_ns: Ok(0),
        ..EXIT
    };
    let cases: [(_, _, &[u8]); 6] = [
        (FinalCPUUnavailable::UsageRefused, without_watch, &[8, 4]),
        (FinalCPUUnavailable::UsageGone, without_watch, &[9, 4]),
        (
            FinalCPUUnavailable::NoExitWitness,
            unwitnessed,
            &[10, 0, 1, 1],
        ),
        (
            FinalCPUUnavailable::UnverifiedWatch,
            without_watch,
            &[11, 4],
        ),
        (
            FinalCPUUnavailable::DifferentCreation,
            watch_of_another,
            &[12, 4],
        ),
        (
            FinalCPUUnavailable::Creation(ProgramUnavailable::Changed),
            watch_of_another,
            &[13, 5, 4],
        ),
    ];
    for (reason, evidence, expected) in cases {
        let exit = ExitEvidence {
            cpu: ExitCPU::Unavailable(reason),
            ..evidence
        };
        let mut bytes = [0; EXIT_BYTES_MAX];
        let mut writer = Writer::new(&mut bytes);

        exit.write(&mut writer).unwrap();

        let length = writer.length();
        assert_eq!(
            &bytes[length - expected.len()..length],
            expected,
            "{reason:?}"
        );
        assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Ok(exit));
    }
}

#[test]
fn the_largest_minimum_fits_in_one_payload() {
    // Goal: the minimum adds no bytes past the bound that already holds a verified exit.
    // Method: write a matched minimum with every field at its longest varint.
    let exit = ExitEvidence {
        watched_unique_id: Some(NonZeroU64::MAX),
        pid_version: Some(i32::MIN),
        parent: Some(Parent {
            unique_id: NonZeroU64::new(u64::MAX - 1).unwrap(),
            original_pid_version: i32::MAX,
        }),
        exit_awake_ns: Ok(0),
        cpu: ExitCPU::Minimum {
            user_ns: u64::MAX,
            system_ns: u64::MAX,
            reason: FinalCPUUnavailable::NoExitWitness,
        },
        image: Ok(Image {
            first_tick: u64::MAX - 1,
            last_tick: u64::MAX,
        }),
    };
    let mut bytes = [0; EXIT_BYTES_MAX];
    let mut writer = Writer::new(&mut bytes);

    exit.write(&mut writer).unwrap();

    assert!(writer.length() < EXIT_BYTES_MAX);
    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Ok(exit));
}

#[test]
fn every_truncated_minimum_is_refused() {
    // Goal: a short read cannot expose a partial minimum.
    // Method: cut both literal minimums at each byte before their end.
    for exit in [&MINIMUM[..], &UNMATCHED_MINIMUM[..]] {
        for end in 0..exit.len() {
            let result = ExitEvidence::read(&mut Cursor::new(&exit[..end]));

            assert_eq!(result, Err(Refusal), "end {end}");
        }
    }
}

#[test]
fn only_the_exact_length_preserves_a_minimum() {
    // Goal: a forged length cannot move a minimum's counters into the next record.
    // Method: exercise every possible length with enough trailing bytes for the longest one.
    let mut bytes = [0; 256];
    bytes[..MINIMUM.len()].copy_from_slice(&MINIMUM);
    for length in 0..=u8::MAX {
        bytes[0] = length;

        let result = ExitEvidence::read(&mut Cursor::new(&bytes));

        assert_eq!(result.is_ok(), length == MINIMUM[0], "length {length}");
    }
}

#[test]
fn a_minimum_with_an_unknown_high_bit_is_refused() {
    // Goal: no single-byte field of a minimum may use an unknown high bit.
    // Method: flip the high bit of each tag byte in the unmatched minimum.
    for index in [1, 3, 4, 5, 6, 9] {
        let mut bytes = UNMATCHED_MINIMUM;
        bytes[index] |= 128;

        let result = ExitEvidence::read(&mut Cursor::new(&bytes));

        assert_eq!(result, Err(Refusal), "index {index}");
    }
}

#[test]
fn a_minimum_requires_a_watched_kernel_id() {
    // Goal: a pid alone cannot attribute observed CPU to a process.
    // Method: remove the watch from the unmatched minimum.
    let mut bytes = UNMATCHED_MINIMUM;
    bytes[2] = 0;

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn a_minimum_cannot_name_a_conflicting_or_unverified_identity() {
    // Goal: CPU observed for another process never becomes this process's minimum.
    // Method: give an unmatched minimum each reason that says the watch is not this process.
    let different: &[u8] = &[8, 0, 9, 1, 14, 12, 5, 6, 4];
    let changed: &[u8] = &[9, 0, 9, 1, 14, 13, 5, 5, 6, 4];
    let unverified: &[u8] = &[8, 0, 9, 1, 14, 11, 5, 6, 4];
    let unwatched: &[u8] = &[8, 0, 0, 1, 14, 11, 5, 6, 4];
    for bytes in [different, changed, unverified, unwatched] {
        let result = ExitEvidence::read(&mut Cursor::new(bytes));

        assert_eq!(result, Err(Refusal), "bytes {bytes:?}");
    }
}

#[test]
fn an_unmatched_minimum_cannot_hide_a_changed_creation_behind_its_usage_reason() {
    // Goal: a gone usage read cannot carry CPU from a watch whose creation read changed.
    // Method: give an unmatched gone minimum the changed image that only its creation read writes.
    let bytes = [8, 0, 9, 1, 14, 9, 5, 6, 5];
    let mut unsupported = bytes;
    unsupported[8] = 4;
    assert!(ExitEvidence::read(&mut Cursor::new(&unsupported)).is_ok());

    let result = ExitEvidence::read(&mut Cursor::new(&bytes));

    assert_eq!(result, Err(Refusal));
}

#[test]
fn a_failed_final_read_minimum_cannot_have_a_native_exit_clock() {
    // Goal: a minimum keeps every rule of the failure it records.
    // Method: give the matched minimum the measured exit clock its gone read could not take.
    let bytes = [13, 1, 9, 4, 0, 12, 14, 9, 200, 1, 100, 0, 1, 1];

    assert_eq!(ExitEvidence::read(&mut Cursor::new(&bytes)), Err(Refusal));
}

#[test]
fn a_minimum_cannot_nest_another_cpu_tag() {
    // Goal: the reason after a minimum tag is a failure, never counters or another minimum.
    // Method: replace the reason with each verified mask and with the minimum tag itself.
    for tag in [0, 7, 14, 15] {
        let mut bytes = MINIMUM;
        bytes[6] = tag;

        let result = ExitEvidence::read(&mut Cursor::new(&bytes));

        assert_eq!(result, Err(Refusal), "tag {tag}");
    }
}

#[test]
fn a_minimum_counter_past_u64_is_refused() {
    // Goal: an overlong varint cannot wrap into a smaller minimum.
    // Method: replace the user minimum with eleven continuation bytes' worth of value.
    let mut bytes = [0; 22];
    bytes[1..7].copy_from_slice(&MINIMUM[1..7]);
    bytes[7..17].copy_from_slice(&[255, 255, 255, 255, 255, 255, 255, 255, 255, 2]);
    bytes[17..21].copy_from_slice(&MINIMUM[9..]);
    bytes[0] = 20;

    assert_eq!(
        ExitEvidence::read(&mut Cursor::new(&bytes[..21])),
        Err(Refusal)
    );
}

#[test]
fn the_writer_refuses_an_unwatched_minimum_before_emitting_any_bytes() {
    // Goal: the writer holds a minimum to the rules the reader enforces.
    // Method: drop the watch from an otherwise unverified minimum.
    let exit = ExitEvidence {
        watched_unique_id: None,
        pid_version: None,
        parent: None,
        image: Err(ProgramUnavailable::Unsupported),
        cpu: ExitCPU::Minimum {
            user_ns: 1,
            system_ns: 1,
            reason: FinalCPUUnavailable::UnverifiedWatch,
        },
        ..MINIMUM_EXIT
    };
    let mut bytes = [0; EXIT_BYTES_MAX];
    let mut writer = Writer::new(&mut bytes);

    let result = exit.write(&mut writer);

    assert_eq!(result, Err(Refusal));
    assert_eq!(writer.length(), 0);
}
