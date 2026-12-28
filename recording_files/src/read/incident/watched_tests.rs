//! Exits whose final identity read failed but whose kernel watch names the creation.
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::Path;

use super::{Incident, Page, Record, Selection};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::exit::{ExitCPU, ExitEvidence, ExitTimeUnavailable, FinalCPUUnavailable};
use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::second::{
    Absence, EventKind, ExitNoticed, PROGRAM_UNREAD, ProcessIdentity, SYSTEM_NS, Second,
    SecondEvent, USER_NS,
};

const START: u64 = 1_796_119_260;
const BOOT: u128 = 1;

pub(super) fn tool(seconds: Range<u64>) -> Selection<'static> {
    Selection {
        kind: KeyKind::Bundle,
        app: b"/Applications/Tool.app",
        executable: b"tool",
        seconds,
        held: None,
    }
}

fn job() -> ProcessIdentity {
    ProcessIdentity {
        pid: 1,
        unique_id: 1,
        pid_version: 0,
        start_awake_ns: 0,
    }
}

pub(super) fn focused<'a>(
    path: &'a Path,
    selection: Selection<'a>,
    identity: &ProcessIdentity,
) -> Page<'a> {
    let mut incident = Incident::for_process(path, selection, BOOT, identity).unwrap();
    for _ in 0..incident.pages_max() {
        let page = incident.page().unwrap();
        let Some(continuation) = page.continuation else {
            return page;
        };
        incident = continuation;
    }
    panic!("query exceeded the page bound")
}

