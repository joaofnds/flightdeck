use super::*;
use crate::files::{ExitCPU, FinalCPU, FinalCPUUnavailable};
use crate::processes::{ExitTimeUnavailable, Unreadable};
use crate::tracker::{EVENTS_PER_TICK_MAX, ExitSource};
use recording_files::exit as recorded;
use recording_files::open_file::{
    Appended, DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader,
};
use recording_files::second::{
    FOOTPRINT_BYTES, PROCESS_GAUGE_FIRST, PROCESS_GAUGES, RESIDENT_BYTES, SYSTEM_NS,
};
use std::num::NonZeroU64;

#[test]
fn only_the_exit_holds_the_lifetime_evidence_when_a_live_row_already_exists() {
    // Goal: a sampled change and a lifetime total both survive in their own fields.
    // Method: measure one image twice and drain an exec and exit during the second sweep.
    let mut run = fill();
    run.enable_exit_evidence();
    let id = creation(7, 1);
    let live = |user_steps| TickRead::default().live(process(42, user_steps), measured(id, 2));
    second_of(&mut run, &live(400), 1);
    let mut last = usage(2_700, 0);
    last.system_ns = 30_000_000;
    let mut read = live(2_200).exec(42, measured(id, 2)).exit(42, id, last);
    let EventCreation::Exit(source) = &mut read.event_identities[1].creation else {
        unreachable!();
    };
    let parent_id = NonZeroU64::new(8).unwrap();
    source.parent = Some(crate::programs::Parent {
        unique_id: parent_id,
        original_pid_version: -1,
    });

    let second = second_of(&mut run, &read, 2);

    assert_eq!(second.processes.len(), 1);
    assert_eq!(user_time(&second.processes[0]), Ok(1_800));
    assert_eq!(second.events[0].exit, None);
    assert_eq!(
        second.events[1].exit,
        Some(recorded::ExitEvidence {
            watched_unique_id: NonZeroU64::new(7),
            pid_version: Some(1),
            parent: Some(recorded::Parent {
                unique_id: parent_id,
                original_pid_version: -1,
            }),
            exit_awake_ns: Ok(900_000_000),
            cpu: recorded::ExitCPU::Verified(recorded::FinalCPU {
                user_ns: Some(270_000_000),
                system_ns: Some(30_000_000),
                start_awake_ns: Some(0),
            }),
            image: Ok(recorded::Image {
                first_tick: 1,
                last_tick: 2,
            }),
        })
    );
}

#[test]
fn a_different_watch_cannot_supply_a_sampled_change() {
    // Goal: a verified baseline cannot stand in for the exited process's watch.
    // Method: bracket a replacement's final read with its own stable creation.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let before = TickRead::default().live(process(42, 400), measured(id, 2));
    second_of(&mut fill, &before, 1);
    let mut read = TickRead::default().exit(42, id, usage(3_000, 0));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.watched_unique_id = Some(8);
    source.parent = Some(crate::programs::Parent {
        unique_id: NonZeroU64::new(9).unwrap(),
        original_pid_version: 2,
    });

    let second = second_of(&mut fill, &read, 2);

    assert!(user_time(&second.processes[0]).is_err());
    assert_eq!(second.events[0].identity.unique_id, 0);
    assert_eq!(
        fill.exit_cpu()[0].cpu(),
        Err(FinalCPUUnavailable::DifferentCreation)
    );
    assert_eq!(
        second.events[0].exit,
        Some(recorded::ExitEvidence {
            watched_unique_id: NonZeroU64::new(8),
            pid_version: None,
            parent: None,
            exit_awake_ns: Err(recorded::ExitTimeUnavailable::Unread),
            cpu: recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::DifferentCreation),
            image: Err(ProgramUnavailable::Changed),
        })
    );
}

