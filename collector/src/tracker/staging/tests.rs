use super::*;

#[test]
fn a_block_refuses_bytes_past_the_last_indexed_event() {
    // Index just the first of two valid execs so neither decoder can rely on a bad tag.
    let records = Records {
        lengths: &[3],
        bytes: &[EXEC, 2, 0, EXEC, 4, 0],
    };

    let result = records.visit(|_| {});

    assert_eq!(result, Err(Refusal));
}

fn encode(output: &mut Vec<u8>, event: &Event, identity: &EventIdentity) {
    let mut scratch = [0; BYTES_MAX];
    let length = encode_into(event, identity, &mut scratch).unwrap();
    output.extend_from_slice(&scratch[..length]);
}

#[test]
fn a_full_width_exit_fits_in_one_record() {
    // Give each counter, creation, watch and time its longest encoding.
    let EventObservation { event, identity } = full_width_exit();
    let mut buffer = [0; BYTES_MAX];

    let length = encode_into(&event, &identity, &mut buffer).unwrap();

    let restored = decode(&buffer[..length]).unwrap();
    assert_eq!(restored.event, event);
    assert_eq!(restored.identity, identity);
    let other = EventIdentity {
        pid: identity.pid - 1,
        ..identity
    };
    assert_eq!(encode_into(&event, &other, &mut buffer), Err(Refusal));
}

fn full_width_exit() -> EventObservation {
    let pid = crate::processes::PID_MAX;
    let event = Event::Exit {
        pid,
        noticed: Noticed::OnExit,
        last: Ok(Usage {
            awake_ns_at_start: u64::MAX,
            user_ns: u64::MAX,
            system_ns: u64::MAX,
            energy_nj: u64::MAX,
            instructions: u64::MAX,
            super_instructions: u64::MAX,
            cycles: u64::MAX,
            idle_wakeups: u64::MAX,
            interrupt_wakeups: u64::MAX,
            pageins: u64::MAX,
            resident_bytes: u64::MAX,
            footprint_bytes: u64::MAX,
            disk_read_bytes: u64::MAX,
            disk_written_bytes: u64::MAX,
        }),
    };
    let identity = EventIdentity {
        pid,
        creation: EventCreation::Exit(ExitSource {
            creation: Ok(ProcessCreation {
                unique_id: u64::MAX,
                pid_version: i32::MIN,
            }),
            parent: Some(Parent {
                unique_id: NonZeroU64::MAX,
                original_pid_version: i32::MAX,
            }),
            watched_unique_id: Some(u64::MAX),
            exit_awake_ns: Ok(u64::MAX),
            overflow: UsageOverflow {
                start: false,
                user: true,
                system: true,
            },
        }),
    };
    EventObservation { event, identity }
}

#[test]
fn a_stalled_reader_keeps_every_full_width_exit_across_a_sample_cut() {
    // At 3,000 arrivals every 9 ms, 26 groups cover 220 ms including both edges.
    let exit = full_width_exit();
    stalled_reader(78_000, |_| &exit);
}

#[test]
fn a_stalled_reader_keeps_a_whole_burst_averaging_up_to_48_bytes() {
    // One long exit followed by three short execs.
    let exit = full_width_exit();
    let exec = EventObservation::from(Event::Exec { pid: 1 });
    let mut group = Vec::new();
    for record in [&exit, &exec, &exec, &exec] {
        encode(&mut group, &record.event, &record.identity);
    }
    assert!(group.len() <= 4 * 48);

    stalled_reader(300_000, |i| if i % 4 == 0 { &exit } else { &exec });
}

fn stalled_reader<'a>(burst: usize, arrival: impl Fn(usize) -> &'a EventObservation) {
    use crate::tracker::stream::{BLOCK_EVENTS, journal};
    // Start with one full block in the queue and another one event short.
    // Split the burst after 9,000 more, leaving both sides of the cut partial.
    let (mut capture, mut blocks) = journal();
    let previous = full_width_exit();
    let backlog = 2 * BLOCK_EVENTS - 1;
    let total = backlog + burst;
    let expected = |i| {
        if i < backlog {
            &previous
        } else {
            arrival(i - backlog)
        }
    };
    let mut seen = 0;

    let calls = crate::allocator_count::allocator_calls_in(|| {
        for pass in 0..2 {
            for range in [0..backlog + 9_000, backlog + 9_000..total] {
                let count = range.len();
                for i in range {
                    capture.observe(expected(i)).unwrap();
                }
                let interval = capture.cut().unwrap();
                assert_eq!(interval.dropped_exits, 0);
                assert_eq!(interval.dropped_execs, 0);
                assert_eq!(
                    interval.through - interval.before,
                    crate::u64_from_usize(count)
                );
            }
            for _ in 0..=total.div_ceil(BLOCK_EVENTS) {
                let next = blocks
                    .try_read(|first, records| {
                        assert_eq!(first, crate::u64_from_usize(seen + 1));
                        records
                            .visit(|event| {
                                assert_eq!(event, expected(seen - pass * total));
                                seen += 1;
                            })
                            .unwrap();
                    })
                    .unwrap();
                if next.is_none() {
                    break;
                }
            }
            assert_eq!(seen, (pass + 1) * total);
        }
    });
    assert_eq!(calls, 0);
}

