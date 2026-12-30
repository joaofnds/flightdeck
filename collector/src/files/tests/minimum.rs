use super::*;
use crate::files::FinalCPUUnavailable;
use crate::processes::{ExitTimeUnavailable, Unreadable};
use crate::tracker::ExitSource;
use recording_files::exit as recorded;
use std::num::NonZeroU64;

/// A read of `pid` with `user_ns` and `system_ns` of CPU time since it started at `start`.
fn cpu_process(pid: i32, user_ns: u64, system_ns: u64, start: u64) -> Process {
    let mut read = process(pid, 0);
    read.usage.user_ns = user_ns;
    read.usage.system_ns = system_ns;
    read.usage.awake_ns_at_start = start;
    read
}

/// `read` with an exit of `pid` whose final usage read failed for `reason`, watched as
/// `watched` while its creation read gave `creation`.
fn failed_exit(
    mut read: TickRead,
    pid: i32,
    reason: Unreadable,
    creation: Result<ProcessCreation, IdentityUnavailable>,
    watched: Option<u64>,
) -> TickRead {
    read.events.push(Event::Exit {
        pid,
        last: Err(reason),
        noticed: Noticed::OnExit,
    });
    read.event_identities.push(EventIdentity {
        pid,
        creation: EventCreation::Exit(ExitSource {
            watched_unique_id: watched,
            ..ExitSource::unwatched(creation)
        }),
    });
    read
}

/// The exit evidence of the last event of `second`.
fn evidence(second: &Second) -> recorded::ExitEvidence {
    second.events.last().unwrap().exit.unwrap()
}

fn minimum(
    user_ns: u64,
    system_ns: u64,
    reason: recorded::FinalCPUUnavailable,
) -> recorded::ExitCPU {
    recorded::ExitCPU::Minimum {
        user_ns,
        system_ns,
        reason,
    }
}

#[test]
fn a_refused_final_read_keeps_the_cpu_read_live_in_an_earlier_tick() {
    // Goal: a lifetime the final read missed still shows the CPU it was seen to use.
    // Method: read the watched creation live, then fail its final read a tick later.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let live = TickRead::default().live(cpu_process(42, 300, 40, 5), measured(id, 2));
    second_of(&mut fill, &live, 1);
    let read = failed_exit(
        TickRead::default(),
        42,
        Unreadable::Refused,
        Ok(id),
        Some(7),
    );

    let second = second_of(&mut fill, &read, 2);

    assert_eq!(
        evidence(&second).cpu,
        minimum(300, 40, recorded::FinalCPUUnavailable::UsageRefused)
    );
    assert_eq!(
        fill.exit_cpu()[0].cpu(),
        Err(FinalCPUUnavailable::Usage(Unreadable::Refused))
    );
}

#[test]
fn a_first_read_without_a_baseline_still_bounds_the_lifetime() {
    // Goal: a cumulative reading needs no earlier tick to be a lower bound.
    // Method: read a new process once in the tick its final read finds it gone.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let live = TickRead::default().live(cpu_process(42, 120, 30, 5), measured(id, 2));
    let read = failed_exit(
        live,
        42,
        Unreadable::Gone,
        Err(IdentityUnavailable::Gone),
        Some(7),
    );

    let second = second_of(&mut fill, &read, 1);

    assert_eq!(
        user_time(&second.processes[0]),
        Err(Some(Absence::NoBaseline))
    );
    assert_eq!(
        evidence(&second).cpu,
        minimum(120, 30, recorded::FinalCPUUnavailable::UsageGone)
    );
}