#[test]
fn a_refused_exec_name_keeps_the_program_measured_during_the_sweep() {
    // Goal: an independent program read survives even without a live usage row.
    // Method: fail the exec's name and supply the sweep identity alone for that image.
    let mut fill = fill();
    let id = creation(7, 1);
    let failed = ProcessIdentity::Unavailable {
        creation: Some(id),
        reason: IdentityUnavailable::Refused,
    };
    let mut read = TickRead::default()
        .exec(42, failed)
        .exit(42, id, usage(80, 17));
    let mut sweep = observed(42, measured(id, 2));
    sweep.usage = UsageAvailability::Refused;
    read.identities.push(sweep);

    second_of(&mut fill, &read, 2);

    assert_eq!(fill.exit_cpu()[0].program(), Ok(2));
}

#[test]
fn a_second_name_read_cannot_erase_a_measured_program_for_the_same_image() {
    // Goal: retain a successful observation through a failed one for the same image.
    // Method: read two execs and exit before a live sweep, then change only the version.
    let mut fill = fill();
    let id = creation(7, 1);
    let failed = ProcessIdentity::Unavailable {
        creation: Some(id),
        reason: IdentityUnavailable::Refused,
    };
    for (tick, version, expected) in [(1, 1, Ok(2)), (2, 2, Err(ProgramUnavailable::Refused))] {
        let read = TickRead::default()
            .exec(42, measured(creation(7, version), 2))
            .exec(42, failed)
            .exit(42, id, usage(80, 17));

        second_of(&mut fill, &read, tick);

        assert_eq!(fill.exit_cpu()[0].program(), expected);
    }
}

#[test]
fn a_replacement_does_not_change_the_reason_the_exited_program_was_unavailable() {
    // Goal: an unsupported name for this image stays distinct from a PID change.
    // Method: observe an unnamed exec, then a different process in the sweep.
    let mut fill = fill();
    let id = creation(7, 1);
    let name = ProcessIdentity::Unavailable {
        creation: Some(id),
        reason: IdentityUnavailable::Unsupported,
    };
    let read = TickRead::default()
        .exec(42, name)
        .exit(42, id, usage(80, 17))
        .live(process(42, 0), measured(creation(8, 2), 3));

    second_of(&mut fill, &read, 1);

    assert_eq!(
        fill.exit_cpu()[0].program(),
        Err(ProgramUnavailable::Unsupported)
    );
}

#[test]
fn a_live_row_and_an_exit_keep_one_change_and_one_lifetime() {
    // Goal: a live row never absorbs final CPU or counts a second change.
    // Method: a child with 40 ms at the previous tick has 220 ms live and 300 ms at exit.
    let mut fill = fill();
    let id = creation(7, 1);
    let live = |user_steps| TickRead::default().live(process(42, user_steps), measured(id, 2));
    second_of(&mut fill, &live(400), 1);
    let mut final_usage = usage(2_700, 0);
    final_usage.system_ns = 30_000_000;

    let second = second_of(&mut fill, &live(2_200).exit(42, id, final_usage), 2);

    assert_eq!(second.processes.len(), 1);
    assert_eq!(user_time(&second.processes[0]), Ok(1_800));
    let [exit] = fill.exit_cpu() else {
        panic!("expected exactly one exit");
    };
    assert_eq!(exit.event_number, second.events[0].number);
    assert_eq!(second.events[0].exit, None);
    assert_eq!(exit.pid, 42);
    assert_eq!(exit.noticed, Noticed::OnExit);
    assert_eq!(exit.source.creation, Ok(id));
    assert_eq!(exit.source.watched_unique_id, Some(7));
    assert_eq!(exit.source.exit_awake_ns, Ok(900_000_000));
    assert_eq!(exit.program(), Ok(2));
    assert_eq!(
        exit.cpu(),
        Ok(FinalCPU {
            start_awake_ns: Ok(0),
            user_ns: Ok(270_000_000),
            system_ns: Ok(30_000_000),
        })
    );
}