#[test]
fn exhausting_bytes_mid_block_keeps_the_gap_when_storage_resumes() {
    use crate::tracker::stream::{BLOCK_EVENTS, journal};
    let (mut capture, mut blocks) = journal();
    let exit = full_width_exit();
    for _ in 0..110_000 {
        capture.observe(&exit).unwrap();
    }
    // Return just one block before the next observation in this same interval.
    let mut seen = blocks
        .try_read(|first, records| {
            assert_eq!(first, 1);
            assert_eq!(records.lengths.len(), BLOCK_EVENTS);
            crate::u64_from_usize(BLOCK_EVENTS)
        })
        .unwrap()
        .unwrap();
    capture.observe(&exit).unwrap();
    let interval = capture.cut().unwrap();

    assert!(interval.dropped_exits > 0);
    assert_eq!(interval.through, 110_001);
    for _ in 0..110_000_usize.div_ceil(BLOCK_EVENTS) {
        let next = blocks
            .try_read(|first, records| {
                if first == 110_001 {
                    assert_eq!(seen + interval.dropped_exits, 110_000);
                    assert_eq!(records.lengths.len(), 1);
                } else {
                    assert_eq!(first, seen + 1);
                }
                seen += crate::u64_from_usize(records.lengths.len());
                first
            })
            .unwrap()
            .unwrap();
        if next == 110_001 {
            return;
        }
    }
    panic!("the observation after storage resumed was lost");
}

#[test]
fn restores_each_exit_reading_without_allocating() {
    // Distinguish every counter and keep the watch separate from the final creation.
    let mut output = Vec::with_capacity(BYTES_MAX);
    let expected = EventObservation {
        event: Event::Exit {
            pid: 64_000,
            noticed: Noticed::OnExit,
            last: Ok(Usage {
                awake_ns_at_start: 1,
                user_ns: 2,
                system_ns: 3,
                energy_nj: 4,
                instructions: 5,
                super_instructions: 6,
                cycles: 7,
                idle_wakeups: 8,
                interrupt_wakeups: 9,
                pageins: 10,
                resident_bytes: 11,
                footprint_bytes: 12,
                disk_read_bytes: 13,
                disk_written_bytes: u64::MAX,
            }),
        },
        identity: EventIdentity {
            pid: 64_000,
            creation: EventCreation::Exit(ExitSource {
                creation: Ok(ProcessCreation {
                    unique_id: 17,
                    pid_version: i32::MIN,
                }),
                parent: Some(Parent {
                    unique_id: NonZeroU64::MAX,
                    original_pid_version: -8,
                }),
                watched_unique_id: Some(0),
                exit_awake_ns: Ok(123_456_789),
                overflow: UsageOverflow {
                    start: true,
                    user: false,
                    system: true,
                },
            }),
        },
    };

    let calls = crate::allocator_count::allocator_calls_in(|| {
        encode(&mut output, &expected.event, &expected.identity);
        assert_eq!(
            membership(&output).unwrap(),
            Some(Change {
                pid: 64_000,
                read: true,
                start: None
            })
        );
        let bytes = output.as_slice();
        assert_eq!(decode(bytes).unwrap(), expected);
    });

    assert_eq!(calls, 0);
}

#[test]
fn restores_programs_in_order_across_an_exec() {
    // Change the observed program from measured to unavailable while preserving the creation.
    let mut output = Vec::with_capacity(2 * BYTES_MAX);
    let creation = ProcessCreation {
        unique_id: 45,
        pid_version: 1,
    };
    let start = EventObservation {
        event: Event::Start {
            pid: 72,
            coalition: Some(987_654_321),
        },
        identity: EventIdentity {
            pid: 72,
            creation: EventCreation::Program(
                ProcessIdentity::Measured {
                    creation,
                    program: ProgramReference::entry(u32::MAX),
                },
                None,
            ),
        },
    };
    let exec = EventObservation {
        event: Event::Exec { pid: 72 },
        identity: EventIdentity {
            pid: 72,
            creation: EventCreation::Program(
                ProcessIdentity::Unavailable {
                    creation: Some(ProcessCreation {
                        pid_version: 2,
                        ..creation
                    }),
                    reason: IdentityUnavailable::Exhausted,
                },
                Some(Parent {
                    unique_id: NonZeroU64::MIN,
                    original_pid_version: -1,
                }),
            ),
        },
    };

    encode(&mut output, &start.event, &start.identity);
    assert_eq!(
        membership(&output).unwrap(),
        Some(Change {
            pid: 72,
            read: false,
            start: Some((987_654_321, Some(creation)))
        })
    );
    let offset = output.len();
    encode(&mut output, &exec.event, &exec.identity);
    assert_eq!(membership(&output[offset..]).unwrap(), None);
    let bytes = output.as_slice();

    assert_eq!(decode(&bytes[..offset]).unwrap(), start);
    assert_eq!(decode(&bytes[offset..]).unwrap(), exec);
}

