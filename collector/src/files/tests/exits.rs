use super::*;
use crate::files::{ExitCPU, FinalCPU, FinalCPUUnavailable};
use crate::processes::{ExitTimeUnavailable, Unreadable};
use crate::tracker::{EVENTS_PER_TICK_MAX, ExitSource};

#[test]
fn a_different_watch_cannot_supply_a_sampled_change() {
    // Goal: a verified baseline cannot stand in for the exited process's watch.
    // Method: bracket a replacement's final read with its own stable creation.
    let mut fill = fill();
    let id = creation(7, 1);
    let before = TickRead::default().live(process(42, 40_000_000), measured(id, 2));
    second_of(&mut fill, &before, 1);
    let mut read = TickRead::default().exit(42, id, usage(300_000_000, 0));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.watched_unique_id = Some(8);

    let second = second_of(&mut fill, &read, 2);

    assert!(user_time(&second.processes[0]).is_err());
    assert_eq!(second.events[0].identity.unique_id, 0);
    assert_eq!(
        fill.exit_cpu()[0].cpu(),
        Err(FinalCPUUnavailable::DifferentCreation)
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
    let live = |user_ns| TickRead::default().live(process(42, user_ns), measured(id, 2));
    second_of(&mut fill, &live(40_000_000), 1);
    let mut final_usage = usage(270_000_000, 0);
    final_usage.system_ns = 30_000_000;

    let second = second_of(&mut fill, &live(220_000_000).exit(42, id, final_usage), 2);

    assert_eq!(second.processes.len(), 1);
    assert_eq!(user_time(&second.processes[0]), Ok(180_000_000));
    let [exit] = fill.exit_cpu() else {
        panic!("expected exactly one exit");
    };
    assert_eq!(exit.event_number, second.events[0].number);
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
    // Method: overflow system time while user time rises 70 ns from a verified baseline.
    let mut fill = fill();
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
    assert_eq!(cpu.user_ns, Ok(100));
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
    let cpu = fill.exit_cpu()[0].cpu().unwrap();
    assert_eq!(cpu.user_ns, Ok(100));
    assert_eq!(cpu.system_ns, Ok(0));
    assert_eq!(cpu.start_awake_ns, Err(crate::files::TimeOverflow));
}

#[test]
fn a_refused_usage_read_keeps_the_independent_program_evidence() {
    // Goal: a failed usage read cannot invalidate the watch and two identity reads.
    // Method: supply a matching exec and bracket but no exit timestamp or counters.
    let mut fill = fill();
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

    second_of(&mut fill, &read, 1);

    let exit = &fill.exit_cpu()[0];
    assert_eq!(exit.program(), Ok(2));
    assert_eq!(
        exit.cpu(),
        Err(FinalCPUUnavailable::Usage(Unreadable::Refused))
    );
}

#[test]
fn zero_cannot_name_a_verified_creation() {
    // Goal: the recording's unknown ID cannot identify a measured lifetime.
    // Method: use the reserved value on both sides of the comparison.
    let mut fill = fill();
    let read = TickRead::default().exit(42, creation(0, 1), usage(123, 17));

    second_of(&mut fill, &read, 1);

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

    second_of(&mut fill, &read, 1);

    let exit = &fill.exit_cpu()[0];
    assert_eq!(
        exit.cpu(),
        Err(FinalCPUUnavailable::Usage(Unreadable::Gone))
    );
    assert_eq!(exit.source.watched_unique_id, Some(7));
    assert_eq!(exit.source.creation, Err(IdentityUnavailable::Gone));
}

#[test]
fn a_full_exit_batch_fits_without_allocating_and_clears_on_the_next_tick() {
    // Goal: an admitted exit costs no allocation even when process rows run out.
    // Method: fill the last process slot, convert the maximum exits, then fill an empty tick.
    let mut fill = fill();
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
            Ok(crate::u64_from_usize(index + 1))
        );
        assert_eq!(exit.event_number, second.events[index].number);
    }
    eprintln!("bytes per exit = {}", size_of::<ExitCPU>());
    second_of(&mut fill, &TickRead::default(), 3);
    assert!(fill.exit_cpu().is_empty());
}