#[test]
fn a_refused_program_and_overflowing_exit_clock_keep_both_counters() {
    // Goal: failed fields and the signed change column cannot erase full-width CPU.
    // Method: fail the exec's name, overflow the end time and provide a measured zero.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let program = ProcessIdentity::Unavailable {
        creation: Some(id),
        reason: IdentityUnavailable::Refused,
    };
    let mut read = TickRead::default()
        .exec(42, program)
        .exit(42, id, usage(u64::MAX, 17));
    let EventCreation::Exit(source) = &mut read.event_identities[1].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Overflow);

    let second = second_of(&mut fill, &read, 1);

    let exit = &fill.exit_cpu()[0];
    assert_eq!(exit.event_number, second.events[1].number);
    assert_eq!(exit.program(), Err(ProgramUnavailable::Refused));
    let evidence = second.events[1].exit.unwrap();
    assert_eq!(evidence.image, Err(ProgramUnavailable::Refused));
    assert_eq!(
        evidence.exit_awake_ns,
        Err(recorded::ExitTimeUnavailable::Overflow)
    );
    assert_eq!(verified(evidence.cpu).user_ns, Some(u64::MAX));
    assert_eq!(
        user_time(&second.processes[0]),
        Err(Some(Absence::Overflow))
    );
    assert_eq!(
        exit.source.exit_awake_ns,
        Err(ExitTimeUnavailable::Overflow)
    );
    assert_eq!(
        exit.cpu(),
        Ok(FinalCPU {
            user_ns: Ok(u64::MAX),
            system_ns: Ok(0),
            start_awake_ns: Ok(17),
        })
    );
}

macro_rules! unavailable {
    ($($name:ident: $field:ident = $value:expr => $expected:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a readable counter cannot prove the identity or exit of a process.
            // Method: remove one piece of evidence from the same verified exit.
            let mut fill = fill();
            let mut read = TickRead::default().exit(42, creation(7, 1), usage(99, 17));
            let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
                unreachable!();
            };
            source.$field = $value;

            second_of(&mut fill, &read, 1);

            assert_eq!(fill.exit_cpu()[0].cpu(), Err($expected));
        }
    )*};
}

unavailable! {
    a_reused_pid_has_no_lifetime_cpu:
        watched_unique_id = Some(8) => FinalCPUUnavailable::DifferentCreation;
    a_missing_registration_has_no_lifetime_cpu:
        watched_unique_id = None => FinalCPUUnavailable::UnverifiedWatch;
    a_live_replacement_has_no_lifetime_cpu:
        exit_awake_ns = Err(ExitTimeUnavailable::Live) => FinalCPUUnavailable::NoExitWitness;
    a_failed_creation_read_has_no_lifetime_cpu:
        creation = Err(IdentityUnavailable::Refused) =>
        FinalCPUUnavailable::Creation(IdentityUnavailable::Refused);
}

#[test]
fn a_counter_overflow_keeps_the_other_counter_and_marks_the_change() {
    // Goal: a saturated native conversion cannot be mistaken for a full-width counter.
    // Method: overflow system time while user time rises 70 steps from a verified baseline.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let before = TickRead::default().live(process(42, 30), measured(id, 2));
    second_of(&mut fill, &before, 1);
    let mut last = usage(100, 0);
    last.system_ns = u64::MAX;
    let mut read = TickRead::default().exit(42, id, last);
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.overflow.system = true;

    let second = second_of(&mut fill, &read, 2);

    let cpu = fill.exit_cpu()[0].cpu().unwrap();
    assert_eq!(cpu.system_ns, Err(crate::files::TimeOverflow));
    assert_eq!(
        second.events[0].exit.unwrap().cpu,
        recorded::ExitCPU::Verified(recorded::FinalCPU {
            user_ns: Some(time_ns(100)),
            system_ns: None,
            start_awake_ns: Some(0),
        })
    );
    assert_eq!(cpu.user_ns, Ok(time_ns(100)));
    assert_eq!(user_time(&second.processes[0]), Ok(70));
    assert_eq!(
        second.processes[0].usage.absences[1],
        Some(Absence::Overflow)
    );
}

