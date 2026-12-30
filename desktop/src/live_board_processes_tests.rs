use std::collections::BTreeMap;
use std::io;

use super::{BoardProcesses, Held, Listed, ProcessesUnlisted, Ranked, TOO_LARGE};
use crate::live_dashboard::files_chart::FilesError;
use crate::live_projection::BoardTable;
use recording_files::ReadError;

fn table(second: Option<u64>) -> BoardTable {
    BoardTable {
        second,
        span: None,
        apps: Vec::new(),
        opened: BTreeMap::new(),
        processes_from: None,
        every: None,
        starters: None,
    }
}

#[test]
fn a_read_of_every_process_past_its_bound_leaves_the_charts() {
    // Goal: a minute that ran tens of thousands of processes takes the list alone, never the
    // graphs beside it, and a file that fails its read still says so.
    // Method: hand the list a read refused for its size, then one refused by the disk.
    let too_large = Listed::of(Err(FilesError::Read(TOO_LARGE)));
    let unreadable = FilesError::Read(ReadError::Unreadable(io::ErrorKind::PermissionDenied));

    assert!(matches!(
        too_large,
        Ok(Listed::Unlisted(ProcessesUnlisted::TooMany))
    ));
    assert_eq!(Listed::of(Err(unreadable.clone())).err(), Some(unreadable));
}

#[test]
fn a_held_second_lists_its_processes_where_the_range_ran_too_many() {
    // Goal: the user who holds a second of a range too busy to list reads that second.
    // Method: keep a range refused beside a second read, and ask for each.
    let held = Held {
        second: 7,
        name: None,
    };
    let processes = BoardProcesses {
        awaited: None,
        range: Some((
            Ranked::of(&(0..60)),
            Listed::Unlisted(ProcessesUnlisted::TooMany),
        )),
        second: Some((held, Listed::Table(table(Some(7))))),
    };

    assert_eq!(processes.unlisted(false), Some(ProcessesUnlisted::TooMany));
    assert!(processes.table(false).is_none());
    assert_eq!(processes.unlisted(true), None);
    let shown = processes.table(true).and_then(|table| table.second);
    assert_eq!(shown, Some(7));
}
