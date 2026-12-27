use super::{processes_order, seconds_codes, seconds_read, table_codes, table_read};
use crate::Refusal;
use crate::convert::usize_from_u32;
use crate::open_file::{FileProcess, Rows};
use crate::second::ProcessIdentity;
use crate::test_files::{codes_pushed, codes_read};

fn process(pid: i32, unique_id: u64, pid_version: i32, start_awake_ns: u64) -> FileProcess {
    FileProcess {
        identity: ProcessIdentity {
            pid,
            unique_id,
            pid_version,
            start_awake_ns,
        },
        program: Some(0),
    }
}

/// The codes of the table `processes`, whose programs are their own, and the processes in the
/// order they give them.
fn written(processes: &[FileProcess]) -> (Vec<u64>, Vec<FileProcess>) {
    let (mut order, mut places) = (Vec::new(), Vec::new());
    processes_order(processes, &mut order, &mut places);
    let codes = codes_pushed(|push| {
        table_codes(
            processes,
            &order,
            |process| processes[process].program,
            push,
        )
    });
    let ordered = order
        .iter()
        .map(|&process| processes[usize_from_u32(process)])
        .collect();
    (codes.unwrap(), ordered)
}

fn read(codes: &[u64], count: usize, programs: usize) -> Result<Vec<FileProcess>, Refusal> {
    let mut processes = Rows::with_capacity(count);
    codes_read(codes, |mut codes| {
        table_read(&mut codes, count, programs, &mut processes)?;
        codes.end()
    })?;
    Ok(processes.to_vec())
}

#[test]
fn a_table_reads_back_in_the_order_of_the_kernel_s_ids() {
    // Goal: no identity changes, whatever a table holds.
    // Method: write a table of processes out of order, one whose start was not read, two of one
    // process before and after it was, and fields at their widest, and read it.
    let table = [
        process(700, 9_000, 18_000, 5_000_000),
        process(12, 0, 0, 0),
        process(i32::MAX, u64::MAX, i32::MIN, u64::MAX / 4),
        process(701, 9_001, 18_002, 0),
        process(701, 9_001, 18_002, 5_100_000),
        FileProcess {
            program: None,
            ..process(3, 0, 0, 0)
        },
        process(i32::MIN, 1, i32::MAX, 1),
    ];

    let (codes, ordered) = written(&table);

    assert_eq!(read(&codes, table.len(), 1), Ok(ordered.clone()));
    let ids: Vec<(u64, i32)> = ordered
        .iter()
        .map(|process| (process.identity.unique_id, process.identity.pid))
        .collect();
    assert_eq!(
        ids,
        [
            (0, 3),
            (0, 12),
            (1, i32::MIN),
            (9_000, 700),
            (9_001, 701),
            (9_001, 701),
            (u64::MAX, i32::MAX)
        ]
    );
}

#[test]
fn processes_the_kernel_made_one_after_another_take_codes_of_nothing() {
    // Goal: a build that starts thousands of processes costs little more than their starts.
    // Method: write processes whose id and pid grow by one and version by two, as those an exec
    // each starts do, all of one program, and count the codes that are not zero but for the
    // starts and the program.
    let count = 1_000;
    let table: Vec<FileProcess> = (0..count)
        .map(|place: u64| {
            let grown = i32::try_from(place).unwrap();
            process(600 + grown, 9_000 + place, 20_000 + 2 * grown, 1 + place)
        })
        .collect();

    let (codes, _) = written(&table);

    let fields: Vec<usize> = codes
        .chunks(table.len())
        .map(|field| field.iter().filter(|&&code| code != 0).count())
        .collect();
    assert_eq!(
        fields[..3],
        [count, 1, 1].map(|held| usize::try_from(held).unwrap())
    );
}