#[test]
fn a_missing_start_clock_keeps_the_live_row_and_both_final_counters() {
    // Goal: a missing start instant does not create another process.
    // Method: overflow only the final start conversion of a process read live this tick.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let mut live = process(42, 30);
    live.usage.awake_ns_at_start = 17;
    let mut read =
        TickRead::default()
            .live(live, measured(id, 2))
            .exit(42, id, usage(100, u64::MAX));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.overflow.start = true;

    let second = second_of(&mut fill, &read, 1);

    assert_eq!(second.processes.len(), 1);
    assert_eq!(second.events[0].identity.start_awake_ns, 17);
    assert_eq!(
        verified(second.events[0].exit.unwrap().cpu).start_awake_ns,
        None
    );
    let cpu = fill.exit_cpu()[0].cpu().unwrap();
    assert_eq!(cpu.user_ns, Ok(time_ns(100)));
    assert_eq!(cpu.system_ns, Ok(0));
    assert_eq!(cpu.start_awake_ns, Err(crate::files::TimeOverflow));
}

#[test]
fn a_refused_usage_read_keeps_the_independent_program_evidence() {
    // Goal: a failed usage read cannot invalidate the watch and two identity reads.
    // Method: supply a matching exec and bracket but no exit timestamp or counters.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let mut read = TickRead::default().exec(42, measured(id, 2));
    read.events.push(Event::Exit {
        pid: 42,
        last: Err(Unreadable::Refused),
        noticed: Noticed::OnExit,
    });
    read.event_identities.push(EventIdentity {
        pid: 42,
        creation: EventCreation::Exit(ExitSource {
            watched_unique_id: Some(7),
            ..ExitSource::unwatched(Ok(id))
        }),
    });

    let second = second_of(&mut fill, &read, 1);

    let exit = &fill.exit_cpu()[0];
    assert_eq!(exit.program(), Ok(2));
    assert_eq!(
        exit.cpu(),
        Err(FinalCPUUnavailable::Usage(Unreadable::Refused))
    );
    assert_eq!(second.events[1].program, 2);
    assert_eq!(second.events[1].identity.unique_id, 7);
    let evidence = second.events[1].exit.unwrap();
    assert_eq!(
        evidence.image,
        Ok(recorded::Image {
            first_tick: 1,
            last_tick: 1
        })
    );
    assert_eq!(
        evidence.cpu,
        recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::UsageRefused)
    );
    assert_eq!(
        evidence.exit_awake_ns,
        Err(recorded::ExitTimeUnavailable::Unread)
    );
    assert_eq!(second.processes[0].program, PROGRAM_UNREAD);
    assert!(user_time(&second.processes[0]).is_err());
}

#[test]
fn the_open_recording_keeps_a_watched_image_without_claiming_final_cpu() {
    // Goal: a missing exit witness leaves the name, its interval and the last CPU read intact.
    // Method: read the name in an earlier tick and reopen a later exit with a live clock.
    let mut run = fill();
    run.enable_exit_evidence();
    let mut dictionary = FilesDictionary::new();
    let program = intern(&mut dictionary, b"worker", None);
    let id = creation(7, 2);
    let named = TickRead::default().live(process(42, 40), measured(id, program));
    second_of(&mut run, &named, 1);
    let mut read = TickRead::default().exit(42, id, usage(90, 0));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Live);
    let mut second = second_of(&mut run, &read, 2);
    second.tick.tick = 2;
    let mut bytes = Vec::new();
    let mut writer = OpenFileWriter::new();
    let header = OpenHeader {
        run: [3; 16],
        part: 0,
        wall_minute: 0,
        boot: 1,
        retention_offset_ns: 0,
        facts: &[],
    };
    writer.begin(&header, &mut bytes).unwrap();
    let mut file = DecodedFile::new();

    let appended = writer
        .append(&second, |entry| dictionary.program(entry), &mut bytes)
        .unwrap();
    let recovered = OpenFileReader::new().read(bytes.as_slice(), &mut file);

    assert!(matches!(appended, Appended::Written));
    assert!(!recovered.stopped_early);
    let event = &file.events[0];
    let process = &file.tables.processes[crate::usize_from_u32(event.process)];
    assert_eq!(process.identity.unique_id, 7);
    assert_eq!(process.identity.pid_version, 2);
    assert_eq!(process.program, Some(0));
    assert_eq!(file.tables.program_text, b"worker");
    let evidence = event.exit.unwrap();
    assert_eq!(
        evidence.image,
        Ok(recorded::Image {
            first_tick: 1,
            last_tick: 1
        })
    );
    assert_eq!(
        evidence.cpu,
        recorded::ExitCPU::Minimum {
            user_ns: time_ns(90),
            system_ns: 0,
            reason: recorded::FinalCPUUnavailable::NoExitWitness,
        }
    );
    assert_eq!(
        evidence.exit_awake_ns,
        Err(recorded::ExitTimeUnavailable::Live)
    );
}

