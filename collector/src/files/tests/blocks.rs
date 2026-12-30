use super::*;
use crate::files::fill::JournalFill;
use crate::tracker::staging;

#[test]
fn the_journal_keeps_live_names_only_through_the_last_sampled_process() {
    // Exit the processes on either side of the sample limit in the next tick.
    let limit = i32::try_from(SECOND_PROCESSES_MAX).unwrap();
    let mut before = TickRead::default();
    before
        .processes
        .extend((1..limit).map(|pid| process(pid, 10)));
    let before = before
        .live(process(limit, 40), measured(creation(6, 1), 1))
        .live(process(limit + 1, 50), measured(creation(7, 1), 2));
    let now = TickRead::default()
        .exit(limit, creation(6, 1), usage(80, 0))
        .exit(limit + 1, creation(7, 1), usage(90, 0));
    let mut journal = JournalFill::for_journal(SECOND_PROCESSES_MAX + 1);
    split_at(&mut journal, &before, 1, 0, |_| {});

    let result = split_at(&mut journal, &now, 2, 1, |_| {});

    assert_eq!(result.events[0].program, 1);
    assert_eq!(result.events[1].program, PROGRAM_UNREAD);
}

#[test]
fn a_journal_exit_keeps_the_start_clock_from_the_previous_block() {
    // Repeat the exit with an overflowed start clock after returning the first block.
    let id = creation(7, 1);
    let mut read =
        TickRead::default()
            .exit(42, id, usage(100, 4))
            .exit(42, id, usage(100, u64::MAX));
    let EventCreation::Exit(source) = &mut read.event_identities[1].creation else {
        unreachable!();
    };
    source.overflow.start = true;
    let mut journal = JournalFill::for_journal(1);

    let result = split_at(&mut journal, &read, 1, 1, |_| {});

    assert!(result.processes.is_empty());
    assert_eq!(result.events[1].identity.start_awake_ns, 4);
}

#[test]
fn a_journal_exit_releases_the_previous_program_even_if_the_pid_is_still_listed() {
    // The empty final block releases the exit evidence's own reference to the program.
    let id = creation(6, 1);
    let before = TickRead::default().live(process(42, 40), measured(id, 1));
    let mut now = TickRead::default().exit(42, id, usage(88, 0));
    now.listing.push(42);
    let mut journal = JournalFill::for_journal(1);
    let first = split_at(&mut journal, &before, 1, 0, |_| {});
    assert!(first.processes.is_empty());
    assert!(journal.retained_programs().any(|program| program == 1));

    let result = split_at(&mut journal, &now, 2, 1, |_| {});

    assert_eq!(result.events[0].program, 1);
    assert_eq!(journal.retained_programs().next(), None);
}

#[test]
fn the_same_exit_after_the_sweep_keeps_one_row() {
    // Goal: a verified exit after a live reading must not repeat the process row.
    // Method: recycle the live block before delivering the exit in the same tick.
    let id = creation(42, 1);
    let read = TickRead::default()
        .live(process(42, 100), measured(id, 2))
        .swept(42)
        .exit(42, id, usage(120, 0));
    let mut run = fill();
    run.enable_exit_evidence();

    let result = split_at(&mut run, &read, 1, 0, |_| {});

    assert_eq!(result.processes.len(), 1);
    assert_eq!(result.events[0].program, 2);
}

#[test]
fn a_late_refusal_stops_the_page_after_the_last_whole_event() {
    // Let one exec reach the page, then cut the second inside its identity.
    let mut run = fill();
    let mut page = Second::new();
    let input = TickRead::default();
    let read = input.as_read();
    let number = |reference: ProgramReference| reference.number();
    run.begin_sweep(&mut page, &read, 1, &number);
    let records = staging::Records {
        lengths: &[3, 2],
        bytes: &[2, 2, 0, 2, 4],
    };

    let result = run.receive_staged(&mut page, &read, 1, records, &number);

    assert_eq!(result, Err(recording_files::Refusal));
    assert_eq!(page.events.len(), 1);
}