#[test]
fn a_replacement_read_in_the_same_tick_leaves_the_exited_process_its_last_read() {
    // Goal: a new process at the pid cannot lend its CPU to the one that exited.
    // Method: read creation 7, then read creation 8 at the pid in the tick 7's exit arrives.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let before = TickRead::default().live(cpu_process(42, 300, 40, 5), measured(creation(7, 1), 2));
    second_of(&mut fill, &before, 1);
    let replaced = TickRead::default().live(cpu_process(42, 9, 1, 50), measured(creation(8, 1), 3));
    let read = failed_exit(
        replaced,
        42,
        Unreadable::Gone,
        Err(IdentityUnavailable::Gone),
        Some(7),
    );

    let mut journal = crate::files::fill::JournalFill::for_journal(1);
    blocks::split_at(&mut journal, &before, 1, 0, |_| {});

    let events = blocks::split_at(&mut journal, &read, 2, 0, |_| {});
    let second = second_of(&mut fill, &read, 2);

    assert_eq!(
        evidence(&second).cpu,
        minimum(300, 40, recorded::FinalCPUUnavailable::UsageGone)
    );
    assert_eq!(evidence(&events), evidence(&second));
}

#[test]
fn an_exec_keeps_the_cpu_the_process_used_before_it() {
    // Goal: a new program image is the same process, whose CPU time keeps counting.
    // Method: read the process at two pid versions and fail the final read after the second.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let first = TickRead::default().live(cpu_process(42, 100, 10, 5), measured(creation(7, 1), 2));
    second_of(&mut fill, &first, 1);
    let execed = TickRead::default().live(cpu_process(42, 250, 20, 5), measured(creation(7, 2), 3));
    second_of(&mut fill, &execed, 2);
    let read = failed_exit(
        TickRead::default(),
        42,
        Unreadable::Refused,
        Ok(creation(7, 2)),
        Some(7),
    );

    let second = second_of(&mut fill, &read, 3);

    assert_eq!(
        evidence(&second).cpu,
        minimum(250, 20, recorded::FinalCPUUnavailable::UsageRefused)
    );
}

#[test]
fn an_unwitnessed_exit_keeps_its_last_reading_as_a_minimum() {
    // Goal: a last read that proves no exit is no lifetime total, and is the most seen used.
    // Method: read 40 ns live, then a last read of 90 steps whose exit clock reads live.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 40, 4, 5), measured(id, 2)),
        1,
    );
    let mut read = TickRead::default().exit(42, id, usage(90, 5));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Live);

    let second = second_of(&mut fill, &read, 2);

    assert_eq!(
        evidence(&second).cpu,
        minimum(time_ns(90), 4, recorded::FinalCPUUnavailable::NoExitWitness)
    );
    assert_eq!(
        fill.exit_cpu()[0].cpu(),
        Err(FinalCPUUnavailable::NoExitWitness)
    );
}

#[test]
fn a_last_reading_bounds_a_process_no_tick_read() {
    // Goal: a compiler that started and ended between two ticks shows the CPU it was seen to use.
    // Method: give its exit a last reading of 90 steps whose exit clock reads live, and no other.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let mut read = TickRead::default().exit(42, creation(7, 1), usage(90, 5));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Live);

    let second = second_of(&mut fill, &read, 1);

    assert_eq!(
        evidence(&second).cpu,
        minimum(time_ns(90), 0, recorded::FinalCPUUnavailable::NoExitWitness)
    );
}

#[test]
fn a_final_read_of_another_start_refuses_the_live_reading() {
    // Goal: a reading of a process started at another instant cannot bound this one.
    // Method: read the creation live from start 5, then a final read from start 17.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 40, 4, 5), measured(id, 2)),
        1,
    );
    let mut read = TickRead::default().exit(42, id, usage(90, 17));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Live);

    let second = second_of(&mut fill, &read, 2);

    assert_eq!(
        evidence(&second).cpu,
        recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::NoExitWitness)
    );
}

#[test]
fn a_live_counter_past_an_i64_is_kept_whole() {
    // Goal: a minimum keeps the native u64, which only the change columns narrow to an i64.
    // Method: read a user time past an i64 live, then fail the final read.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let live = TickRead::default().live(cpu_process(42, u64::MAX, 4, 5), measured(id, 2));
    let read = failed_exit(live, 42, Unreadable::Refused, Ok(id), Some(7));

    let second = second_of(&mut fill, &read, 1);

    assert_eq!(
        evidence(&second).cpu,
        minimum(u64::MAX, 4, recorded::FinalCPUUnavailable::UsageRefused)
    );
}