#[test]
fn a_reused_pid_keeps_only_the_watched_lifetime_across_blocks() {
    // Goal: a replacement's name and final readings cannot follow the old watch.
    // Method: stage the old start before the cut and read the replacement at exit.
    let mut read = TickRead::default()
        .start(42, measured(creation(7, 1), 2))
        .exit(42, creation(8, 3), usage(99, 17));
    let EventCreation::Exit(source) = &mut read.event_identities[1].creation else {
        unreachable!();
    };
    source.watched_unique_id = Some(7);
    let mut journal = crate::files::fill::JournalFill::for_overflow(1);

    let page = blocks::split_at(&mut journal, &read, 1, 1, |_| {});

    let exit = &page.events[1];
    assert_eq!(exit.identity.unique_id, 0);
    assert_eq!(exit.identity.start_awake_ns, 0);
    assert_eq!(exit.program, PROGRAM_UNREAD);
    let evidence = exit.exit.unwrap();
    assert_eq!(
        evidence.watched_unique_id,
        NonZeroU64::new(page.events[0].identity.unique_id)
    );
    assert_eq!(evidence.pid_version, None);
    assert_eq!(evidence.image, Err(ProgramUnavailable::Changed));
    assert_eq!(
        evidence.exit_awake_ns,
        Err(recorded::ExitTimeUnavailable::Unread)
    );
    assert_eq!(
        evidence.cpu,
        recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::DifferentCreation)
    );
}

#[test]
fn a_last_reading_of_a_running_process_counts_what_it_used_by_then() {
    // Goal: a process reaped before its final reading still counts what its last one shows, and
    // the exit claims no lifetime total.
    // Method: read a process live, then give its exit a reading 59 steps on whose exit clock says
    // it still ran.
    let id = creation(7, 2);
    let mut run = fill();
    let live = TickRead::default().live(process(42, 40), measured(id, 3));
    second_of(&mut run, &live, 1);

    let second = second_of(&mut run, &last_reading(id, usage(99, 0)), 2);

    assert_eq!(second.processes[0].identity.unique_id, 7);
    assert_eq!(second.processes[0].program, 3);
    assert_eq!(user_time(&second.processes[0]), Ok(59));
    assert_eq!(
        run.exit_cpu()[0].cpu(),
        Err(FinalCPUUnavailable::NoExitWitness)
    );
}

#[test]
fn a_last_reading_older_than_the_tick_before_counts_nothing() {
    // Goal: a reading the tick before already passed takes nothing off a sum, and says that the
    // final usage is unknown rather than that a counter went back.
    // Method: read 40 steps live, then give the exit a last reading of 30.
    let second = second_after_40_steps(usage(30, 0));

    assert_nothing_known(&second.processes[0]);
}

#[test]
fn a_last_reading_that_shows_no_cpu_time_since_the_tick_before_counts_nothing() {
    // Goal: work that ended unread never looks like a measured rest.
    // Method: read 40 steps live, then give the exit a last reading of the same 40, which says
    // nothing of what the process did after either of them.
    let second = second_after_40_steps(usage(40, 0));

    assert_nothing_known(&second.processes[0]);
}