pub(super) fn split_at<const PROCESS_ROWS: bool>(
    run: &mut SecondFill<PROCESS_ROWS>,
    read: &TickRead,
    tick: u64,
    cut: usize,
    mut exits: impl FnMut(&[crate::files::ExitCPU]),
) -> Second {
    let mut result = Second::new();
    let mut block = Second::new();
    let read = read.as_read();
    let mut lengths = Vec::with_capacity(read.events.len());
    let mut bytes = Vec::with_capacity(read.events.len() * staging::BYTES_MAX);
    let mut record = [0; staging::ROOM_BYTES];
    let number = |reference: ProgramReference| reference.number();
    let calls = crate::allocator_count::allocator_calls_in(|| {
        run.begin_sweep(&mut block, &read, tick, &number);
        for indices in [0..cut, cut..read.events.len()] {
            lengths.clear();
            bytes.clear();
            for i in indices {
                let length =
                    staging::encode_into(&read.events[i], &read.event_identities[i], &mut record)
                        .unwrap();
                lengths.push(u8::try_from(length).unwrap());
                bytes.extend_from_slice(&record[..length]);
            }
            let records = staging::Records {
                lengths: &lengths,
                bytes: &bytes,
            };
            run.receive_staged(&mut block, &read, tick, records, &number)
                .unwrap();
            exits(run.exit_cpu());
            result.processes.append(&mut block.processes);
            result.events.append(&mut block.events);
        }
        run.finish_sweep(&read, tick, &number);
        run.fill_recording(&mut block, tick);
        result.machine.append(&mut block.machine);
    });
    assert_eq!(calls, 0);
    result
}

fn ticks_with_pid_reuse_and_execs() -> (TickRead, TickRead, TickRead) {
    let old = creation(7, 1);
    let next = creation(8, 1);
    let before = TickRead::default()
        .live(process(42, 40), measured(creation(6, 1), 1))
        .live(process(43, 50), measured(old, 2));
    let now = TickRead::default()
        .live(process(42, 100), measured(creation(6, 1), 1))
        .live(process(43, 10), measured(next, 3))
        .start(51, measured(creation(21, 1), 4))
        .swept(42)
        .exec(42, measured(creation(6, 2), 5))
        .exit(43, old, usage(70, 0))
        .swept(43)
        .exec(
            51,
            ProcessIdentity::Unavailable {
                creation: Some(creation(21, 2)),
                reason: IdentityUnavailable::Refused,
            },
        )
        .exit(51, creation(21, 2), usage(100, 0));
    let after = TickRead::default()
        .exit(42, creation(6, 2), usage(120, 0))
        .exit(43, next, usage(50, 0));
    (before, now, after)
}

#[test]
fn the_block_boundary_preserves_programs_usage_and_exit_evidence() {
    // Goal: a boundary cannot change a name, counter delta, exit or the recorder's own cost.
    // Method: compare every split of two lifetimes at a reused PID and two execs to one block.
    let (before, now, after) = ticks_with_pid_reuse_and_execs();
    let prepared = || {
        let mut run = fill_from(42);
        run.enable_exit_evidence();
        second_of(&mut run, &before, 1);
        run
    };
    let mut run = prepared();
    let whole = recording_second_of(&mut run, &now, 2);
    let mut reference = prepared();
    second_of(&mut reference, &now, 2);
    let last = second_of(&mut reference, &after, 3);

    for cut in 0..=now.events.len() {
        let mut split = prepared();
        let mut expected = run.exit_cpu();
        let current = split_at(&mut split, &now, 2, cut, |exits| {
            let (block, rest) = expected.split_at(exits.len());
            assert_eq!(exits, block, "cut {cut}");
            expected = rest;
        });
        assert!(expected.is_empty(), "cut {cut}");

        let later = second_of(&mut split, &after, 3);

        assert_eq!(current.events, whole.events, "cut {cut}");
        assert_eq!(current.processes, whole.processes, "cut {cut}");
        assert_eq!(current.machine, whole.machine, "cut {cut}");
        assert_eq!(later.events, last.events, "cut {cut}");
        assert_eq!(later.processes, last.processes, "cut {cut}");
        assert_eq!(split.exit_cpu(), reference.exit_cpu(), "cut {cut}");
    }
    assert_eq!(
        machine_value(&whole, "recording_cpu_ns"),
        Some(60 * TIME_STEP_NS)
    );
    assert_eq!(whole.events[2].program, 2);
    assert_eq!(last.events[0].program, 5);
    assert_eq!(last.events[1].program, 3);
}