#[test]
fn a_zero_reading_is_a_minimum_of_zero() {
    // Goal: a process seen alive with no CPU time yet still reports what was seen.
    // Method: read zero user and system time live, then find the process gone.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let live = TickRead::default().live(cpu_process(42, 0, 0, 5), measured(id, 2));
    let read = failed_exit(live, 42, Unreadable::Gone, Ok(id), Some(7));

    let second = second_of(&mut fill, &read, 1);

    assert_eq!(
        evidence(&second).cpu,
        minimum(0, 0, recorded::FinalCPUUnavailable::UsageGone)
    );
}

#[test]
fn a_dropped_live_row_reads_nothing_to_keep() {
    // Goal: only a reading the fill kept can bound a lifetime.
    // Method: fill the second's process rows before the live read, then fail the final read.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    let filler = second_of(
        &mut fill,
        &TickRead::default().live(process(50_000, 10), measured(creation(50_000, 1), 2)),
        1,
    )
    .processes[0];
    let mut second = Second::new();
    second.processes.resize(second.processes.capacity(), filler);
    let tick = TickRead::default().live(cpu_process(42, 300, 40, 5), measured(id, 2));
    let tick = failed_exit(tick, 42, Unreadable::Refused, Ok(id), Some(7));
    let read = ProcessesRead {
        processes: &tick.processes,
        identities: &tick.identities,
        events: &tick.events,
        event_identities: &tick.event_identities,
        listing: &[],
        swept: &[],
        before_awake_ns: None,
    };

    fill.fill_processes(&mut second, &read, 2, &|reference| reference.number());

    assert_eq!(
        evidence(&second).cpu,
        recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::UsageRefused)
    );
}

#[test]
fn a_minimum_costs_no_allocation() {
    // Goal: keeping a live reading for an exit adds nothing to a tick's allocations.
    // Method: count allocator calls while an exit takes its minimum from the tables.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 300, 40, 5), measured(id, 2)),
        1,
    );
    let tick = failed_exit(
        TickRead::default(),
        42,
        Unreadable::Refused,
        Ok(id),
        Some(7),
    );
    let read = ProcessesRead {
        processes: &tick.processes,
        identities: &tick.identities,
        events: &tick.events,
        event_identities: &tick.event_identities,
        listing: &[],
        swept: &[],
        before_awake_ns: None,
    };
    let mut second = Second::new();

    let calls = crate::allocator_count::allocator_calls_in(|| {
        fill.fill_processes(&mut second, &read, 2, &|reference| reference.number());
    });

    assert_eq!(calls, 0);
    assert_eq!(
        evidence(&second).cpu,
        minimum(300, 40, recorded::FinalCPUUnavailable::UsageRefused)
    );
}

#[test]
fn a_missing_final_read_keeps_the_watch_without_claiming_a_creation_or_name() {
    // Goal: the watched ID survives a failed exit whose image no read named.
    // Method: read the process live without a name, then find it gone with no creation.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let unnamed = ProcessIdentity::Unavailable {
        creation: Some(creation(7, 1)),
        reason: IdentityUnavailable::Refused,
    };
    let live = TickRead::default().live(cpu_process(42, 300, 40, 5), unnamed);
    let read = failed_exit(
        live,
        42,
        Unreadable::Gone,
        Err(IdentityUnavailable::Gone),
        Some(7),
    );

    let second = second_of(&mut fill, &read, 1);

    let event = second.events.last().unwrap();
    assert_eq!(event.identity.unique_id, 0);
    assert_eq!(event.program, PROGRAM_UNREAD);
    assert_eq!(
        event.exit,
        Some(recorded::ExitEvidence {
            watched_unique_id: NonZeroU64::new(7),
            pid_version: None,
            parent: None,
            exit_awake_ns: Err(recorded::ExitTimeUnavailable::Unread),
            cpu: minimum(300, 40, recorded::FinalCPUUnavailable::UsageGone),
            image: Err(ProgramUnavailable::Gone),
        })
    );
}