#[test]
fn a_last_reading_that_shows_kernel_time_alone_since_the_tick_before_counts_it() {
    // Goal: a process that only had macOS work for it, as one that copies files, still counts.
    // Method: read 40 steps live, then give the exit a last reading with 5 of kernel time besides.
    let last = Usage {
        system_ns: time_ns(5),
        ..usage(40, 0)
    };

    let second = second_after_40_steps(last);

    let row = &second.processes[0];
    assert_eq!(user_time(row), Ok(0));
    assert!(row.usage.has(SYSTEM_NS));
    assert_eq!(row.usage.values[SYSTEM_NS], 5 * TIME_STEP_NS);
}

#[test]
fn a_last_reading_adds_no_memory_at_the_tick_after_the_exit() {
    // Goal: compilers that ran one after another in a second never add up to memory the Mac held
    // at once.
    // Method: read 40 steps live, then give the exit a last reading of 99 steps and 4 KB.
    let last = usage(99, 0);
    assert_eq!(4096, last.footprint_bytes);

    let second = second_after_40_steps(last);

    let row = &second.processes[0];
    assert_eq!(user_time(row), Ok(59));
    for memory in [RESIDENT_BYTES, FOOTPRINT_BYTES] {
        assert_eq!(row.usage.absences[memory], Some(Absence::Gone));
    }
}

/// Whether what `row` used is unknown, and it held nothing at the tick.
fn assert_nothing_known(row: &SecondProcess) {
    let (counters, others) = row.usage.absences.split_at(PROCESS_GAUGE_FIRST);
    let gauges = &others[..PROCESS_GAUGES];
    assert!(counters.iter().all(|&it| it == Some(Absence::ExitUnknown)));
    assert!(gauges.iter().all(|&it| it == Some(Absence::Gone)));
}

/// The second a process read with 40 steps of user time ends in, its last reading being `last`.
fn second_after_40_steps(last: Usage) -> Second {
    let id = creation(7, 2);
    let mut run = fill();
    let live = TickRead::default().live(process(42, 40), measured(id, 3));
    second_of(&mut run, &live, 1);
    second_of(&mut run, &last_reading(id, last), 2)
}

/// A tick in which the process of `id` exits with `last` read while it still ran.
fn last_reading(id: ProcessCreation, last: Usage) -> TickRead {
    let mut read = TickRead::default().exit(42, id, last);
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Live);
    read
}

#[test]
fn an_exit_without_a_reading_names_only_the_event() {
    // Goal: what no reading shows stays unknown, while the event keeps the program.
    // Method: match both creation reads to the watch and leave the usage unread.
    let id = creation(7, 2);
    let mut read = TickRead::default()
        .exec(42, measured(id, 3))
        .exit(42, id, usage(99, 17));
    let EventCreation::Exit(source) = &mut read.event_identities[1].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Unread);

    let second = second_of(&mut fill(), &read, 1);

    let exit = &second.events[1];
    assert_eq!(exit.identity.unique_id, 7);
    assert_eq!(exit.identity.pid_version, 2);
    assert_eq!(exit.identity.start_awake_ns, 0);
    assert_eq!(exit.program, 3);
    assert_eq!(exit.exit, None);
    assert_eq!(second.processes[0].identity.unique_id, 0);
    assert!(user_time(&second.processes[0]).is_err());
}

/// An exit of the process `unique_id` that nothing could read, as where its parent reaped it first.
fn exit_unread(mut read: TickRead, unique_id: u64, last: Unreadable) -> TickRead {
    read.events.push(Event::Exit {
        pid: 42,
        last: Err(last),
        noticed: Noticed::OnExit,
    });
    read.event_identities.push(EventIdentity {
        pid: 42,
        creation: EventCreation::Exit(ExitSource {
            watched_unique_id: Some(unique_id),
            ..ExitSource::unwatched(Err(IdentityUnavailable::Gone))
        }),
    });
    read
}

