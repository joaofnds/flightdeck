use std::collections::BTreeMap;

use recording_files::apps::KeyKind;

use super::{Shows, Still, TableRow, table_rows};
use crate::live_board::Sort;
use crate::live_projection::{
    BoardApp, BoardTable, Opened, TableList, TableListed, app_program_name,
};

fn owner(kind: KeyKind, name: &str, processor_percent: Option<f64>) -> BoardApp {
    BoardApp {
        key: (kind, name.as_bytes().to_vec()),
        name: name.into(),
        color: None,
        processor_percent,
        memory_bytes: None,
        disk_bytes: None,
        network_bytes: None,
        watts: None,
        processes: None,
        pid: None,
    }
}

fn apps(opened: &[Opened]) -> TableListed {
    TableListed {
        list: TableList::Apps,
        opened: opened.to_vec(),
        starters: None,
    }
}

/// A table of Mail, with those of `programs` that a read brought, and Notes.
fn table(programs: Option<Vec<BoardApp>>) -> BoardTable {
    let mail = owner(KeyKind::Bundle, "Mail", Some(2.0));
    let opened = programs.map(|programs| (Opened::App(mail.key.clone()), programs));
    BoardTable {
        second: None,
        span: None,
        apps: vec![mail, owner(KeyKind::Bundle, "Notes", Some(1.0))],
        opened: BTreeMap::from_iter(opened),
        processes_from: None,
        every: None,
        starters: None,
    }
}

const PROGRAMS: TableListed = TableListed {
    list: TableList::Programs,
    opened: Vec::new(),
    starters: None,
};
const PROCESSES: TableListed = TableListed {
    list: TableList::Processes,
    opened: Vec::new(),
    starters: None,
};

fn program(name: &str, processor_percent: Option<f64>) -> BoardApp {
    owner(KeyKind::Executable, name, processor_percent)
}

/// The names of the rows of `table` with Mail opened, under `find`.
fn names(table: &BoardTable, find: &str) -> Vec<String> {
    names_listed(
        table,
        find,
        &apps(&[Opened::App(table.apps[0].key.clone())]),
    )
}

fn names_listed(table: &BoardTable, find: &str, asked: &TableListed) -> Vec<String> {
    let rows = table_rows(table, (Sort::default(), &Still::default()), find, asked);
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

    let rows = table_rows(
        &table,
        (Sort::default(), &Still::default()),
        "",
        &apps(&[Opened::App(table.apps[0].key.clone())]),
    );

    let Shows::Rest(sum) = &rows[10].shows else {
        panic!("{:?}", rows[10]);
    };
    assert_eq!(sum.name, "3 more");
    assert_eq!(sum.processor_percent, Some(0.5));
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
fn a_search_finds_a_program_by_the_name_macos_gives_it() {
    // Goal: a name read elsewhere on the Mac finds the row that shows a shorter one.
    // Method: list a program of macOS and one a build named under their short names, and search for
    // each by both.
    for (exact, short) in [
        ("com.apple.WebKit.GPU", "WebKit.GPU"),
        ("flightdeck-a1f1cd4a2e9c8fd0", "flightdeck-a1f1"),
    ] {
        let key = exact.as_bytes().to_vec();
        assert_eq!(
            crate::live_projection::app_name(KeyKind::Executable, &key),
            short
        );
        let mut listed = program(short, Some(1.0));
        listed.key.1 = key;
        let mut table = table(None);
        table.every = Some((TableList::Programs, vec![listed]));

        for find in [short.to_lowercase(), exact.to_owned()] {
            assert_eq!(names_listed(&table, &find, &PROGRAMS), [short]);
        }
    }
}

#[test]
fn a_line_shortens_only_a_name_that_ends_in_the_hash_of_a_build() {
    // Goal: a hash gives its room to the name, and no other name loses its end.
    // Method: name programs whose ends are nearly the hash `cargo` writes, and an App beside them.
    let name = |name: &str| crate::live_projection::app_name(KeyKind::Executable, name.as_bytes());
    assert_eq!(name("trunk_git-f48f1ca735e29302"), "trunk_git-f48f");
    for kept in [
        "trunk_git-f48f1ca735e2930",
        "trunk_git-F48F1CA735E29302",
        "f48f1ca735e29302",
        "-f48f1ca735e29302",
        "com.apple.",
        "SetStoreUpdateService",
    ] {
        assert_eq!(name(kept), kept);
    }
}

#[test]
fn a_program_beside_its_app_goes_by_what_tells_it_apart() {
    // Goal: helpers of one App read apart where the App's name would fill the room.
    // Method: name an App's own executable, two helpers, one that only begins alike, and one that
    // shares nothing.
    let named = |program: &str| app_program_name("T3 Code", program.to_owned());

    assert_eq!(named("T3 Code"), "Main program");
    assert_eq!(named("T3 Code Helper (Renderer)"), "Helper (Renderer)");
    assert_eq!(named("T3 Codex"), "T3 Codex");
    assert_eq!(named("node"), "node");
    assert_eq!(named("T3 Code "), "T3 Code ");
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
        every: Some((
            TableList::Programs,
            vec![program("git", Some(0.1)), program("rustc", Some(3.0))],
        )),
        ..table(None)
    };

    assert_eq!(names_listed(&table, "", &PROGRAMS), ["rustc", "git"]);
    assert_eq!(names_listed(&table, "gi", &PROGRAMS), ["git"]);
}