macro_rules! no_minimum {
    ($($name:ident: $creation:expr, $watched:expr => $expected:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a reading of creation 7 bounds only an exit the watch ties to 7.
            // Method: read 7 live, then fail a final read whose watch or creation disagrees.
            let mut fill = fill();
            fill.enable_exit_evidence();
            let live =
                TickRead::default().live(cpu_process(42, 300, 40, 5), measured(creation(7, 1), 2));
            let read = failed_exit(live, 42, Unreadable::Gone, $creation, $watched);

            let second = second_of(&mut fill, &read, 1);

            assert_eq!(evidence(&second).cpu, recorded::ExitCPU::Unavailable($expected));
        }
    )*};
}

no_minimum! {
    a_different_creation_borrows_no_minimum:
        Ok(creation(8, 1)), Some(7) => recorded::FinalCPUUnavailable::UsageGone;
    a_changed_creation_borrows_no_minimum:
        Err(IdentityUnavailable::Changed), Some(7) => recorded::FinalCPUUnavailable::UsageGone;
    an_unverified_watch_borrows_no_minimum:
        Ok(creation(7, 1)), None => recorded::FinalCPUUnavailable::UsageGone;
    a_watch_of_another_process_borrows_no_minimum:
        Err(IdentityUnavailable::Gone), Some(8) => recorded::FinalCPUUnavailable::UsageGone;
    a_zero_watch_borrows_no_minimum:
        Err(IdentityUnavailable::Gone), Some(0) => recorded::FinalCPUUnavailable::UsageGone;
}

/// A tick that reads pid 42 as `read` with no creation, and lists it so its entry stays.
fn unverified(read: Process) -> TickRead {
    let mut tick = TickRead::default().live(
        read,
        ProcessIdentity::Unavailable {
            creation: None,
            reason: IdentityUnavailable::Refused,
        },
    );
    tick.listing.push(42);
    tick
}

#[test]
fn an_unverified_read_between_keeps_the_last_verified_reading() {
    // Goal: a read no creation names cannot erase what a verified read saw of the process.
    // Method: read creation 7 live, read the pid with no creation, then fail 7's final read.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 300, 40, 5), measured(id, 2)),
        1,
    );
    second_of(&mut fill, &unverified(cpu_process(42, 500, 60, 5)), 2);
    let read = failed_exit(
        TickRead::default(),
        42,
        Unreadable::Refused,
        Ok(id),
        Some(7),
    );

    let second = second_of(&mut fill, &read, 3);

    assert_eq!(
        evidence(&second).cpu,
        minimum(300, 40, recorded::FinalCPUUnavailable::UsageRefused)
    );
}

#[test]
fn an_unverified_read_then_a_replacement_keeps_the_exited_process_s_reading() {
    // Goal: a new creation at the pid cannot take the place of the exited one's reading.
    // Method: read 7, read the pid with no creation, then read 8 there as 7's exit arrives.
    let mut fill = fill();
    fill.enable_exit_evidence();
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 300, 40, 5), measured(creation(7, 1), 2)),
        1,
    );
    second_of(&mut fill, &unverified(cpu_process(42, 500, 60, 5)), 2);
    let replaced = TickRead::default().live(cpu_process(42, 9, 1, 50), measured(creation(8, 1), 3));
    let read = failed_exit(
        replaced,
        42,
        Unreadable::Gone,
        Err(IdentityUnavailable::Gone),
        Some(7),
    );

    let second = second_of(&mut fill, &read, 3);

    assert_eq!(
        evidence(&second).cpu,
        minimum(300, 40, recorded::FinalCPUUnavailable::UsageGone)
    );
}

