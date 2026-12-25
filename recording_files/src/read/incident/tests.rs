use super::{Incident, ReadingName, Selection};
use crate::apps::KeyKind;
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::read::{Points, Reader};
use crate::second::{NetworkBytes, NetworkRow, Second, USER_NS};

mod births;

const START: u64 = 1_796_119_260;
const RUN: [u8; 16] = [1; 16];

#[test]
fn a_hold_reads_network_bytes_only_from_the_selected_process_and_tick() {
    // Give two ticks in one wall second different network readings for the same
    // process. Check both processes before and after the minute seals.
    let scratch = Scratch::new("held-network");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 0, 2);
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    second_at(&mut second, &mac, 1, 2);
    second.network.push(NetworkRow {
        row: 1,
        bytes: NetworkBytes::default(),
    });
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    mac.step_wall(-1);
    second_at(&mut second, &mac, 2, 2);
    let bytes = NetworkBytes {
        other_rx: 42,
        partial: true,
        ..NetworkBytes::default()
    };
    second.network.push(NetworkRow { row: 1, bytes });
    assert_eq!(process.append(&second), Outcome::Written);
    let inspect = |index: usize| {
        let selection = Selection {
            held: Some(ReadingName {
                wall_second: START + 1,
                run: RUN,
                part: 0,
                tick: 2,
            }),
            seconds: START + 1..START + 2,
            ..tool()
        };
        let identity = &second.processes[index].identity;
        let page = Incident::for_process(&path, selection, 1, identity)
            .unwrap()
            .page()
            .unwrap();
        assert_eq!(page.rows.len(), 1);
        page.rows[0].network
    };

    let open = [inspect(0), inspect(1)];
    drop(process);
    drop(Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap());
    let sealed = [inspect(0), inspect(1)];

    assert_eq!(open, [None, Some(bytes)]);
    assert_eq!(sealed, open);
}

#[test]
fn two_ticks_in_one_wall_second_keep_their_own_cpu() {
    // Goal: a hold distinguishes two equal-duration ticks sharing one second.
    // Method: step the wall clock back one second after a full core goes idle.
    let scratch = Scratch::new("held-cpu");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 0, 1);
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    for tick in 1..=2 {
        second_at(&mut second, &mac, tick, 1);
        second.processes[0].usage.values[USER_NS] = if tick == 1 { 1_000_000_000 } else { 0 };
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        mac.step_wall(-1);
    }

    let inspect = || {
        let percent = |tick: Option<u64>| {
            let held = tick.map(|tick| ReadingName {
                wall_second: START + 1,
                run: RUN,
                part: 0,
                tick,
            });
            let page = Incident::open(
                &path,
                Selection {
                    held,
                    seconds: START + 1..START + 2,
                    ..tool()
                },
            )
            .unwrap()
            .page()
            .unwrap();
            assert!(page.continuation.is_none());
            page.sampled.percent_one_core()
        };
        [
            percent(Some(1)),
            percent(Some(2)),
            percent(None),
            percent(Some(3)),
        ]
    };
    let open = inspect();
    drop(process);
    drop(Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap());
    let sealed = inspect();

    assert_eq!(open, [Some(100.0), Some(0.0), Some(50.0), None]);
    assert_eq!(sealed, open);
    let mut points = Points::with_apps(&[], &[0]);
    Reader::new()
        .read_at(&path, START + 1..START + 2, Level::Second, &mut points)
        .unwrap();
    let ranks = points.ranked_apps(0).unwrap();
    assert_eq!(ranks.reading(&ranks.ranked()[0]).value, Some(500_000_000.0));
}

fn tool() -> Selection<'static> {
    Selection {
        kind: KeyKind::Bundle,
        app: b"/Applications/Tool.app",
        executable: b"tool",
        seconds: START..START + 1,
        held: None,
    }
}

#[test]
fn the_final_total_includes_the_changes_already_located() {
    // Goal: the initial zero start must not hide a later verified start.
    // Method: store 180 ms and 80 ms after a baseline and a 300 ms final counter.
    let scratch = Scratch::new("located");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, _| {});

    let page = selected(&path, START..START + 4);
    let work = page.lifetime.unwrap();

    assert_eq!(work.start_awake_ns, Some(60 * SECOND_NS + 1));
    assert_eq!(work.user.lifetime_ns, Some(300_000_000));
    assert_eq!(work.user.located_ns, Some(260_000_000));
    assert_eq!(work.user.unplaced_ns, Some(40_000_000));
    assert_eq!(work.system.unplaced_ns, Some(0));
    assert_eq!(page.sampled.change_ns, 260_000_000);
    assert_eq!(page.sampled.unavailable, 1);
}