/// An exit the collector could not tie to a creation, apart from its watch.
pub(super) fn unidentified_exit(pid: i32, watched: u64) -> SecondEvent {
    SecondEvent {
        exit: Some(ExitEvidence {
            watched_unique_id: NonZeroU64::new(watched),
            pid_version: None,
            parent: None,
            exit_awake_ns: Err(ExitTimeUnavailable::Unread),
            cpu: ExitCPU::Unavailable(FinalCPUUnavailable::DifferentCreation),
            image: Err(model::apps::ProgramUnavailable::Gone),
        }),
        number: 1,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        identity: ProcessIdentity {
            pid,
            unique_id: 0,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: PROGRAM_UNREAD,
    }
}

/// Sample the job at ticks 1 and 2, then save `exit` at tick 3 without a sample.
fn record_watched(path: &Path, exit: SecondEvent, mut change: impl FnMut(u64, &mut Second)) {
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=3 {
        second_at(&mut second, &mac, tick, i32::from(tick < 3));
        if tick == 1 {
            for field in [USER_NS, SYSTEM_NS] {
                second.processes[0]
                    .usage
                    .withhold(field, Absence::NoBaseline);
            }
        }
        if tick == 2 {
            second.processes[0].usage.values[USER_NS] = 100_000_000;
        }
        if tick == 3 {
            second.events.push(exit);
        }
        change(tick, &mut second);
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
}

#[test]
fn a_watched_exit_without_identity_ends_the_sampled_lifetime() {
    // Goal: the watch alone ties an exit to the creation the user selected.
    // Method: sample the job twice, then save an exit whose identity read failed.
    let scratch = Scratch::new("watched-exit");
    let path = recording_path(&scratch.0);
    record_watched(&path, unidentified_exit(1, 1), |_, _| {});

    let page = focused(&path, tool(START..START + 3), &job());
    let work = page.lifetime.unwrap();

    assert!(work.exited);
    assert!(!work.conflict);
    assert_eq!(work.user.lifetime_ns, None);
    assert_eq!(work.user.located_ns, Some(100_000_000));
    assert!(
        page.rows
            .iter()
            .all(|row| matches!(row.record, Record::Sample { .. }))
    );
}

#[test]
fn a_watch_on_the_same_creation_with_another_pid_is_a_conflict() {
    // Goal: a contradictory exit can neither end the lifetime nor pass unnoticed.
    // Method: save the selected creation's watch beside a different PID.
    let scratch = Scratch::new("watched-other-pid");
    let path = recording_path(&scratch.0);
    record_watched(&path, unidentified_exit(2, 1), |_, _| {});

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(work.conflict);
    assert!(!work.exited);
}

#[test]
fn a_watch_on_another_creation_leaves_the_lifetime_open() {
    // Goal: a reused PID's exit belongs to the creation its watch names.
    // Method: save an exit for the selected PID whose watch names another creation.
    let scratch = Scratch::new("watched-other-creation");
    let path = recording_path(&scratch.0);
    record_watched(&path, unidentified_exit(1, 7), |_, _| {});

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(!work.exited);
    assert!(!work.conflict);
}

#[test]
fn an_exit_without_a_watch_or_identity_cannot_end_the_lifetime() {
    // Goal: a PID alone never ties an exit to a creation.
    // Method: save an exit for the selected PID that names no watch.
    let scratch = Scratch::new("unwatched-exit");
    let path = recording_path(&scratch.0);
    let mut exit = unidentified_exit(1, 1);
    let evidence = exit.exit.as_mut().unwrap();
    evidence.watched_unique_id = None;
    evidence.cpu = ExitCPU::Unavailable(FinalCPUUnavailable::UnverifiedWatch);
    record_watched(&path, exit, |_, _| {});

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(!work.exited);
}

#[test]
fn an_exit_without_identity_or_evidence_cannot_end_the_lifetime() {
    // Goal: an exit saved before exit evidence existed needs its own identity.
    // Method: save an exit for the selected PID with no evidence at all.
    let scratch = Scratch::new("unidentified-exit");
    let path = recording_path(&scratch.0);
    let exit = SecondEvent {
        exit: None,
        ..unidentified_exit(1, 1)
    };
    record_watched(&path, exit, |_, _| {});

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(!work.exited);
}

/// The selected creation's own exit, whose final usage read found it gone after a
/// sample saw `user_ns` and `system_ns`.
fn minimum_exit(user_ns: u64, system_ns: u64) -> SecondEvent {
    SecondEvent {
        exit: Some(ExitEvidence {
            watched_unique_id: NonZeroU64::new(1),
            pid_version: Some(0),
            parent: None,
            exit_awake_ns: Err(ExitTimeUnavailable::Unread),
            cpu: ExitCPU::Minimum {
                user_ns,
                system_ns,
                reason: FinalCPUUnavailable::UsageGone,
            },
            image: Ok(crate::exit::Image {
                first_tick: 1,
                last_tick: 3,
            }),
        }),
        identity: job(),
        program: 0,
        ..unidentified_exit(1, 1)
    }
}

#[test]
fn a_minimum_stays_apart_from_the_total_and_the_sampled_rate() {
    // Goal: a lower bound never stands in for the final reading.
    // Method: save a 150 ms and 0 ms minimum after 100 ms of sampled user time.
    let scratch = Scratch::new("minimum");
    let path = recording_path(&scratch.0);
    record_watched(&path, minimum_exit(150_000_000, 0), |_, _| {});

    let page = focused(&path, tool(START..START + 3), &job());
    let work = page.lifetime.unwrap();

    assert!(work.exited);
    assert_eq!(work.user.minimum_ns, Some(150_000_000));
    assert_eq!(work.system.minimum_ns, Some(0));
    assert_eq!(work.user.lifetime_ns, None);
    assert_eq!(work.user.unplaced_ns, None);
    assert_eq!(work.user.located_ns, Some(100_000_000));
    assert_eq!(page.sampled.change_ns, 100_000_000);
}

#[test]
fn two_different_minimums_publish_no_minimum() {
    // Goal: conflicting lower bounds publish neither counter's bound.
    // Method: save the same creation's exit twice with different minimums.
    let scratch = Scratch::new("minimum-twice");
    let path = recording_path(&scratch.0);
    record_watched(&path, minimum_exit(150_000_000, 0), |tick, second| {
        if tick == 3 {
            second.events.push(SecondEvent {
                number: 2,
                ..minimum_exit(120_000_000, 0)
            });
        }
    });

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(work.conflict);
    assert!(work.user.conflict);
    assert_eq!(work.user.minimum_ns, None);
    assert_eq!(work.system.minimum_ns, None);
}

#[test]
fn a_minimum_above_the_final_reading_is_a_conflict() {
    // Goal: a verified total below what an earlier read saw cannot be trusted.
    // Method: save a verified 120 ms total and a 150 ms minimum for one creation.
    use crate::exit::FinalCPU;
    let scratch = Scratch::new("minimum-above-total");
    let path = recording_path(&scratch.0);
    let mut verified = minimum_exit(0, 0);
    let evidence = verified.exit.as_mut().unwrap();
    evidence.exit_awake_ns = Ok(1);
    evidence.cpu = ExitCPU::Verified(FinalCPU {
        user_ns: Some(120_000_000),
        system_ns: Some(0),
        start_awake_ns: None,
    });
    record_watched(&path, verified, |tick, second| {
        if tick == 3 {
            second.events.push(SecondEvent {
                number: 2,
                ..minimum_exit(150_000_000, 0)
            });
        }
    });

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(work.user.conflict);
    assert_eq!(work.user.lifetime_ns, Some(120_000_000));
    assert_eq!(work.user.unplaced_ns, None);
    assert_eq!(work.user.minimum_ns, None);
    assert_eq!(work.system.minimum_ns, None);
}

#[test]
fn a_watched_exit_without_identity_keeps_its_minimum() {
    // Goal: a creation read that failed at exit still leaves the earlier reading.
    // Method: save a minimum behind only the selected creation's watch.
    let scratch = Scratch::new("watched-minimum");
    let path = recording_path(&scratch.0);
    let mut exit = unidentified_exit(1, 1);
    exit.exit.as_mut().unwrap().cpu = ExitCPU::Minimum {
        user_ns: 0,
        system_ns: 40_000_000,
        reason: FinalCPUUnavailable::Creation(model::apps::ProgramUnavailable::Gone),
    };
    record_watched(&path, exit, |tick, second| {
        if tick == 2 {
            second.processes[0].usage.values[USER_NS] = 0;
        }
    });

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(work.exited);
    assert!(!work.conflict);
    assert_eq!(work.user.located_ns, Some(0));
    assert_eq!(work.user.minimum_ns, Some(0));
    assert_eq!(work.system.minimum_ns, Some(40_000_000));
    assert_eq!(work.system.lifetime_ns, None);
}

/// Save the job's named start or exec, `image`, at tick 1 and the exit its watch saw at
/// tick 2, with no sample in either. Return the Mac so a later run can seal the file.
fn record_image_and_exit(
    path: &Path,
    image: EventKind,
    identity: ProcessIdentity,
) -> (Mac, Process) {
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 0);
    second.events.push(SecondEvent {
        exit: None,
        number: 1,
        kind: image,
        identity,
        program: 0,
    });
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    second_at(&mut second, &mac, 2, 0);
    second.events.push(SecondEvent {
        number: 2,
        ..unidentified_exit(1, 1)
    });
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    (mac, process)
}

#[test]
fn a_job_seen_only_at_its_start_and_watched_exit_is_found_and_ended() {
    // Goal: a short job reaches its lifetime with no sample, before and after sealing.
    // Method: search by name, then focus the member the search returns.
    let scratch = Scratch::new("start-and-watched-exit");
    let path = recording_path(&scratch.0);
    let (mac, process) = record_image_and_exit(&path, EventKind::Start { coalition: 0 }, job());
    let inspect = || {
        let found = super::search::search(&path, START..START + 2, None, None, "tool", || false)
            .unwrap()
            .unwrap();
        let member = found.members.first().cloned();
        let page = member
            .as_ref()
            .map(|member| focused(&path, tool(START..START + 2), &member.identity));
        (
            member,
            page.map(|page| (page.rows, page.sampled, page.lifetime)),
        )
    };

    let open = inspect();
    drop(process);
    drop(Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap());
    let sealed = inspect();

    let (member, page) = open;
    let member = member.unwrap();
    assert_eq!(member.identity, job());
    assert_eq!(member.group.executable, b"tool");
    let (rows, sampled, lifetime) = page.unwrap();
    assert!(rows.is_empty());
    assert_eq!(sampled, super::SampledCPU::default());
    let work = lifetime.unwrap();
    assert!(work.exited);
    assert_eq!(work.user.lifetime_ns, None);
    assert_eq!(work.user.measured, 0);
    assert_eq!(work.user.unavailable, 0);
    assert_eq!((Some(member), Some((rows, sampled, Some(work)))), sealed);
}

#[test]
fn a_final_reading_replaces_a_lower_minimum() {
    // Goal: a verified total is the only lifetime reading shown, even above its bound.
    // Method: save a verified 120 ms total and a 110 ms minimum above 100 ms of changes.
    use crate::exit::FinalCPU;
    let scratch = Scratch::new("minimum-below-total");
    let path = recording_path(&scratch.0);
    let mut verified = minimum_exit(0, 0);
    let evidence = verified.exit.as_mut().unwrap();
    evidence.exit_awake_ns = Ok(1);
    evidence.cpu = ExitCPU::Verified(FinalCPU {
        user_ns: Some(120_000_000),
        system_ns: None,
        start_awake_ns: None,
    });
    record_watched(&path, verified, |tick, second| {
        if tick == 3 {
            second.events.push(SecondEvent {
                number: 2,
                ..minimum_exit(110_000_000, 5)
            });
        }
    });

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(!work.user.conflict);
    assert_eq!(work.user.lifetime_ns, Some(120_000_000));
    assert_eq!(work.user.minimum_ns, None);
    assert_eq!(work.system.lifetime_ns, None);
    assert_eq!(work.system.minimum_ns, None);
}

#[test]
fn a_watched_exit_after_the_range_leaves_the_lifetime_open() {
    // Goal: a watch extends no further than the seconds the user selected.
    // Method: cut the range before the tick that saved the exit.
    let scratch = Scratch::new("watched-after-range");
    let path = recording_path(&scratch.0);
    record_watched(&path, unidentified_exit(1, 1), |_, _| {});

    let work = focused(&path, tool(START..START + 2), &job())
        .lifetime
        .unwrap();

    assert!(!work.exited);
}

#[test]
fn a_watched_exit_with_pid_zero_is_a_conflict() {
    // Goal: a watch never ties an exit to a creation without a process ID.
    // Method: select a creation whose rows all name PID 0, then save its watched exit.
    let scratch = Scratch::new("watched-pid-zero");
    let path = recording_path(&scratch.0);
    record_watched(&path, unidentified_exit(0, 1), |_, second| {
        for process in &mut second.processes {
            process.identity.pid = 0;
        }
    });
    let identity = ProcessIdentity { pid: 0, ..job() };

    let work = focused(&path, tool(START..START + 3), &identity)
        .lifetime
        .unwrap();

    assert!(work.conflict);
    assert!(!work.exited);
}

#[test]
fn a_start_outside_the_range_or_boot_or_program_selects_nothing() {
    // Goal: a start selects a lifetime only inside the selected scope.
    // Method: focus the start-only job past its start, on another boot, and in another App.
    let scratch = Scratch::new("start-scope");
    let path = recording_path(&scratch.0);
    let recording = record_image_and_exit(&path, EventKind::Start { coalition: 0 }, job());
    let read = |selection, boot| {
        let mut incident = Incident::for_process(&path, selection, boot, &job()).unwrap();
        for _ in 0..incident.pages_max() {
            let page = incident.page().unwrap();
            let Some(continuation) = page.continuation else {
                return page.lifetime;
            };
            incident = continuation;
        }
        panic!("query exceeded the page bound")
    };
    let other = Selection {
        app: b"/Applications/Other.app",
        ..tool(START..START + 2)
    };

    let later = read(tool(START + 1..START + 2), BOOT);
    let other_boot = read(tool(START..START + 2), BOOT + 1);
    let other_app = read(other, BOOT);

    assert_eq!(later, None);
    assert_eq!(other_boot, None);
    assert_eq!(other_app, None);
    drop(recording);
}

#[test]
fn a_search_names_a_member_by_its_sample_rather_than_its_start() {
    // Goal: an exec between start and sample cannot leave the search on the older image.
    // Method: save the job's start with one PID version and its sample with the next.
    let scratch = Scratch::new("start-then-sample");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 0);
    second.events.push(SecondEvent {
        exit: None,
        number: 1,
        kind: EventKind::Start { coalition: 0 },
        identity: job(),
        program: 0,
    });
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    second_at(&mut second, &mac, 2, 1);
    second.processes[0].identity.pid_version = 3;
    assert_eq!(process.append(&second), Outcome::Written);

    let found = super::search::search(&path, START..START + 2, None, None, "tool", || false)
        .unwrap()
        .unwrap();

    assert_eq!(found.members.len(), 1);
    assert_eq!(found.members[0].identity.pid_version, 3);
}