#[test]
fn the_journal_preserves_exit_evidence_across_every_split_of_a_reused_pid() {
    // Compare each split to a sample with all events in one block.
    let (before, now, after) = ticks_with_pid_reuse_and_execs();
    let mut reference = fill();
    reference.enable_exit_evidence();
    second_of(&mut reference, &before, 1);
    let whole = second_of(&mut reference, &now, 2);
    let last = second_of(&mut reference, &after, 3);

    for cut in 0..=now.events.len() {
        let mut journal = JournalFill::for_journal(2);
        split_at(&mut journal, &before, 1, 0, |_| {});
        let journal_now = split_at(&mut journal, &now, 2, cut, |_| {});
        let journal_after = split_at(&mut journal, &after, 3, 0, |_| {});
        assert!(journal_now.processes.is_empty());
        assert_eq!(journal_now.events, whole.events, "cut {cut}");
        assert_eq!(journal_after.events, last.events, "cut {cut}");
        assert_eq!(journal.exit_cpu(), reference.exit_cpu(), "cut {cut}");
    }
}

#[test]
fn prior_counters_follow_the_creation_when_a_sweep_changes_order_and_size() {
    // Goal: each creation keeps the correct counters when its row number changes.
    // Method: shrink the sweep, expand it with a replacement, then miss a tick.
    let mut run = fill();
    run.enable_exit_evidence();
    let seen = |pid| measured(creation(pid, 1), 2);
    let first = TickRead::default()
        .live(process(20, 400), seen(20))
        .live(process(42, 40), seen(42));
    second_of(&mut run, &first, 1);
    let second = TickRead::default().live(process(42, 66), seen(42));
    let current = second_of(&mut run, &second, 2);
    assert_eq!(user_time(&current.processes[0]), Ok(26));
    let third = TickRead::default()
        .live(process(17, 200), seen(17))
        .live(process(23, 300), seen(23))
        .live(process(42, 2), seen(99))
        .start(56, seen(56))
        .exit(42, creation(42, 1), usage(96, 0));
    let shifted = split_at(&mut run, &third, 3, 1, |_| {});
    assert_eq!(user_time(&shifted.processes[3]), Ok(30));
    let fourth = TickRead::default().live(process(42, 8), seen(99));
    assert_eq!(
        user_time(&second_of(&mut run, &fourth, 4).processes[0]),
        Ok(6)
    );
    second_of(&mut run, &TickRead::default(), 5);
    assert!(user_time(&second_of(&mut run, &fourth, 6).processes[0]).is_err());
}