fn selected(path: &std::path::Path, seconds: std::ops::Range<u64>) -> super::Page<'_> {
    let identity = crate::second::ProcessIdentity {
        pid: 1,
        unique_id: 1,
        pid_version: 0,
        start_awake_ns: 0,
    };
    let mut incident =
        Incident::for_process(path, Selection { seconds, ..tool() }, 1, &identity).unwrap();
    for _ in 0..incident.pages_max() {
        let page = incident.page().unwrap();
        if page.continuation.is_none() {
            return page;
        }
        incident = page.continuation.unwrap();
    }
    panic!("query exceeded the page bound")
}

fn record_lifetime(path: &std::path::Path, mut change: impl FnMut(u64, &mut Second)) {
    use crate::second::{Absence, SYSTEM_NS};
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=4 {
        second_at(&mut second, &mac, tick, i32::from(tick > 1));
        if tick == 2 {
            for field in [USER_NS, SYSTEM_NS] {
                second.processes[0]
                    .usage
                    .withhold(field, Absence::NoBaseline);
            }
        }
        if tick == 3 {
            second.processes[0].usage.values[USER_NS] = 180_000_000;
        }
        if tick == 4 {
            second.processes[0].usage.values[USER_NS] = 80_000_000;
            add_exit(&mut second);
        }
        change(tick, &mut second);
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
}

fn add_exit(second: &mut Second) {
    use crate::exit::{ExitCPU, ExitEvidence, FinalCPU, Image};
    use crate::second::{EventKind, ExitNoticed, SecondEvent};
    let start = 60 * SECOND_NS + 1;
    let mut identity = second.processes[0].identity;
    identity.start_awake_ns = start;
    let evidence = ExitEvidence {
        watched_unique_id: std::num::NonZeroU64::new(identity.unique_id),
        pid_version: Some(identity.pid_version),
        parent: None,
        exit_awake_ns: Ok(second.tick.awake_ns - 1),
        cpu: ExitCPU::Verified(FinalCPU {
            user_ns: Some(300_000_000),
            system_ns: Some(0),
            start_awake_ns: Some(start),
        }),
        image: Ok(Image {
            first_tick: 2,
            last_tick: second.tick.tick,
        }),
    };
    second.events.push(SecondEvent {
        exit: Some(evidence),
        number: 1,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        identity,
        program: 0,
    });
}

#[test]
fn a_cut_range_keeps_the_final_reading_apart_from_work_inside_it() {
    // Drop the baseline and its next reading. The last change starts outside the range.
    let scratch = Scratch::new("cut");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, _| {});

    let work = selected(&path, START + 3..START + 4).lifetime.unwrap();

    assert!(work.partial);
    assert_eq!(work.user.lifetime_ns, Some(300_000_000));
    assert_eq!(work.user.located_ns, None);
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn a_cut_range_counts_the_change_its_first_tick_read() {
    // Goal: the CPU time of a range has what the process used in the range's first second.
    // Method: read a last second whose baseline the range leaves out, with 80 ms of user time and
    // 20 ms of the kernel's.
    let scratch = Scratch::new("cut-change");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            second.processes[0].usage.values[crate::second::SYSTEM_NS] = 20_000_000;
        }
    });

    let sampled = selected(&path, START + 3..START + 4).sampled;

    assert_eq!(sampled.change_ns, 100_000_000);
    assert_eq!(sampled.kernel_ns, 20_000_000);
}

#[test]
fn a_final_below_the_measured_changes_exposes_the_conflict() {
    // Raise the second change past the remaining 120 ms and preserve both observations.
    let scratch = Scratch::new("conflicting-total");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            second.processes[0].usage.values[USER_NS] = 121_000_000;
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert!(work.user.conflict);
    assert_eq!(work.user.lifetime_ns, Some(300_000_000));
    assert_eq!(work.user.located_ns, Some(301_000_000));
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn a_job_between_ticks_has_a_total_but_no_sampled_cpu() {
    // The collector saves an exit row with NoBaseline when no sample came before it and its
    // process had not started since the tick before.
    let scratch = Scratch::new("between");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            for field in [USER_NS, crate::second::SYSTEM_NS] {
                second.processes[0]
                    .usage
                    .withhold(field, crate::second::Absence::NoBaseline);
            }
        } else {
            second.processes.clear();
        }
    });

    let page = selected(&path, START..START + 4);
    let work = page.lifetime.unwrap();

    assert_eq!(page.sampled.percent_one_core(), None);
    assert_eq!(work.user.located_ns, None);
    assert_eq!(work.user.lifetime_ns, Some(300_000_000));
    assert_eq!(work.user.unplaced_ns, Some(300_000_000));
}

