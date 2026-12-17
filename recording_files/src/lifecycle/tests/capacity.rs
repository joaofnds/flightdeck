use super::{
    MORNING, Mac, Process, Recording, Scratch, Second, files, names, no_steps, recording_path, run,
    second_at,
};
use crate::minute::MinuteFile;
use crate::names::open_name;
use crate::open_file::{DecodedFile, OpenFileWriter, OpenHeader};
use crate::second::{COALITION_READINGS, EventKind, SecondCoalition, SecondEvent, Usage};

#[test]
fn restart_keeps_a_larger_event_batch_and_the_tick_after_it() {
    // Goal: a rollback must not isolate a complete tick as a torn tail.
    // Method: restart with an open part from a larger writer and decode the seal.
    let scratch = Scratch::new("recover-burst");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    write_burst(&Recording::open(&path).unwrap(), &mut mac);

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
    assert_eq!(decoded.seconds[1].processes.len(), 30_432);
    assert_eq!(decoded.seconds[1].coalitions.len(), 30_432);
    assert_eq!(decoded.seconds[1].events, 1..18_433);
    assert_eq!(decoded.seconds[2].events, 18_433..18_434);
    assert_eq!(decoded.events.len(), 18_434);
    for (index, event) in decoded.events.iter().enumerate() {
        assert_eq!(event.number, u64::try_from(index).unwrap() + 1);
    }
    assert!(names(&path.join("open")).is_empty());
    assert!(names(&path.join("damaged")).is_empty());
}

fn write_burst(recording: &Recording, mac: &mut Mac) {
    let header = OpenHeader {
        run: run(1),
        part: 0,
        wall_minute: mac.wall_ns / 60_000_000_000, // Floors to the containing minute.
        boot: mac.boot,
        retention_offset_ns: i64::try_from(mac.wall_ns - mac.continuous_ns).unwrap(),
        facts: &[0; 8],
    };
    let name = open_name(header.wall_minute, header.run, header.part);
    let mut file = recording.open_directory().create_file(&name).unwrap();
    let mut writer = OpenFileWriter::new();
    writer.begin(&header, &mut file).unwrap();
    let mut second = Second::new();
    let mut number = 0;
    // Introduce some coalitions early so the burst adds only 28,384 new keys
    // to the fixture writer's undo log.
    for (tick, rows, count) in [(1, 2_048, 1), (2, 30_432, 18_432), (3, 1, 1)] {
        second_at(&mut second, mac, tick, rows);
        for owner in 1..=rows {
            second.coalitions.push(SecondCoalition {
                coalition: u64::try_from(owner).unwrap(),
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
        writer.write_fixture_tick(&second, &mut file);
        mac.wait(1);
    }
}
