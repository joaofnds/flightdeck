use recording_files::second::{Absence, Second};

use super::{FilesDictionary, Room, SecondFill, UNIDENTIFIED};
use crate::processes::{Process, Task, Usage};
use crate::programs::ProgramDictionary;
use crate::ring::{
    IdentityObservation, ProcessCreation, ProcessIdentity, ProgramBytes, UsageAvailability,
};

fn intern(dictionary: &mut FilesDictionary, name: &[u8], app: Option<&[u8]>) -> u32 {
    let mut reference = None;
    dictionary
        .intern_program(
            &ProgramBytes {
                executable_name: name,
                app_path: app,
            },
            &mut reference,
        )
        .unwrap();
    reference.unwrap().files_number().unwrap()
}

#[test]
fn the_same_program_takes_one_entry_and_another_its_own() {
    // Goal: a run names each program once, so its processes group into one App.
    // Method: intern a helper twice, the same name in another bundle, and a bare tool.
    let mut dictionary = FilesDictionary::new();

    let helper = intern(&mut dictionary, b"Helper", Some(b"/Applications/Brave.app"));
    let again = intern(&mut dictionary, b"Helper", Some(b"/Applications/Brave.app"));
    let other = intern(&mut dictionary, b"Helper", Some(b"/Applications/Zed.app"));
    let tool = intern(&mut dictionary, b"Helper", None);

    assert_eq!(helper, again);
    assert_eq!(
        [helper, other, tool].map(|entry| entry != UNIDENTIFIED),
        [true; 3]
    );
    assert_ne!(helper, other);
    assert_ne!(helper, tool);
    assert_ne!(other, tool);
    assert_eq!(
        dictionary.program(other).app_path,
        Some(&b"/Applications/Zed.app"[..])
    );
    assert_eq!(dictionary.program(tool).app_path, None);
    assert_eq!(
        dictionary.program(UNIDENTIFIED).executable_name,
        b"unidentified"
    );
}

fn process(pid: i32, user_ns: u64) -> Process {
    Process {
        pid,
        usage: Usage {
            awake_ns_at_start: 0,
            user_ns,
            system_ns: 0,
            energy_nj: 0,
            instructions: 0,
            super_instructions: 0,
            cycles: 0,
            idle_wakeups: 0,
            interrupt_wakeups: 0,
            pageins: 0,
            resident_bytes: 4096,
            footprint_bytes: 4096,
            disk_read_bytes: 0,
            disk_written_bytes: 0,
        },
        task: Task {
            threads: 2,
            faults: 0,
            context_switches: 0,
            mach_syscalls: 0,
            unix_syscalls: 0,
        },
    }
}

fn identity(pid: i32, unique_id: u64) -> IdentityObservation {
    IdentityObservation {
        pid,
        usage: UsageAvailability::Measured,
        identity: ProcessIdentity::Measured {
            creation: ProcessCreation {
                unique_id,
                pid_version: 0,
            },
            program: crate::ring::ProgramReference::files_entry(1),
        },
    }
}

/// The user time a row holds after `fill` pushes `read` for tick `tick`, or why it holds none.
fn user_time(
    fill: &mut SecondFill,
    read: &Process,
    unique_id: u64,
    tick: u64,
) -> Result<i64, Option<Absence>> {
    let mut second = Second::new();
    fill.process_push(
        &mut second,
        read,
        Some(&identity(read.pid, unique_id)),
        tick,
        &|reference| reference.files_number().unwrap(),
    );
    let usage = second.processes[0].usage;
    if usage.has(0) {
        Ok(usage.values[0])
    } else {
        Err(usage.absences[0])
    }
}

#[test]
fn a_counter_is_its_change_since_the_tick_before_of_the_same_creation() {
    // Goal: a second holds each counter's change, and withholds one that would cross a gap, a
    // new creation under the pid, or a counter that went back (docs/recording-format.md, What
    // one second holds).
    // Method: push one pid's rows over ticks 0, 1, 3, 4 with a new creation at 4 and back at 5.
    let mut fill = SecondFill::with_room(Room {
        cpus: 1,
        coalitions: 1,
    });

    let first = user_time(&mut fill, &process(42, 100), 7, 0);
    let next = user_time(&mut fill, &process(42, 150), 7, 1);
    let after_gap = user_time(&mut fill, &process(42, 170), 7, 3);
    let new_creation = user_time(&mut fill, &process(42, 10), 8, 4);
    let went_back = user_time(&mut fill, &process(42, 5), 8, 5);

    assert_eq!(first, Err(Some(Absence::NoBaseline)));
    assert_eq!(next, Ok(50));
    assert_eq!(after_gap, Err(Some(Absence::NoBaseline)));
    assert_eq!(new_creation, Err(Some(Absence::OtherCreation)));
    assert_eq!(went_back, Err(Some(Absence::WentBack)));
}