#[test]
fn a_restart_keeps_located_work_when_the_later_run_sorts_first() {
    // The later run has fewer cores and a lower random ID. Neither changes the earlier rate.
    let scratch = Scratch::new("restart-order");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut second = Second::new();
    let mut process = with_cores(&path, &mac, [2; 16], 12);
    second_at(&mut second, &mac, 1, 1);
    second.processes[0]
        .usage
        .withhold(USER_NS, crate::second::Absence::NoBaseline);
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    second_at(&mut second, &mac, 2, 1);
    second.processes[0].usage.values[USER_NS] = 180_000_000;
    assert_eq!(process.append(&second), Outcome::Written);
    drop(process);
    mac.wait(1);
    let mut restarted = with_cores(&path, &mac, RUN, 4);
    second_at(&mut second, &mac, 1, 1);
    second.tick.elapsed_ns = None;
    add_exit(&mut second);
    second.events[0]
        .exit
        .as_mut()
        .unwrap()
        .image
        .as_mut()
        .unwrap()
        .first_tick = 1;
    second.processes.clear();
    assert_eq!(restarted.append(&second), Outcome::Written);

    let page = selected(&path, START..START + 3);
    let work = page.lifetime.unwrap();

    assert!(!work.conflict);
    assert!(work.partial);
    assert_eq!(work.user.located_ns, Some(180_000_000));
    assert_eq!(work.user.lifetime_ns, Some(300_000_000));
    assert_eq!(work.user.unplaced_ns, None);
    assert_eq!(page.sampled.change_ns, 180_000_000);
}

fn with_cores(path: &std::path::Path, mac: &Mac, run: [u8; 16], cores: u32) -> Process {
    use crate::facts::{Facts, facts_encode};
    let mut encoded = [0; crate::bounds::FACTS_BYTES_MAX];
    let length = facts_encode(
        &Facts {
            cpu_cores: Some(cores),
            ..Facts::default()
        },
        &mut encoded,
    )
    .unwrap();
    Process::start_with_facts(path, mac, run, &encoded[..length], &mut no_steps).unwrap()
}

