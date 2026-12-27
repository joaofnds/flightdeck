use super::{ProcessEvent, events_codes, events_read, numbers_codes, numbers_read};
use crate::Refusal;
use crate::bounds::{SECOND_EVENTS_MAX, SECONDS_MAX};
use crate::test_files::{codes_pushed, codes_read};

const SECONDS: usize = 60;

fn event(process: u32, second: u16, (kind, noticed): (u8, u8), coalition: u64) -> ProcessEvent {
    ProcessEvent {
        process,
        place: 0,
        second,
        kind,
        noticed,
        coalition,
    }
}

const START: (u8, u8) = (1, 0);
const EXEC: (u8, u8) = (2, 0);
const EXIT: (u8, u8) = (3, 1);
const LATE_EXIT: (u8, u8) = (3, 2);

fn written(events: &[ProcessEvent], processes: usize) -> Vec<u64> {
    codes_pushed(|push| events_codes(events, processes, push)).unwrap()
}

fn read(codes: &[u64], processes: usize) -> Result<Vec<ProcessEvent>, Refusal> {
    let mut events = Vec::new();
    codes_read(codes, |mut codes| {
        events_read(&mut codes, processes, SECONDS, &mut events)?;
        codes.end()
    })?;
    Ok(events)
}

#[test]
fn every_list_of_events_reads_back() {
    // Goal: a process started, ran another program and exited when it did.
    // Method: write processes with no event, with each list bits say, and with lists none do: two
    // execs, an exec before a start, a start noticed as no recorder notices one, and an exit of a
    // coalition.
    let events = [
        event(0, 3, START, 70),
        event(2, 5, START, 71),
        event(2, 5, EXEC, 0),
        event(2, 59, EXIT, 0),
        event(3, 0, LATE_EXIT, 0),
        event(4, 9, EXEC, 0),
        event(4, 9, EXEC, 0),
        event(5, 9, EXEC, 0),
        event(5, 12, START, 72),
        event(6, 1, (1, 2), 9),
        event(7, 1, EXIT, 8),
        event(8, 40, START, 72),
        event(8, 41, LATE_EXIT, 0),
    ];

    let codes = written(&events, 10);

    assert_eq!(read(&codes, 10), Ok(events.to_vec()));
}

#[test]
fn an_event_of_a_process_past_the_table_is_not_written() {
    // Goal: a seal fails rather than lose an event.
    // Method: write an event of the process after the last.
    let codes = codes_pushed(|push| events_codes(&[event(2, 0, EXIT, 0)], 2, push));

    assert_eq!(codes.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

macro_rules! refused_events_cases {
    ($($name:ident: $edit:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a damaged column gives a process no event it did not have.
            // Method: change the codes of a process that starts at second 5 and exits at 8 and of
            // one that runs two programs at second 9, and read them.
            let mut codes = written(
                &[
                    event(0, 5, START, 7),
                    event(0, 8, EXIT, 0),
                    event(1, 9, EXEC, 0),
                    event(1, 9, EXEC, 0),
                ],
                2,
            );
            // The lists, each one's first second, the others' seconds, the start's coalition and
            // the kind, notice and coalition of each exec.
            assert_eq!(codes, [5, 18, 10, 8, 3, 0, 14, 2, 0, 0, 2, 0, 0]);
            let edit: fn(&mut Vec<u64>) = $edit;

            edit(&mut codes);

            assert_eq!(read(&codes, 2), Err(Refusal));
        }
    )*};
}

refused_events_cases! {
    refuses_a_list_that_notices_an_exit_it_has_not: |codes| codes[0] = 9;
    refuses_a_listed_list_of_no_event: |codes| codes[1] = 16;
    refuses_a_list_of_more_events_than_a_file_holds: |codes| codes[1] = u64::MAX;
    refuses_a_first_second_past_the_file: |codes| codes[2] = 120;
    refuses_a_later_second_past_the_file: |codes| codes[4] = 55;
    refuses_an_unknown_kind: |codes| codes[7] = 4;
    refuses_an_event_of_no_kind: |codes| codes[7] = 0;
    refuses_a_notice_past_a_byte: |codes| codes[8] = 256;
    refuses_a_column_that_ends_early: |codes| assert!(codes.pop().is_some());
}

#[test]
fn the_first_number_of_each_second_reads_back() {
    // Goal: an event keeps its place among the run's to within its second.
    // Method: write the first numbers of seconds with and without events, one after a jump, and
    // read them.
    let firsts = [(40, 3), (0, 0), (43, 1), (44, 2), (900, 1)];
    let counts = firsts.map(|(_, count)| usize::try_from(count).unwrap());
    let codes = codes_pushed(|push| numbers_codes(&firsts, push)).unwrap();
    let mut read = [0; SECONDS_MAX];

    codes_read(&codes, |mut codes| {
        numbers_read(&mut codes, &counts, &mut read)?;
        codes.end()
    })
    .unwrap();

    assert_eq!(read[..5], [40, 0, 43, 44, 900]);
    assert_eq!(
        codes[1..3],
        [0, 0],
        "a number that follows the last second's is zero"
    );
}

#[test]
fn a_second_of_more_events_than_one_holds_is_refused() {
    // Goal: the reader keeps the bound of one second, which its room for one is sized by.
    // Method: read the numbers of a second of one event more.
    let counts = [SECOND_EVENTS_MAX + 1];

    let read = codes_read(&[2], |mut codes| {
        numbers_read(&mut codes, &counts, &mut [0; SECONDS_MAX])
    });

    assert_eq!(read, Err(Refusal));
}