#[test]
fn programs_kept_together_end_the_list_whatever_they_add_up_to() {
    // Goal: the user never reads many small programs as one of the busiest.
    // Method: give the table a sum above one of its programs.
    let table = BoardTable {
        every: Some((
            TableList::Programs,
            vec![
                owner(KeyKind::Ungrouped, "Other programs", Some(2.0)),
                program("git", Some(0.1)),
                program("rustc", Some(3.0)),
            ],
        )),
        ..table(None)
    };

    assert_eq!(
        names_listed(&table, "", &PROGRAMS),
        ["rustc", "git", "Other programs"]
    );
}

/// A table of every process: two that ran Engine, and those too small to list.
fn table_of_every_process() -> BoardTable {
    let engine = |pid: u8, cores| BoardApp {
        key: (KeyKind::Process, process_key(pid)),
        pid: Some(i32::from(pid)),
        ..program("Engine", Some(cores))
    };
    BoardTable {
        every: Some((
            TableList::Processes,
            vec![
                owner(KeyKind::Ungrouped, "Other processes", Some(0.2)),
                engine(7, 0.5),
                engine(65, 1.0),
            ],
        )),
        ..table(None)
    }
}

#[test]
fn a_table_of_every_process_ends_with_the_way_to_those_it_leaves_out() {
    // Goal: the user reads which process works most, and reaches one the list keeps with others.
    // Method: list two processes of one program and the others together, find one by its PID, then
    // look for a name the list has not.
    let table = table_of_every_process();
    let rows = |find| {
        table_rows(
            &table,
            (Sort::default(), &Still::default()),
            find,
            &PROCESSES,
        )
    };
    let pids = |rows: &[TableRow]| {
        let pids = rows.iter().map(|row| row.owner(&table)?.pid);
        pids.collect::<Vec<_>>()
    };

    assert_eq!(pids(&rows("")), [Some(65), Some(7), None, None]);
    assert_eq!(pids(&rows("65")), [Some(65), None]);
    assert_eq!(rows("safari").len(), 1);
    assert_eq!(rows("safari")[0].shows, Shows::Search);
}

#[test]
fn a_row_of_every_process_leads_to_its_process_and_opens_into_nothing() {
    // Goal: a press on a process shows its card, as it does under its program.
    // Method: take the first row of the list.
    let table = table_of_every_process();
    let rows = table_rows(&table, (Sort::default(), &Still::default()), "", &PROCESSES);

    assert_eq!(rows[0].process(&table).unwrap().pid, 65);
    assert_eq!(rows[0].opens(&table), None);
    assert_eq!(rows[3].process(&table), None);
}

#[test]
fn a_list_no_read_has_brought_shows_no_row_of_another() {
    // Goal: programs never stand under the name of processes while the processes are read.
    // Method: ask for the processes of a table that a read brought programs for.
    let table = BoardTable {
        every: Some((TableList::Programs, vec![program("git", Some(0.1))])),
        ..table(None)
    };

    assert_eq!(table.owners(TableList::Processes), None);
    assert!(table_rows(&table, (Sort::default(), &Still::default()), "", &PROCESSES).is_empty());
}