#[test]
fn a_start_with_another_pid_is_a_conflict() {
    // Goal: a start cannot name the selected creation under a different PID.
    // Method: save a start for the sampled creation's kernel ID with another PID.
    let scratch = Scratch::new("start-other-pid");
    let path = recording_path(&scratch.0);
    record_watched(&path, unidentified_exit(1, 1), |tick, second| {
        if tick == 1 {
            second.events.push(SecondEvent {
                exit: None,
                number: 2,
                kind: EventKind::Start { coalition: 0 },
                identity: ProcessIdentity { pid: 2, ..job() },
                program: 0,
            });
        }
    });

    let work = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert!(work.conflict);
}

#[test]
fn a_located_change_above_the_minimum_publishes_no_minimum() {
    // Goal: the last cumulative reading cannot be below the changes it includes.
    // Method: save a 50 ms user minimum after 100 ms of located user time.
    let scratch = Scratch::new("minimum-below-located");
    let path = recording_path(&scratch.0);
    record_watched(&path, minimum_exit(50_000_000, 0), |_, _| {});

    let page = focused(&path, tool(START..START + 3), &job());
    let work = page.lifetime.unwrap();

    assert!(work.conflict);
    assert!(work.user.conflict);
    assert_eq!(work.user.minimum_ns, None);
    assert_eq!(work.system.minimum_ns, None);
    assert_eq!(work.user.located_ns, Some(100_000_000));
    assert_eq!(page.sampled.change_ns, 100_000_000);
}

