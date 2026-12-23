use std::collections::BTreeMap;

use recording_files::apps::KeyKind;

use super::{TableRow, table_rows};
use crate::live_board::Sort;
use crate::live_projection::{BoardApp, BoardTable};

fn owner(kind: KeyKind, name: &str, cores: Option<f64>) -> BoardApp {
    BoardApp {
        key: (kind, name.as_bytes().to_vec()),
        name: name.into(),
        color: None,
        cores,
        memory_bytes: None,
        disk_bytes: None,
        watts: None,
        processes: None,
    }
}

/// A table of Mail, with those of `programs` that a read brought, and Notes.
fn table(programs: Option<Vec<BoardApp>>) -> BoardTable {
    let mail = owner(KeyKind::Bundle, "Mail", Some(2.0));
    let opened = programs.map(|programs| (mail.key.clone(), programs));
    BoardTable {
        second: None,
        apps: vec![mail, owner(KeyKind::Bundle, "Notes", Some(1.0))],
        opened: BTreeMap::from_iter(opened),
        programs: None,
    }
}

fn program(name: &str, cores: Option<f64>) -> BoardApp {
    owner(KeyKind::Executable, name, cores)
}

/// The names of the rows of `table` with Mail opened, under `find`.
fn names(table: &BoardTable, find: &str) -> Vec<String> {
    let opened = [table.apps[0].key.clone()];
    let rows = table_rows(table, Sort::default(), find, &opened);
    let name = |row: &TableRow| {
        let owner = row.owner(table);
        owner.map_or_else(|| "Loading".into(), |owner| owner.name.clone())
    };
    rows.iter().map(name).collect()
}

#[test]
fn an_opened_app_lists_its_programs_under_it_in_the_order_of_the_table() {
    // Goal: the user reads which program of an App did the work.
    // Method: open the first App with two programs, the smaller first.
    let table = table(Some(vec![
        program("Helper", Some(0.5)),
        program("Engine", Some(1.5)),
    ]));

    assert_eq!(names(&table, ""), ["Mail", "Engine", "Helper", "Notes"]);
}

#[test]
fn an_opened_app_says_its_programs_are_being_read_until_a_read_brings_them() {
    // Goal: an App whose programs are not read yet never looks like one without any.
    // Method: open an App before any read of its programs.
    assert_eq!(names(&table(None), ""), ["Mail", "Loading", "Notes"]);
}

#[test]
fn programs_past_the_ninth_add_up_in_one_row() {
    // Goal: an App of many programs leaves the Apps under it in view and hides no work.
    // Method: open an App of twelve, the last of which has no reading.
    let mut programs: Vec<_> = (0..11)
        .map(|index| program(&format!("p{index:02}"), Some(0.25)))
        .collect();
    programs.push(program("unread", None));
    let table = table(Some(programs));

    let rows = table_rows(&table, Sort::default(), "", &[table.apps[0].key.clone()]);

    let TableRow::Rest { count, sum, .. } = &rows[10] else {
        panic!("{:?}", rows[10]);
    };
    assert_eq!(*count, 3);
    assert_eq!(sum.name, "3 more programs");
    assert_eq!(sum.cores, Some(0.5));
    assert_eq!(sum.memory_bytes, None);
}

#[test]
fn a_tenth_program_takes_the_row_that_would_count_it() {
    // Goal: no row says one more program where the program itself fits.
    // Method: open an App of ten.
    let programs = (0..10).map(|index| program(&format!("p{index}"), Some(0.1)));
    let table = table(Some(programs.collect()));

    assert_eq!(names(&table, "").len(), 12);
    assert_eq!(names(&table, "")[10], "p9");
}

#[test]
fn a_search_finds_apps_and_the_programs_of_an_opened_one() {
    // Goal: the user finds a name wherever the table shows it.
    // Method: search for a program, an App and a name nothing has.
    let table = table(Some(vec![
        program("Helper", Some(0.5)),
        program("Engine", Some(1.5)),
    ]));

    assert_eq!(names(&table, " eng"), ["Mail", "Engine"]);
    assert_eq!(names(&table, "MAIL"), ["Mail", "Engine", "Helper"]);
    assert_eq!(names(&table, "notes"), ["Notes"]);
    assert!(names(&table, "safari").is_empty());
}

#[test]
fn a_table_of_every_program_lists_no_app() {
    // Goal: Programs ranks programs whichever App ran them.
    // Method: give the table two programs beside its Apps.
    let table = BoardTable {
        programs: Some(vec![program("git", Some(0.1)), program("rustc", Some(3.0))]),
        ..table(None)
    };

    assert_eq!(names(&table, ""), ["rustc", "git"]);
    assert_eq!(names(&table, "gi"), ["git"]);
}

#[test]
fn programs_kept_together_end_the_list_whatever_they_add_up_to() {
    // Goal: the user never reads many small programs as one of the busiest.
    // Method: give the table a sum above one of its programs.
    let table = BoardTable {
        programs: Some(vec![
            owner(KeyKind::Ungrouped, "Other programs", Some(2.0)),
            program("git", Some(0.1)),
            program("rustc", Some(3.0)),
        ]),
        ..table(None)
    };

    assert_eq!(names(&table, ""), ["rustc", "git", "Other programs"]);
}
