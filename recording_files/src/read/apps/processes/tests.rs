use super::{OwnerProcess, process_key};
use crate::second::ProcessIdentity;

const BOOT: u128 = 7;
const ZSH: ProcessIdentity = ProcessIdentity {
    pid: 600,
    unique_id: 90_210,
    pid_version: 1,
    start_awake_ns: 5_000,
};

#[test]
fn a_pid_given_to_another_process_is_another_owner() {
    // Goal: macOS reuses pids, so two processes of one pid and name never share a line.
    // Method: change the unique ID, and then the boot, since a boot counts its IDs anew.
    let key = process_key(BOOT, &ZSH, b"zsh");
    let next = ProcessIdentity {
        unique_id: 90_211,
        ..ZSH
    };

    assert_ne!(process_key(BOOT, &next, b"zsh"), key);
    assert_ne!(process_key(BOOT + 1, &ZSH, b"zsh"), key);
}

#[test]
fn an_owner_s_key_names_the_process_it_was_made_for() {
    // Goal: a row of a table leads to the process it reads and no other.
    // Method: make the key of a process and read it back.
    let (kind, key) = process_key(BOOT, &ZSH, b"zsh");

    let process = OwnerProcess::of(kind, &key).unwrap();

    assert_eq!(process.boot, BOOT);
    assert_eq!(process.unique_id, ZSH.unique_id);
    assert_eq!(process.pid, ZSH.pid);
    assert_eq!(process.executable_name, b"zsh");
}

#[test]
fn a_process_stays_one_owner_while_it_runs_one_program() {
    // Goal: what macOS tells of a process at one tick and not at another splits no line.
    // Method: change the pid version, as an exec of the same program does, and lose the start.
    let again = ProcessIdentity {
        pid_version: 2,
        start_awake_ns: 0,
        ..ZSH
    };

    assert_eq!(
        process_key(BOOT, &again, b"zsh"),
        process_key(BOOT, &ZSH, b"zsh")
    );
}

#[test]
fn the_start_tells_processes_with_no_unique_id_apart() {
    // Goal: a process whose unique ID macOS withholds still shares no line with the next of its
    // pid.
    // Method: change the start alone.
    let unnumbered = ProcessIdentity {
        unique_id: 0,
        ..ZSH
    };
    let later = ProcessIdentity {
        start_awake_ns: 9_000,
        ..unnumbered
    };

    assert_ne!(
        process_key(BOOT, &later, b"zsh"),
        process_key(BOOT, &unnumbered, b"zsh")
    );
}
