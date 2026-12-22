use super::*;
use crate::exit::ExitCPU;
use crate::second::{Attribution, PROGRAM_UNREAD, ProgramUnavailable, SYSTEM_NS};

/// The awake clock of `record_lifetime`'s third tick.
const THIRD_AWAKE_NS: u64 = 62 * SECOND_NS;

/// Gives the process and its exit at tick 4 `start` and its whole 300 ms as that tick's change.
fn started_before_the_last_tick(second: &mut Second, start: u64) {
    let row = &mut second.processes[0];
    row.identity.start_awake_ns = start;
    row.usage.values[USER_NS] = 300_000_000;
    row.usage.values[SYSTEM_NS] = 0;
    let event = &mut second.events[0];
    event.identity.start_awake_ns = start;
    let ExitCPU::Verified(cpu) = &mut event.exit.as_mut().unwrap().cpu else {
        unreachable!("the fixture saves a verified exit");
    };
    cpu.start_awake_ns = Some(start);
}

#[test]
fn a_job_between_two_ticks_has_a_rate_and_nothing_left_unplaced() {
    // Goal: a job no tick read alive did all its work in the one second that holds it.
    // Method: start it on the clock of the tick before, the earliest start that counts, and
    // save its exit row with everything it used.
    let scratch = Scratch::new("birth-between");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            started_before_the_last_tick(second, THIRD_AWAKE_NS);
        } else {
            second.processes.clear();
        }
    });

    let page = selected(&path, START..START + 4);
    let work = page.lifetime.unwrap();

    assert_eq!(page.sampled.percent_one_core(), Some(30.0));
    assert_eq!(work.user.located_ns, Some(300_000_000));
    assert_eq!(work.user.unplaced_ns, Some(0));
    assert!(!work.partial);
}

#[test]
fn a_new_process_s_first_reading_joins_its_later_ones() {
    // Goal: a process read alive soon after it started has its first change placed too.
    // Method: start it after tick 1 and give its first reading 40 ms, the rest of its 300 ms.
    let scratch = Scratch::new("birth-live");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 2 {
            let row = &mut second.processes[0];
            row.identity.start_awake_ns = 60 * SECOND_NS + 1;
            row.usage = crate::second::Usage::read([0; crate::second::PROCESS_READINGS]);
            row.usage.values[USER_NS] = 40_000_000;
        }
    });

    let work = selected(&path, START..START + 4).lifetime.unwrap();

    assert_eq!(work.user.located_ns, Some(300_000_000));
    assert_eq!(work.user.unplaced_ns, Some(0));
}

#[test]
fn a_hold_on_a_new_process_s_first_second_has_its_rate() {
    // Goal: a hold gives the second's rate, and leaves the work unplaced, since the held second
    // alone does not show that the process started inside it.
    // Method: hold the tick that saved the job of the first test.
    let scratch = Scratch::new("birth-held");
    let path = recording_path(&scratch.0);
    record_lifetime(&path, |tick, second| {
        if tick == 4 {
            started_before_the_last_tick(second, THIRD_AWAKE_NS);
        } else {
            second.processes.clear();
        }
    });

    let page = selected(&path, START + 3..START + 4);

    assert_eq!(page.sampled.percent_one_core(), Some(30.0));
    assert_eq!(page.lifetime.unwrap().user.located_ns, None);
}

mod when_the_change_is_not_all_since_the_start {
    use super::*;

    #[test]
    fn a_process_older_than_the_tick_before_has_no_rate() {
        // Goal: a change with no earlier reading of an older process has no known span.
        // Method: start the process a nanosecond before the clock of the tick before.
        let scratch = Scratch::new("birth-older");
        let path = recording_path(&scratch.0);
        record_lifetime(&path, |tick, second| {
            if tick == 4 {
                started_before_the_last_tick(second, THIRD_AWAKE_NS - 1);
            } else {
                second.processes.clear();
            }
        });

        let page = selected(&path, START..START + 4);
        let work = page.lifetime.unwrap();

        assert_eq!(page.sampled.percent_one_core(), None);
        assert_eq!(work.user.located_ns, None);
        assert_eq!(work.user.unplaced_ns, None);
    }

    #[test]
    fn a_process_the_tick_before_read_in_another_app_has_no_rate() {
        // Goal: a process can start just after a tick's clock and still be read by that tick, so
        // the next change is only what followed that reading.
        // Method: read the new process at tick 3 under a program no read named, then at tick 4
        // under the selected App.
        let scratch = Scratch::new("birth-foreign");
        let path = recording_path(&scratch.0);
        record_lifetime(&path, |tick, second| match tick {
            3 => {
                let row = &mut second.processes[0];
                row.identity.start_awake_ns = THIRD_AWAKE_NS + 1;
                row.identity.pid_version = 3;
                row.program = PROGRAM_UNREAD;
                row.attribution = Attribution::ProgramUnread(ProgramUnavailable::Refused);
            }
            4 => started_before_the_last_tick(second, THIRD_AWAKE_NS + 1),
            _ => second.processes.clear(),
        });

        let page = selected(&path, START..START + 4);

        assert_eq!(page.sampled.percent_one_core(), None);
        assert_eq!(page.lifetime.unwrap().user.located_ns, None);
    }

    #[test]
    fn a_new_process_after_a_missed_tick_has_no_rate() {
        // Goal: a tick after a missed one has no time to divide by.
        // Method: give the last tick a number that skips one.
        let scratch = Scratch::new("birth-missed");
        let path = recording_path(&scratch.0);
        record_lifetime(&path, |tick, second| {
            if tick == 4 {
                started_before_the_last_tick(second, THIRD_AWAKE_NS);
                second.tick.tick = 5;
                second.tick.elapsed_ns = None;
            } else {
                second.processes.clear();
            }
        });

        let page = selected(&path, START..START + 4);

        assert_eq!(page.sampled.percent_one_core(), None);
        assert_eq!(page.lifetime.unwrap().user.located_ns, None);
    }
}
