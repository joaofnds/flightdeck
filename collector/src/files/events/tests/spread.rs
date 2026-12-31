use super::recorder::Recorder;
use super::*;

/// Two pages for each tick over which a burst is saved.
const BLOCKS: usize = 2 * BURST_TICKS;

fn recorder(name: &str, processes: usize) -> Recorder {
    let root = scratch::directory().join(format!("event-spread-{name}"));
    Recorder::start_with(&root, processes)
}

#[test]
fn each_tick_after_a_burst_saves_an_equal_part_of_it() {
    // Goal: no second pays for a whole burst, on a Mac that runs many processes.
    // Method: as `check_parts` says.
    check_parts("parts-many", 12_000);
}

#[test]
fn each_tick_after_a_burst_saves_an_equal_part_of_it_on_a_mac_of_few_processes() {
    // Goal: the same where every sweep takes the one block there is for it.
    // Method: as `check_parts` says.
    check_parts("parts-few", 1_000);
}

/// Queues one tick at a time after a burst and counts the pages once the writer had time to save
/// more than it should, which a slow machine can only miss.
fn check_parts(name: &str, processes: usize) {
    let mut recorder = recorder(name, processes);
    recorder.send(BLOCKS);
    let burst = recorder.queue_saved().unwrap();
    let mut staged = vec![settled(&recorder, 0)];

    for part in 1..BURST_TICKS {
        recorder.queue_unsaved().unwrap();
        staged.push(settled(&recorder, 2 * part));
    }
    let last = recorder.queue_unsaved().unwrap();

    wait_for_tick(&recorder.writer, last).unwrap();
    let expected: Vec<_> = (0..BURST_TICKS).map(|part| 2 * part).collect();
    assert_eq!(staged, expected);
    recorder.check(burst, 0, BLOCKS);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_burst_whose_second_was_not_saved_leaves_the_next_one_its_own_ticks() {
    // Goal: events that no page will hold bring forward no page of the burst after them.
    // Method: end a tick whose sample was not saved after as many events, then a saved one, and
    // count the pages at that tick and at the next.
    let mut recorder = recorder("unsaved", 12_000);
    recorder.send(BLOCKS);
    recorder.queue_unsaved().unwrap();
    recorder.send(BLOCKS);

    recorder.queue_saved().unwrap();
    let at_once = settled(&recorder, 0);
    recorder.queue_unsaved().unwrap();
    let after_a_tick = settled(&recorder, 2);

    assert_eq!((at_once, after_a_tick), (0, 2));
    recorder.writer.finish().unwrap();
}

/// The pages saved a moment after there were at least `pages`.
fn settled(recorder: &Recorder, pages: usize) -> usize {
    recorder.wait_for_staged(|staged| staged >= pages);
    thread::sleep(Duration::from_millis(50));
    recorder.staged()
}

#[test]
fn a_burst_waits_for_no_tick_while_what_waits_fills_half_its_file() {
    // Goal: the writer keeps room in the file for the next burst.
    // Method: spill 35 MB of a 64 MiB file in one burst, and see pages saved with no tick after it.
    let mut recorder = recorder("crowded", 12_000);
    recorder.send_longest(48);

    recorder.queue_saved().unwrap();

    recorder.wait_for_staged(|staged| staged >= 1);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_burst_waits_for_no_tick_once_the_run_stops() {
    // Goal: a stop loses no event of the last burst.
    // Method: stop right after a burst and read it back.
    let mut recorder = recorder("stop", 12_000);
    recorder.send(BLOCKS);
    let burst = recorder.queue_saved().unwrap();
    let events = recorder.events();

    recorder.writer.finish().unwrap();

    let part = u32::try_from(burst).unwrap();
    let count = BLOCKS * BLOCK_EVENTS;
    let group = events
        .join(open_name(0, [3; 16], part).as_str())
        .join(format!("{burst}.0.{count}"));
    check_pages(&group, burst, part, count, 0);
}
