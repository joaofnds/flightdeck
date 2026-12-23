use super::{
    MORNING, Mac, Outcome, Process, Scratch, Second, files, names, no_steps, recording_path, run,
    second_at,
};
use crate::minute::MinuteFile;
use crate::open_file::DecodedFile;
use crate::second::{
    COALITION_READINGS, EventKind, PROGRAM_UNREAD, SecondCoalition, SecondEvent, Usage,
};

#[test]
fn restart_keeps_a_full_event_batch_and_the_tick_after_it() {
    // Goal: a tick at all three row limits survives recovery in full.
    // Method: append a burst between two small ticks, restart and decode the seal.
    let scratch = Scratch::new("recover-burst");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    write_burst(
        Process::start(&path, &mac, run(1), &mut no_steps).unwrap(),
        &mut mac,
    );

    drop(Process::start(&path, &mac, run(2), &mut no_steps).unwrap());

    let parts = files(&path);
    assert_eq!(parts.len(), 1);
    let (day, name) = &parts[0];
    let minute = std::fs::File::open(path.join(day).join(name)).unwrap();
    let mut decoded = DecodedFile::new();
    MinuteFile::read(&minute)
        .unwrap()
        .decode_whole(&minute, &mut decoded)
        .unwrap();
    assert_eq!(decoded.seconds.len(), 3);
    assert_eq!(decoded.seconds[1].processes.len(), 32_736);
    assert_eq!(decoded.seconds[1].coalitions.len(), 32_736);
    assert_eq!(decoded.seconds[1].events, 1..20_737);
    assert_eq!(decoded.seconds[2].events, 20_737..20_738);
    assert_eq!(decoded.events.len(), 20_738);
    for (index, event) in decoded.events.iter().enumerate() {
        assert_eq!(event.number, u64::try_from(index).unwrap() + 1);
    }
    assert!(names(&path.join("open")).is_empty());
    assert!(names(&path.join("damaged")).is_empty());
}

fn write_burst(mut process: Process, mac: &mut Mac) {
    let mut second = Second::new();
    let mut number = 0;
    for (tick, rows, count) in [(1, 1, 1), (2, 32_736, 20_736), (3, 1, 1)] {
        second_at(&mut second, mac, tick, rows);
        for owner in 1..=rows {
            second.coalitions.push(SecondCoalition {
                coalition: u64::try_from(owner).unwrap(),
                program: PROGRAM_UNREAD,
                usage: Usage::read([0; COALITION_READINGS]),
            });
        }
        for _ in 0..count {
            number += 1;
            second.events.push(SecondEvent {
                number,
                kind: EventKind::Exec,
                identity: second.processes[0].identity,
                program: 0,
                exit: None,
            });
        }
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
}
