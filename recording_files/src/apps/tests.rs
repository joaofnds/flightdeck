use super::{AppGrouping, KeyKind, slice};
use crate::open_file::{DecodedFile, FileCoalition, FileProcess, FileProgram};
use crate::second::ProcessIdentity;

/// Adds a program of `name`, run from `bundle` where it has one, to `file`.
fn program(file: &mut DecodedFile, name: &str, bundle: Option<&str>) -> u32 {
    let mut add = |bytes: &str| {
        let start = u32::try_from(file.tables.program_text.len()).unwrap();
        file.tables.program_text.extend_from_slice(bytes.as_bytes());
        start..u32::try_from(file.tables.program_text.len()).unwrap()
    };
    let executable_name = add(name);
    let app_path = bundle.map(&mut add);
    file.tables.programs.push(FileProgram {
        executable_name,
        app_path,
    });
    u32::try_from(file.tables.programs.len() - 1).unwrap()
}

fn process(file: &mut DecodedFile, program: Option<u32>) {
    let unique_id = u64::try_from(file.tables.processes.len()).unwrap();
    file.tables.processes.push(FileProcess {
        identity: ProcessIdentity {
            pid: 1,
            unique_id,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
    });
}

/// A file of Brave's main process and two helpers, two `claude` processes, and one whose
/// program was left out.
fn file() -> DecodedFile {
    let mut file = DecodedFile::new();
    let brave = "/Applications/Brave Browser.app";
    let claude = program(&mut file, "claude", None);
    let helper = program(&mut file, "Brave Browser Helper", Some(brave));
    let main = program(&mut file, "Brave Browser", Some(brave));
    for program in [
        Some(claude),
        Some(helper),
        Some(main),
        Some(claude),
        Some(helper),
        None,
    ] {
        process(&mut file, program);
    }
    file
}

#[test]
fn a_bundle_s_processes_are_one_app() {
    // Goal: Brave with its helpers is one App, and eleven claude processes are one App.
    // Method: group a file of both and name each process's App.
    let file = file();
    let mut grouping = AppGrouping::new();

    grouping.group(&file.tables);

    let names: Vec<&[u8]> = grouping
        .process_app
        .iter()
        .map(|&app| {
            slice(
                &file.tables.program_text,
                &grouping.apps[usize::try_from(app).unwrap()].key,
            )
        })
        .collect();
    let brave = b"/Applications/Brave Browser.app".as_slice();
    assert_eq!(
        names,
        [b"claude".as_slice(), brave, brave, b"claude", brave, b""]
    );
}

#[test]
fn apps_sort_bundles_first_then_executables_then_the_ungrouped() {
    // Goal: every file lists its Apps in one order, so a merge matches rows by key.
    // Method: group a file and read the kinds in table order.
    let file = file();
    let mut grouping = AppGrouping::new();

    grouping.group(&file.tables);

    let kinds: Vec<KeyKind> = grouping.apps.iter().map(|app| app.kind).collect();
    assert_eq!(
        kinds,
        [KeyKind::Bundle, KeyKind::Executable, KeyKind::Ungrouped]
    );
}

#[test]
fn an_app_s_process_groups_are_its_executables() {
    // Goal: Brave's main process and its helpers are two process groups of one App.
    // Method: group a file and compare the groups of Brave's processes.
    let file = file();
    let mut grouping = AppGrouping::new();

    grouping.group(&file.tables);

    let groups = &grouping.process_group;
    assert_eq!(grouping.groups.len(), 4);
    assert_eq!(groups[1], groups[4]);
    assert_ne!(groups[1], groups[2]);
    assert_eq!(grouping.groups[usize::try_from(groups[1]).unwrap()].app, 0);
}

#[test]
fn a_coalition_joins_the_app_and_process_group_of_its_program() {
    // Goal: a coalition whose program a second gave counts for that program's App and process
    // group, as a process of it does.
    // Method: name one coalition for the program of Brave's helpers and one for claude, and
    // compare their App and group with a process's of the same program.
    let mut file = file();
    file.tables.coalitions = vec![
        FileCoalition {
            id: 40,
            program: Some(1),
        },
        FileCoalition {
            id: 41,
            program: Some(0),
        },
    ];
    let mut grouping = AppGrouping::new();

    grouping.group(&file.tables);

    assert_eq!(
        grouping.coalition_app,
        [Some(grouping.process_app[1]), Some(grouping.process_app[0])]
    );
    assert_eq!(
        grouping.coalition_group,
        [
            Some(grouping.process_group[1]),
            Some(grouping.process_group[0])
        ]
    );
}

#[test]
fn a_coalition_with_no_program_joins_no_app() {
    // Goal: a coalition whose processes were read counts for no App, not even the ungrouped one,
    // since its processes already count for theirs.
    // Method: group a file whose processes all have a program and whose one coalition has none.
    let mut file = DecodedFile::new();
    let claude = program(&mut file, "claude", None);
    process(&mut file, Some(claude));
    file.tables.coalitions = vec![FileCoalition {
        id: 40,
        program: None,
    }];
    let mut grouping = AppGrouping::new();

    grouping.group(&file.tables);

    assert_eq!(grouping.coalition_app, [None]);
    assert_eq!(grouping.coalition_group, [None]);
    assert!(
        grouping
            .apps
            .iter()
            .all(|app| app.kind != KeyKind::Ungrouped)
    );
}
