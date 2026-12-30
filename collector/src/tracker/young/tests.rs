use super::*;

/// A pace whose ticks are milliseconds.
const PACE: Pace = Pace {
    first: 25,
    last: 1_000,
    together: 5,
};

#[test]
fn reads_a_working_process_again_as_soon_as_the_first_time() {
    // Goal: what a compiler's process uses after its last reading stays small.
    // Method: a process 100 ms old that used 4 of the 25 ms since it was read, over an eighth.
    assert_eq!(Some(25), PACE.next(100, 25, 4));
}

#[test]
fn counts_the_cpu_time_of_every_core_as_work() {
    // Goal: a process on several cores uses more than the time that passed, and still works.
    // Method: 400 ms of CPU time in 25 ms.
    assert_eq!(Some(25), PACE.next(100, 25, 400));
}

#[test]
fn reads_a_resting_process_half_as_often_each_time() {
    // Goal: a process that waits costs few reads.
    // Method: one that used 2 of 25 ms, under an eighth, and then nothing of 50.
    assert_eq!(Some(50), PACE.next(25, 25, 2));
    assert_eq!(Some(100), PACE.next(75, 50, 0));
}

#[test]
fn reads_a_process_at_rest_for_a_second_no_more() {
    // Goal: the ticks' own readings do once they come as often.
    // Method: a process that rested through 500 ms.
    assert_eq!(None, PACE.next(975, 500, 0));
}

#[test]
fn reads_an_old_working_process_less_often() {
    // Goal: the reads of a process fall with its age, since the last part of a long life is a
    // small part of it.
    // Method: one at work for 10 s, and one for 50 s, a fiftieth of which is a tick.
    assert_eq!(Some(200), PACE.next(10_000, 25, 25));
    assert_eq!(None, PACE.next(50_000, 900, 900));
}