#[test]
fn a_later_read_past_an_i64_is_the_latest_minimum() {
    // Goal: a change column's overflow never decides which reading bounds the lifetime.
    // Method: read 7, read 7 again with user time past an i64, then fail its final read.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 300, 40, 5), measured(id, 2)),
        1,
    );
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, u64::MAX, 60, 5), measured(id, 2)),
        2,
    );
    let read = failed_exit(
        TickRead::default(),
        42,
        Unreadable::Refused,
        Ok(id),
        Some(7),
    );

    let second = second_of(&mut fill, &read, 3);

    assert_eq!(
        evidence(&second).cpu,
        minimum(u64::MAX, 60, recorded::FinalCPUUnavailable::UsageRefused)
    );
}

#[test]
fn a_changed_start_under_the_same_id_drops_the_older_reading() {
    // Goal: a reading from before a start that changed under one ID bounds nothing after it.
    // Method: read 7 from start 5, then from start 9, then end 7 unwitnessed from start 5.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 300, 40, 5), measured(id, 2)),
        1,
    );
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 500, 60, 9), measured(id, 2)),
        2,
    );
    let mut read = TickRead::default().exit(42, id, usage(900, 5));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Live);

    let second = second_of(&mut fill, &read, 3);

    assert_eq!(
        evidence(&second).cpu,
        recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::NoExitWitness)
    );
}

#[test]
fn an_unverified_read_between_cannot_lend_a_reading_to_another_start() {
    // Goal: a kept reading still yields to a final read that dates another process.
    // Method: read 7 from start 5, read the pid with no creation, then end 7 unwitnessed at 17.
    let mut fill = fill();
    fill.enable_exit_evidence();
    let id = creation(7, 1);
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 300, 40, 5), measured(id, 2)),
        1,
    );
    second_of(&mut fill, &unverified(cpu_process(42, 500, 60, 5)), 2);
    let mut read = TickRead::default().exit(42, id, usage(90, 17));
    let EventCreation::Exit(source) = &mut read.event_identities[0].creation else {
        unreachable!();
    };
    source.exit_awake_ns = Err(ExitTimeUnavailable::Live);

    let second = second_of(&mut fill, &read, 3);

    assert_eq!(
        evidence(&second).cpu,
        recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::NoExitWitness)
    );
}

#[test]
fn a_displaced_reading_bounds_only_its_own_process() {
    // Goal: the reading a replacement took the place of cannot bound a third process.
    // Method: read 7, read 8 at the pid, then fail the final read of a watch on 9 there.
    let mut fill = fill();
    fill.enable_exit_evidence();
    second_of(
        &mut fill,
        &TickRead::default().live(cpu_process(42, 300, 40, 5), measured(creation(7, 1), 2)),
        1,
    );
    let replaced = TickRead::default().live(cpu_process(42, 9, 1, 50), measured(creation(8, 1), 3));
    let read = failed_exit(
        replaced,
        42,
        Unreadable::Gone,
        Err(IdentityUnavailable::Gone),
        Some(9),
    );

    let second = second_of(&mut fill, &read, 2);

    assert_eq!(
        evidence(&second).cpu,
        recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::UsageGone)
    );
}

/// The CPU evidence of a failed final read of 7 at pid 42 at tick `tick`, after `reads`, each
/// read of pid 42 in a tick of its own from tick 1.
fn refused_after(reads: &[TickRead], tick: u64) -> recorded::ExitCPU {
    let mut fill = fill();
    fill.enable_exit_evidence();
    for (read, at) in reads.iter().zip(1..) {
        second_of(&mut fill, read, at);
    }
    let read = failed_exit(
        TickRead::default(),
        42,
        Unreadable::Refused,
        Ok(creation(7, 1)),
        Some(7),
    );
    evidence(&second_of(&mut fill, &read, tick)).cpu
}