macro_rules! refused_table_cases {
    ($($name:ident: $edit:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a damaged table names no process the Mac did not have.
            // Method: change the codes of a table of two processes and read it.
            let (mut codes, _) = written(&[process(1, 1, 1, 1), process(2, 2, 3, 2)]);
            assert!(read(&codes, 2, 1).is_ok());
            let edit: fn(&mut Vec<u64>) = $edit;

            edit(&mut codes);

            assert_eq!(read(&codes, 2, 1), Err(Refusal));
        }
    )*};
}

// The codes are two ids, two pids, two versions, two starts and two programs.
refused_table_cases! {
    refuses_a_pid_past_an_i32: |codes| codes[2] = 1 << 33;
    refuses_a_version_past_an_i32: |codes| codes[4] = 1 << 33;
    refuses_a_program_past_the_programs: |codes| codes[9] = 2;
    refuses_a_table_that_ends_early: |codes| assert!(codes.pop().is_some());
}

const SECONDS: usize = 60;

fn seconds_written(presence: &[u128]) -> Vec<u64> {
    codes_pushed(|push| seconds_codes(presence, SECONDS, push)).unwrap()
}

fn presence_read(codes: &[u64], owners: usize, seconds: usize) -> Result<Vec<u128>, Refusal> {
    let mut presence = vec![7];
    codes_read(codes, |mut codes| {
        seconds_read(&mut codes, owners, seconds, &mut presence)?;
        codes.end()
    })?;
    Ok(presence)
}

#[test]
fn the_seconds_an_owner_ran_in_read_back() {
    // Goal: a process has a row in the seconds it had one in and in no other.
    // Method: write the seconds of owners that ran throughout, never, for one second at either
    // end, with gaps, and with only their ends, and read them.
    let presence = [
        (1 << 60) - 1,
        0,
        1,
        1 << 59,
        0b1011_0110 << 20,
        1 | (1 << 59),
    ];

    let codes = seconds_written(&presence);

    assert_eq!(presence_read(&codes, 6, SECONDS), Ok(presence.to_vec()));
}

#[test]
fn seconds_past_the_low_half_of_a_bitmap_read_back() {
    // Goal: a minute of more than 64 seconds, as a wall clock set back makes, keeps its last ones.
    // Method: write a file of 120 seconds whose owner missed second 100, and read it.
    let presence = [((1 << 120) - 1) & !(1_u128 << 100)];

    let codes = codes_pushed(|push| seconds_codes(&presence, 120, push)).unwrap();

    assert_eq!(presence_read(&codes, 1, 120), Ok(presence.to_vec()));
}

#[test]
fn an_owner_that_ran_throughout_takes_one_code() {
    // Goal: the processes that run all minute, most of them, cost next to nothing.
    // Method: write owners that ran throughout and count the codes that are not zero.
    let codes = seconds_written(&[(1 << 60) - 1; 50]);

    assert_eq!(codes.iter().filter(|&&code| code != 0).count(), 50);
}

macro_rules! refused_seconds_cases {
    ($($name:ident: $edit:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a damaged column places no row in a second its owner had none in.
            // Method: change the codes of an owner of seconds 10 to 19 but 15 and read them.
            let mut codes = seconds_written(&[0b11_1101_1111 << 10]);
            assert_eq!(codes, [11, 40, 1 << 15, 0]);
            let edit: fn(&mut Vec<u64>) = $edit;

            edit(&mut codes);

            assert_eq!(presence_read(&codes, 1, SECONDS), Err(Refusal));
        }
    )*};
}

refused_seconds_cases! {
    refuses_a_first_second_past_the_file: |codes| codes[0] = 61;
    refuses_a_last_second_before_the_first: |codes| codes[1] = 50;
    refuses_a_last_second_before_the_file: |codes| codes[1] = 60;
    refuses_a_missing_second_outside_those_it_ran_in: |codes| codes[2] = 1 << 9;
    refuses_the_first_second_as_missing: |codes| codes[2] = 1 << 10;
    refuses_the_last_second_as_missing: |codes| codes[2] = 1 << 19;
    refuses_a_missing_second_past_the_file: |codes| codes[3] = 1;
}