#[test]
fn an_exit_nothing_read_keeps_the_name_the_tick_before_read() {
    // Goal: what a program moved over the network right before it ended counts for it, also where
    // its parent reaped it before anything could be read, while nobody makes up what it used.
    // Method: read a process at one tick, give its exit to the next with no reading, gone or
    // refused, and read the row.
    let id = creation(7, 2);
    for (last, reason) in [
        (Unreadable::Gone, Absence::ExitUnknown),
        (Unreadable::Refused, Absence::Refused),
    ] {
        let mut run = fill();
        let live = TickRead::default().live(process(42, 40), measured(id, 3));
        second_of(&mut run, &live, 1);

        let second = second_of(&mut run, &exit_unread(TickRead::default(), 7, last), 2);

        assert_eq!(second.processes.len(), 1);
        let row = &second.processes[0];
        let identity = [row.identity.unique_id, u64::from(row.program)];
        assert_eq!((row.identity.pid, identity), (42, [7, 3]));
        assert_eq!(row.identity.pid_version, 2);
        assert_eq!(row.attribution, Attribution::App);
        let (counters, others) = row.usage.absences.split_at(PROCESS_GAUGE_FIRST);
        assert!(counters.iter().all(|&absence| absence == Some(reason)));
        let gauges = &others[..PROCESS_GAUGES];
        assert!(gauges.iter().all(|&it| it == Some(Absence::Gone)));
        // The event tells only of what was read at the exit.
        assert_eq!(second.events[0].identity.unique_id, 0);
    }
}

#[test]
fn an_exit_nothing_read_after_this_ticks_sweep_adds_no_row() {
    // Goal: a process has one row in a second, since what a report says of a pid goes to none of
    // two.
    // Method: read a process at two ticks and give the second its exit too, with no reading.
    let id = creation(7, 2);
    let live = |steps| TickRead::default().live(process(42, steps), measured(id, 3));
    let mut run = fill();
    second_of(&mut run, &live(40), 1);

    let second = second_of(&mut run, &exit_unread(live(50), 7, Unreadable::Gone), 2);

    assert_eq!(second.processes.len(), 1);
    assert_eq!(user_time(&second.processes[0]), Ok(10));
}

#[test]
fn an_exit_nothing_read_names_no_program_that_may_not_have_run_last() {
    // Goal: what one program moved never counts for another.
    // Method: read a process at a tick, and have the next notice that it ran another program, that
    // the exit is of a process that had the pid before, or nothing for a tick in between.
    let id = creation(7, 2);
    let gone = Unreadable::Gone;
    let execed = TickRead::default().exec(42, IdentityObservation::EMPTY.identity);
    let cases = [
        (exit_unread(execed, 7, gone), 2),
        (exit_unread(TickRead::default(), 6, gone), 2),
        (exit_unread(TickRead::default(), 7, gone), 3),
    ];
    for (read, tick) in cases {
        let mut run = fill();
        let live = TickRead::default().live(process(42, 40), measured(id, 3));
        second_of(&mut run, &live, 1);

        let second = second_of(&mut run, &read, tick);

        assert_eq!(second.processes.len(), 1);
        let row = &second.processes[0];
        assert_eq!(row.identity.unique_id, 0);
        assert_eq!(row.program, PROGRAM_UNREAD);
        assert_nothing_known(row);
    }
}

#[test]
fn zero_cannot_name_a_verified_creation() {
    // Goal: the recording's unknown ID cannot identify a measured lifetime.
    // Method: use the reserved value on both sides of the comparison.
    let mut fill = fill();
    let read = TickRead::default().exit(42, creation(0, 1), usage(123, 17));

    let second = second_of(&mut fill, &read, 1);

    assert_eq!(second.events[0].exit, None);
    assert_eq!(
        fill.exit_cpu()[0].cpu(),
        Err(FinalCPUUnavailable::Creation(IdentityUnavailable::Invalid))
    );
}