/// A tick that reads pid 42 as creation `unique_id` with this CPU time and start, listed so its
/// entry stays.
fn verified(unique_id: u64, user_ns: u64, system_ns: u64, start: u64) -> TickRead {
    let mut tick = TickRead::default().live(
        cpu_process(42, user_ns, system_ns, start),
        measured(creation(unique_id, 1), 2),
    );
    tick.listing.push(42);
    tick
}

const REFUSED: recorded::ExitCPU =
    recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::UsageRefused);

macro_rules! disputed {
    ($($name:ident: $reads:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: readings that contradict each other under one ID bound no lifetime.
            // Method: read 7 at pid 42 in ways no one process can be, then fail its final read.
            let reads: Vec<TickRead> = $reads;
            let tick = u64::try_from(reads.len()).unwrap() + 1;

            assert_eq!(refused_after(&reads, tick), REFUSED);
        }
    )*};
}

disputed! {
    a_changed_start_disputes_the_id_with_no_final_read:
        vec![verified(7, 300, 40, 5), verified(7, 500, 60, 9)];
    a_user_time_going_back_disputes_the_id:
        vec![verified(7, 300, 40, 5), verified(7, 200, 60, 5)];
    a_system_time_going_back_disputes_the_id:
        vec![verified(7, 300, 40, 5), verified(7, 400, 30, 5)];
    a_counter_going_back_across_an_unverified_read_disputes_the_id:
        vec![
            verified(7, 300, 40, 5),
            unverified(cpu_process(42, 999, 99, 5)),
            verified(7, 200, 60, 5),
        ];
    a_dispute_outlasts_later_consistent_reads:
        vec![
            verified(7, 300, 40, 5),
            verified(7, 200, 40, 5),
            verified(7, 250, 50, 5),
        ];
}

#[test]
fn a_displaced_disputed_reading_bounds_nothing() {
    // Goal: a replacement at the pid cannot launder a disputed reading into a minimum.
    // Method: dispute 7, read 8 at the pid as 7's exit arrives, with 7's final read gone.
    let mut fill = fill();
    fill.enable_exit_evidence();
    second_of(&mut fill, &verified(7, 300, 40, 5), 1);
    second_of(&mut fill, &verified(7, 200, 40, 5), 2);
    let read = failed_exit(
        verified(8, 9, 1, 50),
        42,
        Unreadable::Gone,
        Err(IdentityUnavailable::Gone),
        Some(7),
    );

    let second = second_of(&mut fill, &read, 3);

    assert_eq!(
        evidence(&second).cpu,
        recorded::ExitCPU::Unavailable(recorded::FinalCPUUnavailable::UsageGone)
    );
}

#[test]
fn a_new_id_at_the_pid_starts_undisputed() {
    // Goal: a dispute belongs to its ID and never to the next process at the pid.
    // Method: dispute 7, read 8 at the pid twice, then fail 8's final read.
    let mut fill = fill();
    fill.enable_exit_evidence();
    for (read, tick) in [
        verified(7, 300, 40, 5),
        verified(7, 200, 40, 5),
        verified(8, 10, 1, 50),
        verified(8, 20, 2, 50),
    ]
    .iter()
    .zip(1..)
    {
        second_of(&mut fill, read, tick);
    }
    let read = failed_exit(
        TickRead::default(),
        42,
        Unreadable::Refused,
        Ok(creation(8, 1)),
        Some(8),
    );

    let second = second_of(&mut fill, &read, 5);

    assert_eq!(
        evidence(&second).cpu,
        minimum(20, 2, recorded::FinalCPUUnavailable::UsageRefused)
    );
}

#[test]
fn a_growing_reading_under_one_id_stays_a_minimum() {
    // Goal: counters that only grow under one start are no dispute.
    // Method: read 7 three times with equal then growing CPU time, then fail its final read.
    let reads = [
        verified(7, 300, 40, 5),
        verified(7, 300, 40, 5),
        verified(7, 310, 41, 5),
    ];

    assert_eq!(
        refused_after(&reads, 4),
        minimum(310, 41, recorded::FinalCPUUnavailable::UsageRefused)
    );
}
