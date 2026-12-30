use super::*;

const COUNT: Result<i32, Failure> = Ok(70);
/// The files of the process with this unique ID have their turn in the seconds ending in 5.
const UNIQUE_ID: u64 = 335;
const AT: u64 = 1_001 * SECOND_NS;

/// The scans of one process, a second apart from `AT`, that read these counts.
fn scans<const N: usize>(counts: [Result<i32, Failure>; N]) -> [bool; N] {
    let mut calls = None;
    let mut at = AT;
    counts.map(|count| {
        let next = Calls::after(calls.as_ref(), count, UNIQUE_ID, at);
        calls = Some(next);
        at += SECOND_NS;
        next.files_stand()
    })
}

#[test]
fn files_stand_from_the_third_scan_that_reads_the_same_count() {
    // Goal: a call under way at one scan has a second to end before its count vouches for
    // anything. Method: read one count at three scans in a row.
    assert_eq!(scans([COUNT; 3]), [false, false, true]);
}

#[test]
fn a_new_call_has_the_files_read_at_that_scan_and_the_next() {
    // Goal: any change of the count ends what the scans before it knew. Method: let files stand,
    // then change the count once.
    let changed = Ok(71);

    let stand = scans([COUNT, COUNT, COUNT, changed, changed, changed]);

    assert_eq!(stand, [false, false, true, false, false, true]);
}

#[test]
fn a_count_that_wrapped_or_fell_is_a_change_too() {
    // Goal: only an equal count vouches for the files. Method: read a lower one.
    assert_eq!(
        scans([COUNT, COUNT, COUNT, Ok(-70)]),
        [false, false, true, false]
    );
}

#[test]
fn a_count_at_the_kernels_ceiling_never_vouches_for_the_files() {
    // Goal: a process past two billion calls still has its files read. The kernel stops its count
    // there, so equal counts say nothing. Method: read the ceiling at every scan.
    assert_eq!(scans([Ok(i32::MAX); 4]), [false; 4]);
}

#[test]
fn an_unread_count_never_vouches_for_the_files() {
    // Goal: two failures in a row are no evidence. Method: fail every read, then only one of them.
    let failed = Err(Failure::Unreadable);

    assert_eq!(scans([failed; 4]), [false; 4]);
    assert_eq!(
        scans([COUNT, COUNT, COUNT, failed, COUNT, COUNT, COUNT]),
        [false, false, true, false, false, false, true]
    );
}

#[test]
fn a_quiet_process_has_its_files_read_in_one_second_of_ten() {
    // Goal: a file another process renamed shows its new name within ten seconds, and processes
    // take their turns apart. Method: scan two of them for twenty seconds past the first scans.
    let turns = |unique_id: u64| {
        let mut calls = None;
        (0..23)
            .filter(|second| {
                let next = Calls::after(calls.as_ref(), COUNT, unique_id, AT + second * SECOND_NS);
                calls = Some(next);
                *second > 2 && !next.files_stand()
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(turns(UNIQUE_ID), [4, 14]);
    assert_eq!(turns(UNIQUE_ID + 1), [3, 13]);
}

#[test]
fn files_last_read_ten_seconds_ago_are_read_out_of_turn() {
    // Goal: missed ticks and sleep cannot keep an old name past ten seconds. Method: scan at a
    // second that is not the process's turn, just before and at ten seconds after the last read,
    // with one scan between that let the files stand.
    let read = Calls::after(None, COUNT, UNIQUE_ID, AT);
    let repeated = Calls::after(Some(&read), COUNT, UNIQUE_ID, AT);
    let stood = Calls::after(Some(&repeated), COUNT, UNIQUE_ID, AT + SECOND_NS);
    let after = |elapsed| Calls::after(Some(&stood), COUNT, UNIQUE_ID, AT + elapsed);

    assert!(stood.files_stand());
    assert!(after(10 * SECOND_NS - 1).files_stand());
    assert!(!after(10 * SECOND_NS).files_stand());
    assert!(!after(3_600 * SECOND_NS).files_stand());
}

#[test]
fn the_count_grows_only_while_its_process_calls_the_kernel() {
    // Goal: the kernel's own count can tell a quiet process from a busy one. Method: read a child
    // stopped twice, then this process around one call.
    let own = i32::try_from(std::process::id()).unwrap();
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = i32::try_from(child.id()).unwrap();

    let quiet = (0..200).any(|_attempt| {
        let first = read(pid);
        std::thread::sleep(std::time::Duration::from_millis(20));
        first.is_ok() && first == read(pid)
    });
    let before = read(own).unwrap();
    std::fs::metadata("/").unwrap();
    let after = read(own).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();

    assert!(quiet);
    assert!(after > before);
    assert_eq!(read(pid), Err(Failure::Gone));
}