#[test]
fn a_gone_read_keeps_the_watch_and_the_failure() {
    // Goal: a child reaped before the final read never looks idle.
    // Method: retain the verified watch while both native reads report gone.
    let mut fill = fill();
    let mut read = TickRead::default();
    read.events.push(Event::Exit {
        pid: 42,
        last: Err(Unreadable::Gone),
        noticed: Noticed::OnExit,
    });
    read.event_identities.push(EventIdentity {
        pid: 42,
        creation: EventCreation::Exit(ExitSource {
            watched_unique_id: Some(7),
            ..ExitSource::unwatched(Err(IdentityUnavailable::Gone))
        }),
    });

    let second = second_of(&mut fill, &read, 1);

    let exit = &fill.exit_cpu()[0];
    assert_eq!(
        exit.cpu(),
        Err(FinalCPUUnavailable::Usage(Unreadable::Gone))
    );
    assert_eq!(exit.source.watched_unique_id, Some(7));
    assert_eq!(exit.source.creation, Err(IdentityUnavailable::Gone));
    let event = &second.events[0];
    assert_eq!(event.identity.unique_id, 0);
    assert_eq!(event.program, PROGRAM_UNREAD);
    assert_eq!(
        event.exit,
        Some(recorded::ExitEvidence {
            watched_unique_id: NonZeroU64::new(7),
            pid_version: None,
            parent: None,
            exit_awake_ns: Err(recorded::ExitTimeUnavailable::Unread),
            cpu: recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::UsageGone),
            image: Err(ProgramUnavailable::Gone),
        })
    );
}

#[test]
fn a_full_exit_batch_fits_without_allocating_and_clears_on_the_next_tick() {
    // Goal: an admitted exit costs no allocation even when process rows run out.
    // Method: fill the last process slot, convert the maximum exits, then fill an empty tick.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let mut second = Second::new();
    let mut read = TickRead::default();
    for index in 1..=EVENTS_PER_TICK_MAX {
        let pid = i32::try_from(index).unwrap();
        let number = u64::try_from(index).unwrap();
        read = read.exit(pid, creation(number, 1), usage(number, 17));
    }
    let batch = ProcessesRead {
        processes: &[],
        identities: &[],
        events: &read.events,
        event_identities: &read.event_identities,
        listing: &[],
        swept: &[],
        before_awake_ns: None,
    };
    let row = second_of(
        &mut fill,
        &TickRead::default().live(process(50_000, 10), measured(creation(50_000, 1), 2)),
        1,
    )
    .processes[0];
    second.processes.resize(second.processes.capacity(), row);

    let calls = crate::allocator_count::allocator_calls_in(|| {
        fill.fill_processes(&mut second, &batch, 2, &|_| unreachable!());
    });

    assert_eq!(calls, 0);
    assert_eq!(
        fill.process_rows_left_out(),
        crate::u64_from_usize(EVENTS_PER_TICK_MAX)
    );
    assert_eq!(fill.exit_cpu().len(), EVENTS_PER_TICK_MAX);
    for (index, exit) in fill.exit_cpu().iter().enumerate() {
        assert_eq!(
            exit.cpu().unwrap().user_ns,
            Ok(time_ns(crate::u64_from_usize(index + 1)))
        );
        assert_eq!(exit.event_number, second.events[index].number);
        assert_eq!(
            verified(second.events[index].exit.unwrap().cpu).user_ns,
            Some(time_ns(crate::u64_from_usize(index + 1)))
        );
    }
    eprintln!("bytes per exit = {}", size_of::<ExitCPU>());
    second_of(&mut fill, &TickRead::default(), 3);
    assert!(fill.exit_cpu().is_empty());
}

/// The final counters `cpu` holds, which the test expects verified.
fn verified(cpu: recorded::ExitCPU) -> recorded::FinalCPU {
    let recorded::ExitCPU::Verified(cpu) = cpu else {
        panic!("expected a verified final read, got {cpu:?}");
    };
    cpu
}
