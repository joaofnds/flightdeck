use super::*;

const MILLISECOND_NS: u64 = 1_000_000;

#[test]
fn reads_a_working_process_on_the_next_beat() {
    // Goal: what a compiler's process uses after its last reading stays small.
    // Method: a process four beats old that used 4 of the 25 ms since it was read, over an eighth.
    assert_eq!(Some(1), beats_to_next(4, 1, 4 * MILLISECOND_NS, 1));
}

#[test]
fn counts_the_cpu_time_of_every_core_as_work() {
    // Goal: a process on several cores uses more than the time that passed, and still works.
    // Method: 400 ms of CPU time in a beat.
    assert_eq!(Some(1), beats_to_next(4, 1, 400 * MILLISECOND_NS, 1));
}

#[test]
fn reads_a_resting_process_half_as_often_each_time() {
    // Goal: a process that waits costs few reads.
    // Method: one that used 2 of 25 ms, under an eighth, and then nothing of 50.
    assert_eq!(Some(2), beats_to_next(1, 1, 2 * MILLISECOND_NS, 1));
    assert_eq!(Some(4), beats_to_next(3, 2, 0, 1));
}

#[test]
fn reads_a_process_at_rest_for_a_second_no_more() {
    // Goal: the ticks' own readings do once they come as often.
    // Method: a process that rested through 20 beats, half a second.
    assert_eq!(None, beats_to_next(39, 20, 0, 1));
}

#[test]
fn reads_an_old_working_process_less_often() {
    // Goal: the reads of a process fall with its age, since the last part of a long life is a
    // small part of it.
    // Method: one at work for 10 s, and one for 50 s, a fiftieth of which is a tick.
    assert_eq!(Some(8), beats_to_next(400, 1, 25 * MILLISECOND_NS, 1));
    assert_eq!(None, beats_to_next(2_000, 36, 900 * MILLISECOND_NS, 1));
}

#[test]
fn reads_each_of_many_working_processes_less_often() {
    // Goal: a build with a hundred compilers costs the recorder no more than one with thirty.
    // Method: as many as one beat reads, one more, and the most there can be.
    let next = |count| beats_to_next(4, 1, 25 * MILLISECOND_NS, count);

    assert_eq!(Some(1), next(READS_PER_BEAT));
    assert_eq!(Some(2), next(READS_PER_BEAT + 1));
    assert_eq!(Some(32), next(YOUNG_MAX));
}
