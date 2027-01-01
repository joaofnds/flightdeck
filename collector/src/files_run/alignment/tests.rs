use super::{AFTER_RENEWAL_NS, Alignment, LOOK_TICKS, NEAR_NS, SLEPT_TICKS, SLIDE_NS_MAX};
use crate::files_run::{TICK_PERIOD_NS, TickRecorded};
use collector::clock::{ObservationTimes, Timebase};
use collector::schedule::Schedule;

const MILLISECOND_NS: u64 = 1_000_000;
/// The ticks a run takes here, more than the longest way to a place of the second, which is ten
/// steps, or as many as were taken and ten more where the wall clock turns it back.
const TICKS: u64 = 20;
/// How long after its deadline a tick is done, where nothing holds it up.
const DONE_NS: u64 = 40 * MILLISECOND_NS;

/// The start of a run, in nanoseconds: how far into a wall second, how long after a renewal, and
/// how far the wall clock is set forward after its fourth tick.
#[derive(Clone, Copy, Debug)]
struct Start {
    into_second: u64,
    after_renewal: u64,
    set_forward: u64,
}

/// A tick as it fell due, in nanoseconds: its wall time and how long after the last renewal.
struct Due {
    wall_ns: u64,
    after_renewal_ns: u64,
}

/// The ticks of a run that began as `start` says and learned of the renewal as tick 1 ended.
fn ticks_from(start: Start) -> Vec<Due> {
    let timebase = Timebase::read().unwrap();
    let period = timebase.ticks(TICK_PERIOD_NS).unwrap();
    let mut schedule = Schedule::starting_now(period).unwrap();
    let mut alignment = Alignment::new(timebase).unwrap();
    let begun = schedule.deadline(1);
    let renewed_at = begun - timebase.ticks(start.after_renewal).unwrap();

    (1..=TICKS)
        .map(|tick| {
            let due = schedule.deadline(tick);
            let set_forward = if tick > 4 { start.set_forward } else { 0 };
            let since_start = timebase.nanoseconds(due - begun).unwrap();
            let wall_ns = TICK_PERIOD_NS + start.into_second + since_start + set_forward;
            let times = ObservationTimes {
                wall_ns: wall_ns + DONE_NS,
                continuous_ns: timebase.nanoseconds(due).unwrap() + DONE_NS,
                awake_ns: 0,
            };
            let renewal = (tick == 1).then_some(renewed_at);
            alignment
                .ease(&mut schedule, tick, renewal, &times)
                .unwrap();
            Due {
                wall_ns,
                after_renewal_ns: timebase.nanoseconds((due - renewed_at) % period).unwrap(),
            }
        })
        .collect()
}

/// Every start 37 ms apart in both the wall second and the time after a renewal, with the wall
/// clock left alone and set 300 ms forward.
fn starts() -> impl Iterator<Item = Start> {
    let places = || (0..1_000).step_by(37).map(|place| place * MILLISECOND_NS);
    places().flat_map(move |into_second| {
        places().flat_map(move |after_renewal| {
            [0, 300 * MILLISECOND_NS].map(|set_forward| Start {
                into_second,
                after_renewal,
                set_forward,
            })
        })
    })
}

#[test]
fn ticks_come_to_fall_due_just_after_a_renewal() {
    // Goal: wherever in the second a recorder starts, its ticks reach the moment the power they
    // read covers their own second, and stay there.
    // Method: from every start, read how long after a renewal the last two ticks fall due.
    let near = AFTER_RENEWAL_NS - NEAR_NS..=AFTER_RENEWAL_NS + NEAR_NS;

    let astray = starts().find(|&start| {
        let ticks = ticks_from(start);
        let mut last = ticks.iter().rev().take(2);
        !last.all(|due| near.contains(&due.after_renewal_ns))
    });

    assert!(astray.is_none(), "{astray:?}");
}

#[test]
fn ticks_on_their_way_leave_no_wall_second_without_one_and_give_none_two() {
    // Goal: a recording has one reading of every second, whichever way its ticks move.
    // Method: from every start, read the wall second of each tick from the fifth on, past the one
    // after which the wall clock is set.
    let torn = starts().find(|&start| {
        let ticks = ticks_from(start);
        let mut seconds = ticks[4..].iter().map(|due| due.wall_ns / TICK_PERIOD_NS);
        let first = seconds.next().unwrap();
        !seconds.eq(first + 1..first + TICKS - 4)
    });

    assert!(torn.is_none(), "{torn:?}");
}

#[test]
fn ticks_on_their_way_stay_about_a_second_apart() {
    // Goal: a chart that draws a reading a second never waits for one while the ticks move.
    // Method: from every start whose wall clock is left alone, read the time between two ticks.
    // The conversion from clock ticks rounds down by at most a nanosecond on each side.
    let longest = starts()
        .filter(|start| start.set_forward == 0)
        .flat_map(|start| {
            let ticks = ticks_from(start);
            let between = |pair: &[Due]| pair[1].wall_ns - pair[0].wall_ns;
            ticks.windows(2).map(between).collect::<Vec<_>>()
        })
        .map(|between| between.abs_diff(TICK_PERIOD_NS))
        .max()
        .unwrap();

    assert!(longest.abs_diff(SLIDE_NS_MAX) <= 100, "{longest}");
}

#[test]
fn looks_for_a_renewal_every_ten_minutes() {
    // Goal: ticks follow a renewal that moved, at the cost of a look in ten minutes.
    // Method: record ticks up to the second look and name those that ask for one.
    let mut alignment = Alignment::new(Timebase::read().unwrap()).unwrap();

    let looks: Vec<_> = (1..=LOOK_TICKS * 2)
        .filter(|&tick| {
            let recorded = TickRecorded {
                tick,
                following: tick + 1,
            };
            alignment.looks(&recorded, tick)
        })
        .collect();

    assert_eq!(vec![LOOK_TICKS, LOOK_TICKS * 2], looks);
}

#[test]
fn looks_for_a_renewal_after_a_sleep() {
    // Goal: a Mac that wakes gives the power of the right second at once, not ten minutes later.
    // Method: miss as many ticks as a sleep does before a tick is read and while it is, and one
    // fewer, as a slow tick may.
    let requested = 2;
    let slept = TickRecorded {
        tick: requested + SLEPT_TICKS,
        following: requested + SLEPT_TICKS + 1,
    };
    let slept_reading = TickRecorded {
        tick: requested,
        following: requested + SLEPT_TICKS + 1,
    };
    let slow = TickRecorded {
        tick: requested,
        following: requested + SLEPT_TICKS,
    };

    let looks = [slept, slept_reading, slow].map(|recorded| {
        let mut alignment = Alignment::new(Timebase::read().unwrap()).unwrap();
        alignment.looks(&recorded, requested)
    });

    assert_eq!([true, true, false], looks);
}