#[test]
fn an_exec_does_not_move_the_crossing_change_to_a_new_image() {
    // Even a process row marked App must not join different observed image versions.
    let scratch = Scratch::new("exec-boundary");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 2 {
            second.processes[0].identity.pid_version = 3;
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert!(work.partial);
    assert_eq!(work.user.located_ns, Some(80_000_000));
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn a_start_later_than_the_sweep_clock_cannot_confirm_the_residual() {
    // Give the exit a start after an earlier observation of that creation.
    let scratch = Scratch::new("impossible-start");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            let start = 62 * SECOND_NS;
            let event = &mut second.events[0];
            event.identity.start_awake_ns = start;
            let crate::exit::ExitCPU::Verified(cpu) = &mut event.exit.as_mut().unwrap().cpu else {
                unreachable!("the fixture saves a verified exit");
            };
            cpu.start_awake_ns = Some(start);
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert!(work.partial);
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn an_overflow_does_not_move_an_older_change_to_the_next_tick() {
    // An overflow invalidates the next change for that counter alone.
    let scratch = Scratch::new("user-overflow");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 3 {
            second.processes[0]
                .usage
                .withhold(USER_NS, crate::second::Absence::Overflow);
        }
    });

    let page = selected(&path, START..START + 4);
    let work = page.lifetime.unwrap();

    assert_eq!(page.sampled.percent_one_core(), None);
    assert_eq!(work.user.located_ns, None);
    assert_eq!(work.system.measured, 2);
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn a_contradictory_pid_cannot_enter_the_selected_rate() {
    // Use the same boot and kernel ID but a different PID in the requested identity.
    let scratch = Scratch::new("wrong-pid");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, _| {});
    let identity = crate::second::ProcessIdentity {
        pid: 42,
        unique_id: 1,
        pid_version: 0,
        start_awake_ns: 0,
    };

    let page = Incident::for_process(
        &path,
        Selection {
            seconds: START..START + 4,
            ..tool()
        },
        1,
        &identity,
    )
    .unwrap()
    .page()
    .unwrap();

    assert!(page.rows.is_empty());
    assert_eq!(page.sampled.measured, 0);
    assert!(page.lifetime.unwrap().conflict);
}

#[test]
fn a_page_break_in_one_tick_preserves_its_duration_and_generation() {
    // Split a tick over two pages, then read it again with a later append between pages.
    let scratch = Scratch::new("paged-tick");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    let count = i32::try_from(super::PAGE_ROWS_MAX + 1).unwrap();
    second_at(&mut second, &mac, 0, count);
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    second_at(&mut second, &mac, 1, count);
    assert_eq!(process.append(&second), Outcome::Written);
    let read = || {
        Incident::open(
            &path,
            Selection {
                seconds: START + 1..START + 2,
                ..tool()
            },
        )
        .unwrap()
        .page()
        .unwrap()
    };

    let first = read();
    let last = first.continuation.unwrap().page().unwrap();
    let again = read().continuation.unwrap();
    mac.wait(1);
    second_at(&mut second, &mac, 2, 1);
    assert_eq!(process.append(&second), Outcome::Written);
    let again = again.page().unwrap();

    assert_eq!(first.rows.len(), super::PAGE_ROWS_MAX);
    assert_eq!(last.rows.len(), 1);
    assert_eq!(last.rows[0].identity.pid, count);
    assert_eq!(last.sampled.elapsed_ns, SECOND_NS);
    assert_eq!(last.sampled.measured, u64::try_from(count).unwrap());
    assert!(last.continuation.is_none());
    assert_eq!(again.rows, last.rows);
    assert_eq!(again.sampled, last.sampled);
    assert!(again.continuation.is_none());
}

#[test]
fn an_append_leaves_the_pages_of_the_recording_as_it_was_listed() {
    // Goal: a process can be read while the collector writes, and the pages end where the
    // recording did when the first was read.
    // Method: append a tick inside the interval after the first page of three.
    let scratch = Scratch::new("cached-page");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    let count = i32::try_from(2 * super::PAGE_ROWS_MAX + 1).unwrap();
    second_at(&mut second, &mac, 1, count);
    assert_eq!(process.append(&second), Outcome::Written);
    let first = Incident::open(&path, tool()).unwrap().page().unwrap();

    mac.wait(1);
    second_at(&mut second, &mac, 2, 1);
    assert_eq!(process.append(&second), Outcome::Written);
    let middle = first.continuation.unwrap().page().unwrap();
    let last = middle.continuation.unwrap().page().unwrap();

    assert_eq!(middle.rows.len(), super::PAGE_ROWS_MAX);
    assert_eq!(last.rows.len(), 1);
    assert_eq!(last.rows[0].identity.pid, count);
    assert!(last.continuation.is_none());
}

#[test]
fn a_clock_raised_after_append_keeps_this_boot_s_open_ticks_visible() {
    // Goal: a delayed recovery must place open ticks where a seal will place them.
    // Method: warm two parts, then raise the same boot's clock beyond a day's retention.
    let scratch = Scratch::new("raised-open");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 1);
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(60);
    second_at(&mut second, &mac, 2, 1);
    assert_eq!(process.append(&second), Outcome::Written);
    let mut reader = Reader::new();
    let mut points = Points::new(&[]);
    let range = START..START + 61;
    reader
        .read_seconds(&path, range.clone(), &mut points)
        .unwrap();
    assert_eq!(points.count(), 2);

    std::fs::write(path.join("period"), b"86400").unwrap();
    crate::retention::Clock::started_at(&mac.reading())
        .raised_to(START + 90_000)
        .write(&crate::directory::Directory::open(&path).unwrap())
        .unwrap();
    reader
        .read_seconds(&path, range.clone(), &mut points)
        .unwrap();

    assert_eq!(points.count(), 2);
    assert_eq!(
        reader.newest_second(&path, range.end).unwrap(),
        Some(START + 60)
    );
    let page = Incident::open(&path, tool()).unwrap().page().unwrap();
    assert_eq!(page.rows.len(), 1);
}

#[test]
fn a_saved_page_cannot_continue_after_its_open_tick_expires() {
    // Goal: a continuation cannot keep expired rows alive without another append.
    // Method: page through an open tick, then move the saved cutoff past it.
    let scratch = Scratch::new("cached-page-expiry");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    let count = i32::try_from(super::PAGE_ROWS_MAX + 1).unwrap();
    second_at(&mut second, &mac, 1, count);
    assert_eq!(process.append(&second), Outcome::Written);
    let first = Incident::open(&path, tool()).unwrap().page().unwrap();

    crate::read::retention_tests::retention_saved(&path, b"60", START + 61);
    let next = first.continuation.unwrap().page();

    assert!(matches!(next, Err(crate::ReadError::Refused)));
    assert!(
        Incident::open(&path, tool())
            .unwrap()
            .page()
            .unwrap()
            .rows
            .is_empty()
    );
}

#[test]
fn a_change_without_any_saved_predecessor_cannot_supply_a_rate() {
    // The collector can fail its first append and still have a baseline in memory.
    let scratch = Scratch::new("missing-first");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 2, 1);
    assert_eq!(process.append(&second), Outcome::Written);

    let page = Incident::open(&path, tool()).unwrap().page().unwrap();

    assert_eq!(page.sampled.unavailable, 1);
    assert_eq!(page.sampled.percent_one_core(), None);
}