/// The table of Mail and Notes with Mail's Engine opened into the processes 7 and 65, and git as an
/// App of its own opened into process 9.
fn table_of_processes() -> (BoardTable, Vec<Opened>) {
    let mut table = table(Some(vec![
        program("Engine", Some(1.5)),
        program("Helper", Some(0.5)),
    ]));
    table
        .apps
        .push(owner(KeyKind::Executable, "git", Some(0.1)));
    let process = |pid: u8, cores| BoardApp {
        key: (KeyKind::Process, process_key(pid)),
        name: format!("PID {pid}"),
        ..program("", Some(cores))
    };
    let engine = Opened::Program {
        app: Some(table.apps[0].key.clone()),
        executable: b"Engine".to_vec(),
    };
    let git = Opened::App(table.apps[2].key.clone());
    let processes = vec![process(7, 0.5), process(65, 1.0)];
    table.opened.insert(engine.clone(), processes);
    table.opened.insert(git.clone(), vec![process(9, 0.1)]);
    let mail = Opened::App(table.apps[0].key.clone());
    (table, vec![mail, engine, git])
}

/// The key of the process of PID `pid` and the same kernel ID, in boot 3, while it ran Engine.
fn process_key(pid: u8) -> Vec<u8> {
    let mut key = 3_u128.to_be_bytes().to_vec();
    key.extend(u64::from(pid).to_be_bytes());
    key.extend(0_u64.to_be_bytes());
    key.extend(i32::from(pid).to_be_bytes());
    key.extend(b"Engine");
    key
}

/// Each row's name after as many dashes as rows opened over it.
fn outline(table: &BoardTable, find: &str, opened: &[Opened]) -> Vec<String> {
    let rows = table_rows(
        table,
        (Sort::default(), &Still::default()),
        find,
        &apps(opened),
    );
    let named = |row: &TableRow| {
        let name = &row.owner(table).unwrap().name;
        format!("{}{name}", "-".repeat(row.depth))
    };
    rows.iter().map(named).collect()
}

#[test]
fn an_opened_program_lists_its_processes_under_it() {
    // Goal: the user reads which process of a program did the work, and reaches the processes of
    // an App of one program without a row that repeats its name.
    // Method: open Mail, its Engine, and git, which is one program.
    let (table, opened) = table_of_processes();

    assert_eq!(
        outline(&table, "", &opened),
        [
            "Mail", "-Engine", "--PID 65", "--PID 7", "-Helper", "Notes", "git", "-PID 9"
        ]
    );
}

#[test]
fn a_search_finds_a_process_by_its_pid_with_the_rows_over_it() {
    // Goal: a PID another tool named leads to its process and what it ran in.
    // Method: search for the PID of one of the two processes of Engine.
    let (table, opened) = table_of_processes();

    assert_eq!(
        outline(&table, "65", &opened),
        ["Mail", "-Engine", "--PID 65"]
    );
}

#[test]
fn a_row_of_a_process_leads_to_that_process_while_it_ran_that_program() {
    // Goal: a shell that became another program opens the card of the program the row reads.
    // Method: take the process of the first row under Engine, and that of Engine's own row.
    let (table, opened) = table_of_processes();
    let rows = table_rows(
        &table,
        (Sort::default(), &Still::default()),
        "",
        &apps(&opened),
    );

    let process = rows[2].process(&table).unwrap();

    assert_eq!(process.boot, 3);
    assert_eq!(process.unique_id, 65);
    assert_eq!(process.pid, 65);
    assert_eq!(process.executable, b"Engine");
    assert_eq!(rows[1].process(&table), None);
    assert_eq!(rows[2].opens(&table), None);
}

#[test]
fn processes_a_read_kept_together_are_not_counted_as_one() {
    // Goal: a row of many small processes never says it stands for a few.
    // Method: open git into ten processes and the rest of them together.
    let (mut table, opened) = table_of_processes();
    let git = opened[2].clone();
    let mut processes: Vec<_> = (0..10)
        .map(|index| program(&format!("p{index}"), Some(0.1)))
        .collect();
    processes.push(owner(KeyKind::Ungrouped, "Other processes", Some(4.0)));
    table.opened.insert(git.clone(), processes);

    let rows = outline(&table, "git", &[git]);

    assert_eq!(rows.len(), 11);
    assert_eq!(rows[10], "-Other processes");
}
