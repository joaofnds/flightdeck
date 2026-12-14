use std::num::NonZeroU64;
use std::path::Path;

use super::{
    Crash, MORNING, Mac, Outcome, Process, Scratch, Second, Step, files, names, no_steps,
    open_part, recording_path, run, second_at,
};
use crate::exit::{ExitCPU, ExitEvidence, FinalCPU, Image, Parent};
use crate::lifecycle::Failure;
use crate::minute::MinuteFile;
use crate::open_file::DecodedFile;
use crate::second::{EventKind, ExitNoticed, SecondEvent};

#[test]
fn a_repeated_recovery_keeps_only_the_exits_of_whole_ticks_across_both_formats() {
    // Goal: a restart keeps each complete exit with just the evidence its minute held.
    // Method: seal a legacy minute, cut the next minute's last record short, interrupt
    // its seal before rename, then restart and read both minutes.
    let scratch = Scratch::new("recover-exits");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(MORNING);
    let measured = record_until_torn_exit(&path, &mut mac);

    let interrupted = Process::start(&path, &mac, run(2), &mut interrupt_seal);
    assert!(matches!(interrupted, Err(Failure::Crash)));
    drop(Process::start(&path, &mac, run(3), &mut no_steps).unwrap());

    assert!(names(&path.join("open")).is_empty());
    assert_eq!(sealed_exits(&path), [(1, 1, None), (2, 2, Some(measured))]);
}

fn record_until_torn_exit(path: &Path, mac: &mut Mac) -> ExitEvidence {
    let mut process = Process::start(path, mac, run(1), &mut no_steps).unwrap();
    let mut second = Second::new();
    append_exit(&mut process, &mut second, mac, 1, None);
    mac.wait(60);
    let measured = measured_exit(mac, 2);
    append_exit(&mut process, &mut second, mac, 2, Some(&measured));
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    mac.wait(1);
    let torn = measured_exit(mac, 3);
    append_exit(&mut process, &mut second, mac, 3, Some(&torn));
    drop(process);

    let file = std::fs::File::options()
        .write(true)
        .open(open_part(path, 1))
        .unwrap();
    file.set_len(file.metadata().unwrap().len() - 1).unwrap();

    measured
}

fn measured_exit(mac: &Mac, tick: u64) -> ExitEvidence {
    ExitEvidence {
        watched_unique_id: NonZeroU64::new(tick),
        pid_version: Some(0),
        parent: Some(Parent {
            unique_id: NonZeroU64::new(8).unwrap(),
            original_pid_version: 3,
        }),
        exit_awake_ns: Ok(mac.continuous_ns - 1),
        cpu: ExitCPU::Verified(FinalCPU {
            user_ns: Some(200_000_000),
            system_ns: Some(100_000_000),
            start_awake_ns: Some(0),
        }),
        image: Ok(Image {
            first_tick: tick,
            last_tick: tick,
        }),
    }
}

fn append_exit(
    process: &mut Process,
    second: &mut Second,
    mac: &Mac,
    tick: u64,
    exit: Option<&ExitEvidence>,
) {
    second_at(second, mac, tick, 1);
    let row = &mut second.processes[0];
    row.identity.pid = i32::try_from(tick).unwrap();
    row.identity.unique_id = tick;
    second.events.push(SecondEvent {
        number: tick,
        kind: EventKind::Exit(ExitNoticed::OnExit),
        identity: row.identity,
        program: row.program,
        exit: exit.copied(),
    });

    assert_eq!(process.append(second), Outcome::Written);
}

fn interrupt_seal(step: Step) -> Result<(), Crash> {
    if step == Step::MinuteWritten {
        Err(Crash)
    } else {
        Ok(())
    }
}

fn sealed_exits(path: &Path) -> Vec<(u64, u64, Option<ExitEvidence>)> {
    let mut decoded = DecodedFile::new();
    let mut exits = Vec::new();
    for (date, name) in files(path) {
        let file = std::fs::File::open(path.join(date).join(name)).unwrap();
        let mut minute = MinuteFile::read(&file).unwrap();
        minute.decode_whole(&file, &mut decoded).unwrap();
        let [tick] = decoded.tables.ticks.as_slice() else {
            panic!("each minute keeps one whole tick");
        };
        let [event] = decoded.events.as_slice() else {
            panic!("each tick keeps one exit");
        };
        exits.push((tick.tick, event.number, event.exit));
    }

    exits
}