#[test]
fn two_rows_for_one_lifetime_cannot_supply_a_cpu_baseline() {
    // Duplicate the first sample. Only the third tick has a unique predecessor.
    let scratch = Scratch::new("duplicate-baseline");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 2);
    second.processes[1] = second.processes[0];
    assert_eq!(process.append(&second), Outcome::Written);
    for tick in 2..=3 {
        mac.wait(1);
        second_at(&mut second, &mac, tick, 1);
        assert_eq!(process.append(&second), Outcome::Written);
    }

    let page = selected(&path, START + 1..START + 3);

    assert_eq!(page.sampled.unavailable, 1);
    assert_eq!(page.sampled.measured, 1);
    assert_eq!(page.sampled.change_ns, 3_000_000);
}

#[test]
fn two_ticks_in_the_held_part_need_no_earlier_part() {
    // A failed append can leave a torn file before two intact ticks in a new part.
    let scratch = Scratch::new("held-intact");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 1..=3 {
        second_at(&mut second, &mac, tick, 1);
        assert_eq!(process.append(&second), Outcome::Written);
        if tick == 1 {
            process.appender.close();
        }
        mac.wait(1);
    }
    let name = crate::names::open_name(START / 60, RUN, 0);
    std::fs::write(path.join("open").join(name.as_str()), b"torn").unwrap();
    let selection = Selection {
        held: Some(ReadingName {
            wall_second: START + 2,
            run: RUN,
            part: 1,
            tick: 3,
        }),
        seconds: START..START + 3,
        ..tool()
    };

    let first = Incident::open(&path, selection).unwrap().page().unwrap();
    let page = first.continuation.unwrap().page().unwrap();

    assert_eq!(page.sampled.change_ns, 3_000_000);
}

#[test]
fn a_named_hold_ignores_an_unreadable_part_of_another_run() {
    // A torn file shares the minute, but the hold names only the intact file.
    let scratch = Scratch::new("held-run");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, _| {});
    let name = crate::names::open_name(START / 60, [7; 16], 0);
    std::fs::write(path.join("open").join(name.as_str()), b"torn").unwrap();
    let held = Some(ReadingName {
        wall_second: START + 2,
        run: RUN,
        part: 0,
        tick: 3,
    });

    let page = Incident::open(
        &path,
        Selection {
            seconds: START..START + 4,
            held,
            ..tool()
        },
    )
    .unwrap()
    .page()
    .unwrap();

    assert_eq!(page.sampled.change_ns, 180_000_000);
    assert!(page.continuation.is_none());
}

#[test]
fn an_append_failure_leaves_the_following_change_without_a_saved_baseline() {
    // Refuse the new part for tick three, then save an exit after the missing tick.
    let scratch = Scratch::new("failed-append");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 0);
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    second_at(&mut second, &mac, 2, 1);
    second.processes[0]
        .usage
        .withhold(USER_NS, crate::second::Absence::NoBaseline);
    assert_eq!(process.append(&second), Outcome::Written);
    process.appender.close();
    mac.wait(1);
    second_at(&mut second, &mac, 3, 1);
    let blocked = path
        .join("open")
        .join(crate::names::open_name(START / 60, RUN, 1).as_str());
    std::fs::create_dir(&blocked).unwrap();
    assert!(matches!(process.append(&second), Outcome::Gap { .. }));
    std::fs::remove_dir(blocked).unwrap();
    mac.wait(1);
    second_at(&mut second, &mac, 4, 1);
    add_exit(&mut second);
    assert_eq!(process.append(&second), Outcome::Written);

    let page = selected(&path, START..START + 4);
    let work = page.lifetime.unwrap();

    assert!(work.partial);
    assert_eq!(work.user.located_ns, None);
    assert_eq!(work.user.lifetime_ns, Some(300_000_000));
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn eviction_within_a_part_removes_the_earlier_change() {
    // Shorten the saved retention period so only ticks three and four survive.
    let scratch = Scratch::new("eviction");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, _| {});
    crate::read::retention_tests::retention_saved(&path, b"60", START + 62);

    let page = selected(&path, START..START + 4);
    let work = page.lifetime.unwrap();

    assert_eq!(page.rows.len(), 3);
    assert_eq!(work.user.located_ns, Some(80_000_000));
    assert_eq!(work.user.unplaced_ns, None);
    assert!(work.partial);
}