#[test]
fn an_unavailable_program_can_still_name_a_coalition_member() {
    // The creation survived the failed program lookup.
    let creation = ProcessCreation {
        unique_id: 45,
        pid_version: 2,
    };
    let event = Event::Start {
        pid: 72,
        coalition: Some(0),
    };
    let identity = EventIdentity {
        pid: 72,
        creation: EventCreation::Program(
            ProcessIdentity::Unavailable {
                creation: Some(creation),
                reason: IdentityUnavailable::Exhausted,
            },
            None,
        ),
    };
    let mut output = Vec::with_capacity(BYTES_MAX);
    encode(&mut output, &event, &identity);

    assert_eq!(
        membership(&output).unwrap(),
        Some(Change {
            pid: 72,
            read: false,
            start: Some((0, Some(creation)))
        })
    );
    assert_eq!(
        decode(&output).unwrap(),
        EventObservation { event, identity }
    );
}

#[test]
fn rejects_every_incomplete_exit() {
    // Cut an exit with missing readings at each byte and retry with the full record.
    let mut output = Vec::with_capacity(BYTES_MAX);
    let expected = EventObservation {
        event: Event::Exit {
            pid: 1234,
            noticed: Noticed::AlreadyExited,
            last: Err(Unreadable::Gone),
        },
        identity: EventIdentity {
            pid: 1234,
            creation: EventCreation::Exit(ExitSource {
                creation: Err(IdentityUnavailable::Changed),
                parent: None,
                watched_unique_id: None,
                exit_awake_ns: Err(ExitTimeUnavailable::Overflow),
                overflow: UsageOverflow::default(),
            }),
        },
    };
    encode(&mut output, &expected.event, &expected.identity);

    for length in 0..output.len() {
        let prefix = &output[..length];
        assert_eq!(decode(prefix).unwrap_err(), Refusal, "cut at {length}");
    }

    assert_eq!(decode(&output).unwrap(), expected);
    assert_eq!(
        membership(&output).unwrap(),
        Some(Change {
            pid: 1234,
            read: false,
            start: None
        })
    );
}

#[test]
fn rejects_an_unknown_event_kind() {
    // Replace the kind of a complete start so a short input cannot explain the refusal.
    let mut output = Vec::with_capacity(BYTES_MAX);
    let event = Event::Start {
        pid: 42,
        coalition: None,
    };
    let identity = EventIdentity {
        pid: 42,
        creation: EventCreation::NotApplicable,
    };
    encode(&mut output, &event, &identity);
    assert_eq!(
        decode(&output).unwrap(),
        EventObservation { event, identity }
    );
    assert_eq!(
        membership(&output).unwrap(),
        Some(Change {
            pid: 42,
            read: false,
            start: None
        })
    );

    output[0] = u8::MAX;

    assert_eq!(decode(&output).unwrap_err(), Refusal);
    assert_eq!(membership(&output), Err(Refusal));
}

#[test]
fn rejects_a_record_with_trailing_bytes() {
    // A corrupt length must not consume the next event.
    let bytes = [EXEC, 2, 0, 1];

    assert_eq!(decode(&bytes), Err(Refusal));
}

#[test]
fn refuses_a_pid_outside_the_history_table() {
    // A staged PID must fit the table even when its integer encoding is valid.
    let bytes = [EXEC, 1, 0];

    assert_eq!(decode(&bytes), Err(Refusal));
    assert_eq!(membership(&bytes), Err(Refusal));
}

#[test]
fn a_block_refuses_programs_outside_the_run_before_resolving_the_event() {
    // Put the first out-of-range program before a short exec. Neither can reach the page.
    let records = Records {
        lengths: &[9, 2],
        bytes: &[EXEC, 2, 1, 1, 2, 0xc1, 0, 0, 0, EXEC, 4],
    };
    let mut seen = 0;
    let result = records.visit(|_| seen += 1);

    assert_eq!(result, Err(Refusal));
    assert_eq!(seen, 0);
}

#[test]
fn a_block_keeps_the_last_program_in_the_run() {
    // Resolve the high end of the run's program table, including the final slot.
    let records = Records {
        lengths: &[9],
        bytes: &[EXEC, 2, 1, 1, 2, 0xc0, 0xff, 0xff, 0],
    };
    let mut seen = 0;

    records.visit(|_| seen += 1).unwrap();
    assert_eq!(seen, 1);
}