#[test]
fn a_job_seen_only_at_its_exec_and_watched_exit_is_found_and_ended() {
    // Goal: an exec names the program when the start was dropped, and adds no sample.
    // Method: save a named exec and a watch-only exit, then search and focus the job.
    let scratch = Scratch::new("exec-and-watched-exit");
    let path = recording_path(&scratch.0);
    let recording = record_image_and_exit(&path, EventKind::Exec, job());

    let found = super::search::search(&path, START..START + 2, None, None, "tool", || false)
        .unwrap()
        .unwrap();
    let page = focused(&path, tool(START..START + 2), &found.members[0].identity);

    assert_eq!(found.members.len(), 1);
    assert_eq!(found.members[0].identity, job());
    assert!(page.rows.is_empty());
    assert_eq!(page.sampled, super::SampledCPU::default());
    let work = page.lifetime.unwrap();
    assert!(work.exited);
    assert_eq!(work.user.measured, 0);
    drop(recording);
}

#[test]
fn a_start_and_a_sample_with_different_start_times_conflict() {
    // Goal: two creation times for one kernel ID are contradictory, even after search
    // names the member by its sample.
    // Method: save a start and a later sample with different start times, then a minimum.
    let scratch = Scratch::new("start-time-conflict");
    let path = recording_path(&scratch.0);
    record_watched(&path, minimum_exit(150_000_000, 0), |tick, second| {
        for process in &mut second.processes {
            process.identity.start_awake_ns = 7;
        }
        if tick == 1 {
            second.events.push(SecondEvent {
                exit: None,
                number: 2,
                kind: EventKind::Start { coalition: 0 },
                identity: ProcessIdentity {
                    start_awake_ns: 5,
                    ..job()
                },
                program: 0,
            });
        }
    });

    let found = super::search::search(&path, START..START + 3, None, None, "tool", || false)
        .unwrap()
        .unwrap();
    let member = &found.members[0].identity;
    let work = focused(&path, tool(START..START + 3), member)
        .lifetime
        .unwrap();
    let unknown = focused(&path, tool(START..START + 3), &job())
        .lifetime
        .unwrap();

    assert_eq!(member.start_awake_ns, 7);
    assert!(work.conflict);
    assert_eq!(work.user.minimum_ns, None);
    assert!(unknown.conflict);
    assert_eq!(unknown.user.minimum_ns, None);
}

#[test]
fn a_start_with_a_contradictory_start_time_cannot_select_the_lifetime() {
    // Goal: an invalid start never stands in for the selected program.
    // Method: focus the start-only job with a start time its start contradicts.
    let scratch = Scratch::new("start-time-invalid");
    let path = recording_path(&scratch.0);
    let started = ProcessIdentity {
        start_awake_ns: 5,
        ..job()
    };
    let recording = record_image_and_exit(&path, EventKind::Start { coalition: 0 }, started);
    let identity = ProcessIdentity {
        start_awake_ns: 9,
        ..job()
    };

    let mut incident =
        Incident::for_process(&path, tool(START..START + 2), BOOT, &identity).unwrap();
    let page = incident.page().unwrap();
    assert!(page.continuation.is_none());
    incident = Incident::for_process(&path, tool(START..START + 2), BOOT, &job()).unwrap();
    let valid = incident.page().unwrap();

    assert_eq!(page.lifetime, None);
    assert!(valid.lifetime.is_some());
    drop(recording);
}