#[test]
fn a_missed_tick_breaks_the_sample_chain() {
    // The final tick follows a skip with no elapsed time, despite a numeric stored change.
    let scratch = Scratch::new("miss");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            second.tick.tick = 5;
            second.tick.elapsed_ns = None;
        }
    });

    let page = selected(&path, START..START + 4);
    let work = page.lifetime.unwrap();

    assert!(work.partial);
    assert_eq!(work.user.located_ns, Some(180_000_000));
    assert_eq!(page.sampled.change_ns, 180_000_000);
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn sleep_extends_the_rate_interval_without_moving_the_exit() {
    // Ten seconds elapse asleep before the last sweep. Only the awake clocks time the job.
    let scratch = Scratch::new("sleep");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            second.tick.wall_ns += 10 * SECOND_NS;
            second.tick.continuous_ns += 10 * SECOND_NS;
            second.tick.elapsed_ns = Some(11 * SECOND_NS);
        }
    });

    let page = selected(&path, START..START + 14);
    let work = page.lifetime.unwrap();

    assert_eq!(page.sampled.elapsed_ns, 12 * SECOND_NS);
    assert_eq!(work.exit_awake_ns, Some(63 * SECOND_NS - 1));
    assert_eq!(work.user.unplaced_ns, Some(40_000_000));
}

#[test]
fn a_reset_marks_just_the_affected_counter_in_conflict() {
    // Let user time go backwards while the system counter still records measured zeros.
    let scratch = Scratch::new("reset");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 3 {
            second.processes[0]
                .usage
                .withhold(USER_NS, crate::second::Absence::WentBack);
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert!(work.user.conflict);
    assert_eq!(work.user.unplaced_ns, None);
    assert_eq!(work.system.unplaced_ns, Some(0));
}

#[test]
fn overlapping_changes_are_not_counted_twice() {
    // A two-second change ending one second after the last overlaps it.
    let scratch = Scratch::new("overlap");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            second.tick.elapsed_ns = Some(2 * SECOND_NS);
        }
    });

    let page = selected(&path, START..START + 4);
    let work = page.lifetime.unwrap();

    assert!(work.conflict);
    assert_eq!(work.user.located_ns, Some(180_000_000));
    assert_eq!(page.sampled.change_ns, 180_000_000);
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn a_hold_after_rollover_excludes_a_stale_change_from_before_overflow() {
    // Split a pair of rows between parts of the same minute and hold only the second.
    let scratch = Scratch::new("held-overflow");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 1);
    second.processes[0]
        .usage
        .withhold(USER_NS, crate::second::Absence::Overflow);
    assert_eq!(process.append(&second), Outcome::Written);
    process.appender.close();
    mac.wait(1);
    second_at(&mut second, &mac, 2, 1);
    assert_eq!(process.append(&second), Outcome::Written);
    let held = Some(ReadingName {
        wall_second: START + 1,
        run: RUN,
        part: 1,
        tick: 2,
    });

    let first = Incident::open(
        &path,
        Selection {
            seconds: START..START + 2,
            held,
            ..tool()
        },
    )
    .unwrap()
    .page()
    .unwrap();
    let page = match first.continuation {
        Some(next) => next.page().unwrap(),
        None => first,
    };

    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.sampled.percent_one_core(), None);
}

#[test]
fn an_interval_starting_at_a_minute_boundary_checks_the_previous_baseline() {
    // The first change in the selected minute follows an overflow in the prior minute.
    let scratch = Scratch::new("range-overflow");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 61);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 1);
    second.processes[0]
        .usage
        .withhold(USER_NS, crate::second::Absence::Overflow);
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(1);
    second_at(&mut second, &mac, 2, 1);
    assert_eq!(process.append(&second), Outcome::Written);

    let page = selected(&path, START..START + 1);

    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.sampled.percent_one_core(), None);
}

#[test]
fn a_process_id_can_only_supply_a_baseline_on_its_own_boot() {
    // Reuse every identifier except the boot while keeping the clocks adjacent.
    let scratch = Scratch::new("other-boot");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, _| {});
    let mut incident = Incident::open(&path, tool()).unwrap();
    incident
        .parts
        .decode(&path, 0, &mut incident.reader, &mut incident.file)
        .unwrap();
    incident.previous.remember(&incident.file, 1, &tool());
    let tick = &incident.file.tables.ticks[2];
    let place = super::Place {
        boot: 2,
        run: RUN,
        part: 1,
        tick: tick.tick,
        wall_ns: tick.wall_ns,
    };
    let id = &incident.file.tables.processes[0].identity;

    let invalid = incident.previous.invalid(&place, tick, id);

    assert_eq!(invalid, [true; 2]);
}