#[test]
fn an_exec_after_65536_events_takes_precedence_over_the_sweep() {
    // Goal: a long burst preserves event numbers and which name arrived last.
    // Method: deliver sixteen blocks of starts before the sweep reads a PID,
    // then an exec in its own block. Resolve the name at the next tick's exit.
    const BLOCK: usize = 4_096;
    const BLOCKS: usize = 16;
    let mut run = SecondFill::with_room(
        Room {
            cpus: 1,
            coalitions: 1,
            processes: 1,
        },
        RECORDING_PID,
    );
    let mut output = Second::new();
    let mut sweep = TickRead::default().live(process(42, 100), measured(creation(1, 1), 2));
    sweep.swept.push(SweptChunk {
        last_pid: 42,
        events_admitted: BLOCK * BLOCKS,
    });
    let exec = TickRead::default().exec(42, measured(creation(1, 2), 3));
    let number = |reference: ProgramReference| reference.number();
    let mut starts = TickRead {
        events: Vec::with_capacity(BLOCK),
        event_identities: Vec::with_capacity(BLOCK),
        ..TickRead::default()
    };

    let calls = crate::allocator_count::allocator_calls_in(|| {
        let read = sweep.as_read();
        run.begin_sweep(&mut output, &read, 1, &number);
        for block in 0..BLOCKS {
            starts.events.clear();
            starts.event_identities.clear();
            for offset in 0..BLOCK {
                let pid = i32::try_from(100 + block * BLOCK + offset).unwrap();
                starts = std::mem::take(&mut starts)
                    .start(pid, measured(creation(u64::try_from(pid).unwrap(), 1), 1));
            }
            let part = ProcessesRead {
                events: &starts.events,
                event_identities: &starts.event_identities,
                ..read
            };
            run.receive_block(&mut output, &part, 1, &number);
            assert_eq!(output.events.len(), BLOCK);
            output.clear();
        }
        let part = ProcessesRead {
            events: &exec.events,
            event_identities: &exec.event_identities,
            ..read
        };
        run.receive_block(&mut output, &part, 1, &number);
        run.finish_sweep(&read, 1, &number);
    });
    let ended = TickRead::default().exit(42, creation(1, 2), usage(120, 0));
    let later = second_of(&mut run, &ended, 2);

    assert_eq!(calls, 0);
    assert_eq!(output.events[0].number, 65_537);
    assert_eq!(later.events[0].number, 65_538);
    assert_eq!(later.events[0].program, 3);
}

#[test]
fn the_sweep_keeps_every_image_displaced_by_execs_in_several_blocks() {
    // Goal: a later exec can displace one image for each PID the sweep read.
    // Method: change more images than one event block holds, then inspect the last PID.
    let count = recording_files::bounds::SECOND_EVENTS_MAX + 1;
    let last = i32::try_from(count).unwrap();
    let mut read = TickRead::default();
    for pid in 1..=last {
        let unique = u64::try_from(pid).unwrap();
        read = read.live(process(pid, 10), measured(creation(unique, 1), 1));
    }
    read = read.swept(last);
    for pid in 1..=last {
        read = read.exec(pid, measured(creation(u64::try_from(pid).unwrap(), 2), 2));
    }
    let mut run = fill();
    let unique = u64::try_from(last).unwrap();
    let prior = TickRead::default().live(process(last, 5), measured(creation(unique, 1), 1));
    second_of(&mut run, &prior, 0);
    let mut output = Second::new();
    let number = |reference: ProgramReference| reference.number();
    let sweep = read.as_read();

    let calls = crate::allocator_count::allocator_calls_in(|| {
        run.begin_sweep(&mut output, &sweep, 1, &number);
        for (events, event_identities) in read
            .events
            .chunks(4_096)
            .zip(read.event_identities.chunks(4_096))
        {
            let block = ProcessesRead {
                events,
                event_identities,
                ..sweep
            };
            run.receive_block(&mut output, &block, 1, &number);
            output.clear();
        }
        run.finish_sweep(&sweep, 1, &number);
    });
    output.tick.tick = 1;
    run.locate(recording_files::lifecycle::AppendPosition {
        boot: 1,
        run: [3; 16],
        part: Some(0),
        tick: 1,
    });
    let prior_image = run
        .evidence(&output, &read.identities[count - 1..], &[None], &[])
        .next()
        .unwrap()
        .image
        .unwrap();
    let end = TickRead::default().exit(last, creation(unique, 2), usage(20, 0));
    let after = second_of(&mut run, &end, 2);

    assert_eq!(calls, 0);
    assert_eq!(prior_image.program, 1);
    assert_eq!(prior_image.first_tick, 0);
    assert_eq!(after.events[0].program, 2);
}