#[test]
fn a_hold_after_sleep_keeps_its_baseline_across_minutes() {
    // Two adjacent sweeps span a minute boundary and ten seconds asleep.
    let scratch = Scratch::new("held-sleep");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START - 61);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(&mut second, &mac, 1, 1);
    assert_eq!(process.append(&second), Outcome::Written);
    mac.wait(11);
    second_at(&mut second, &mac, 2, 1);
    second.tick.awake_ns -= 10 * SECOND_NS;
    second.tick.elapsed_ns = Some(11 * SECOND_NS);
    assert_eq!(process.append(&second), Outcome::Written);
    let selection = Selection {
        held: Some(ReadingName {
            wall_second: START + 10,
            run: RUN,
            part: 1,
            tick: 2,
        }),
        seconds: START + 10..START + 11,
        ..tool()
    };

    let first = Incident::open(&path, selection).unwrap().page().unwrap();
    let page = match first.continuation {
        Some(next) => next.page().unwrap(),
        None => first,
    };

    assert_eq!(page.sampled.elapsed_ns, 11 * SECOND_NS);
    assert_eq!(page.sampled.change_ns, 2_000_000);
}

#[test]
fn an_exec_from_another_app_cannot_supply_a_baseline() {
    // A prior image with a refused program lookup belongs to no named App.
    let scratch = Scratch::new("foreign-image");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 2 {
            let row = &mut second.processes[0];
            row.identity.pid_version = 3;
            row.program = crate::second::PROGRAM_UNREAD;
            row.attribution = crate::second::Attribution::ProgramUnread(
                crate::second::ProgramUnavailable::Refused,
            );
        }
    });

    let page = selected(&path, START..START + 4);

    assert_eq!(page.sampled.change_ns, 80_000_000);
    assert_eq!(page.lifetime.unwrap().user.located_ns, Some(80_000_000));
}

#[test]
fn an_exit_before_the_last_change_breaks_reconciliation() {
    // The final sample claims work beginning half a second after the process exited.
    let scratch = Scratch::new("late-work");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            second.events[0].exit.as_mut().unwrap().exit_awake_ns = Ok(61_500_000_000);
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert!(work.conflict);
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn two_partial_final_readings_cannot_make_one_complete_total() {
    // Goal: a verified total must come from one reading of both counters.
    // Method: overflow a different counter on each of two exits for one creation.
    use crate::exit::ExitCPU;
    let scratch = Scratch::new("split-final");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            let mut other = second.events[0];
            other.number = 2;
            let ExitCPU::Verified(first) = &mut second.events[0].exit.as_mut().unwrap().cpu else {
                unreachable!();
            };
            first.system_ns = None;
            let ExitCPU::Verified(last) = &mut other.exit.as_mut().unwrap().cpu else {
                unreachable!();
            };
            last.user_ns = None;
            second.events.push(other);
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert!(work.conflict);
    assert_eq!(work.user.lifetime_ns, None);
    assert_eq!(work.system.lifetime_ns, None);
    assert_eq!(work.user.located_ns, Some(260_000_000));
}

#[test]
fn a_duplicate_exit_without_evidence_preserves_the_verified_total_once() {
    // Save an exit without a reading immediately before one with a verified reading.
    let scratch = Scratch::new("duplicate-exit");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            let mut verified = second.events[0];
            second.events[0].exit = None;
            verified.number = 2;
            second.events.push(verified);
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert!(work.conflict);
    assert_eq!(work.user.lifetime_ns, Some(300_000_000));
    assert_eq!(work.user.unplaced_ns, None);
}

#[test]
fn an_exec_and_unsampled_exit_in_the_same_tick_have_no_overlapping_changes() {
    // The collector can see the live image and then a new one at exit in one sweep.
    let scratch = Scratch::new("same-tick-exec");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            let mut exit = second.processes[0];
            exit.identity.pid_version = 2;
            for field in [USER_NS, crate::second::SYSTEM_NS] {
                exit.usage
                    .withhold(field, crate::second::Absence::NoBaseline);
            }
            second.processes.push(exit);
            second.events[0].identity.pid_version = 2;
            second.events[0].exit.as_mut().unwrap().pid_version = Some(2);
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert!(work.partial);
    assert!(!work.conflict);
    assert_eq!(work.user.located_ns, Some(260_000_000));
}

#[test]
fn two_runs_cannot_claim_the_same_interval_twice() {
    // Reuse a continuous-clock interval for the same lifetime on either side of restart.
    let scratch = Scratch::new("overlapping-runs");
    let path = recording_path(&scratch.0);
    for run in [RUN, [2; 16]] {
        let mut mac = Mac::booted_at(START - 60);
        let mut process = Process::start(&path, &mac, run, &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        second.tick.elapsed_ns = None;
        second.processes[0]
            .usage
            .withhold(USER_NS, crate::second::Absence::NoBaseline);
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        second_at(&mut second, &mac, 2, 1);
        second.processes[0].usage.values[USER_NS] = 100_000_000;
        assert_eq!(process.append(&second), Outcome::Written);
    }

    let page = selected(&path, START..START + 2);
    let work = page.lifetime.unwrap();

    assert!(work.conflict);
    assert_eq!(work.user.located_ns, None);
    assert_eq!(page.sampled.percent_one_core(), None);
}

#[test]
fn a_full_page_of_a_small_recording_keeps_less_than_five_mib() {
    // Count retained heap capacity at a continuation inside a busy tick.
    let scratch = Scratch::new("detail-heap");
    let path = recording_path(&scratch.0);
    let mac = Mac::booted_at(START - 60);
    let mut process = Process::start(&path, &mac, RUN, &mut no_steps).unwrap();
    let mut second = Second::new();
    second_at(
        &mut second,
        &mac,
        1,
        i32::try_from(super::PAGE_ROWS_MAX + 1).unwrap(),
    );
    assert_eq!(process.append(&second), Outcome::Written);
    let mut held = None;

    let bytes = crate::allocator_count::bytes_kept_by(|| {
        held = Some(Incident::open(&path, tool()).unwrap().page().unwrap());
    });

    assert!(held.unwrap().continuation.is_some());
    assert!(bytes < 5 * 1_024 * 1_024, "{bytes}");
}

#[test]
fn an_unrelated_coalition_column_cannot_hide_a_process() {
    // Damage an independent column after recovery seals the minute.
    use crate::minute::{MINUTE_MAGIC, ids};
    use crate::read::gaps_tests::{column_damaged, minute_file_of};
    let scratch = Scratch::new("columns");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, second| {
        second.coalitions.push(crate::second::SecondCoalition {
            coalition: 7,
            program: crate::second::PROGRAM_UNREAD,
            usage: crate::second::Usage::read([0; crate::second::COALITION_READINGS]),
        });
    });
    let mac = Mac::booted_at(START);
    drop(Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap());
    let file = minute_file_of(&path, START / 60);
    column_damaged(&file, MINUTE_MAGIC, ids::COALITIONS);

    let page = selected(&path, START..START + 4);

    assert_eq!(page.lifetime.unwrap().user.unplaced_ns, Some(40_000_000));
}

#[test]
fn a_frames_column_cannot_reserve_its_stated_output_for_process_detail() {
    // Replace a small column with a frames entry. Only the frames reader may use
    // its wider bounds. Refuse it before allocating the stated ten million bytes.
    use crate::minute::{MINUTE_MAGIC, ids};
    use crate::read::gaps_tests::minute_file_of;
    use crate::test_files::{columns_of, columns_written};

    let scratch = Scratch::new("detail-frames");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, _| {});
    let mac = Mac::booted_at(START);
    drop(Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap());
    let file = minute_file_of(&path, START / 60);
    let mut columns = columns_of(&std::fs::read(&file).unwrap(), MINUTE_MAGIC);
    let seconds = columns
        .0
        .iter_mut()
        .find(|column| column.id == ids::SECONDS)
        .unwrap();
    seconds.count = 1_000_000;
    seconds.frames = Some(10_000_000);
    std::fs::write(&file, columns_written(&columns, MINUTE_MAGIC).unwrap()).unwrap();
    let query = Incident::open(&path, tool()).unwrap();

    let bytes = crate::allocator_count::largest_allocation_in(|| {
        assert!(matches!(query.page(), Err(crate::ReadError::Refused)));
    });

    assert!(bytes < 4 * 1_024 * 1_024, "{bytes}");
}

#[test]
fn process_detail_reads_the_same_rows_above_the_prefetch_limit() {
    // Extend the sealed file with a sparse tail, leaving every column untouched.
    let scratch = Scratch::new("detail-large-minute");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |_, _| {});
    let mac = Mac::booted_at(START);
    drop(Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap());
    let file = crate::read::gaps_tests::minute_file_of(&path, START / 60);
    let before = selected(&path, START..START + 4);
    let target = std::fs::OpenOptions::new().write(true).open(file).unwrap();
    assert!(target.metadata().unwrap().len() < crate::minute::DETAIL_PREFETCH_BYTES_MAX);
    target
        .set_len(crate::minute::DETAIL_PREFETCH_BYTES_MAX + 1)
        .unwrap();

    let after = selected(&path, START..START + 4);

    assert_eq!(before.rows, after.rows);
    assert_eq!(before.sampled, after.sampled);
    assert_eq!(before.lifetime, after.lifetime);
}
