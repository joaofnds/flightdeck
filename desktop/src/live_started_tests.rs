//! What started a program, over recordings that state it.
use std::fmt::Write;
use std::path::PathBuf;

use recording_files::apps::KeyKind;
use recording_files::read::Reader;

use super::{Started, StartedAsked, Subject, Time};
use crate::live_projection::files_projection::tests::recording_path;
use crate::live_projection::measure_index;

const MORNING: u64 = 1_800_000_000;
const EDITOR: &str = "Editor /Applications/Editor.app";
const LAUNCHER: &str = "Launcher /Applications/Launcher.app";

fn executable(name: &str) -> (KeyKind, Vec<u8>) {
    (KeyKind::Executable, name.into())
}

fn bundle(name: &str) -> (KeyKind, Vec<u8>) {
    let path = format!("/Applications/{name}.app");
    (KeyKind::Bundle, path.into_bytes())
}

/// A process of a stated second: its pid, its program, what started it where the recording says so,
/// and its CPU time.
type Ran<'a> = (i32, &'a str, Option<&'a str>, u64);

/// A recording of four seconds in each of which `processes` ran.
fn recording(label: &str, processes: &[Ran<'_>]) -> PathBuf {
    let mut text = String::new();
    for second in 0..4 {
        writeln!(text, "second {}", MORNING + second).unwrap();
        for (pid, program, starter, cpu_ns) in processes {
            writeln!(text, "process {pid} {program}").unwrap();
            if let Some(starter) = starter {
                writeln!(text, "started {starter}").unwrap();
            }
            writeln!(text, "usage user_ns {cpu_ns}").unwrap();
        }
    }
    let path = recording_path(label);
    assert_eq!(recording_files::stated::write(&text, &path), Ok(4));
    path
}

/// What the page says of `subject` over `time` of a recording in which `processes` ran.
fn said_at(label: &str, processes: &[Ran<'_>], (subject, time): (Subject, Time)) -> Option<String> {
    let path = recording(label, processes);
    let asked = StartedAsked {
        subject,
        measure: measure_index("cpu_ns"),
        time,
    };
    let started = asked.read(&mut Reader::new(), &path).unwrap();
    std::fs::remove_dir_all(path).unwrap();
    started.sentence(&asked.subject)
}

fn said(label: &str, processes: &[Ran<'_>], subject: Subject) -> Option<String> {
    let range = Time::Range(MORNING..MORNING + 4);
    said_at(label, processes, (subject, range))
}

fn node() -> Subject {
    Subject::App(executable("node"))
}

#[test]
fn a_program_an_app_started_is_told_by_that_app() {
    // Goal: the user learns whom a strange name runs for. Method: one App's node.
    let said = said("started-one", &[(7, "node", Some(EDITOR), 900)], node());

    assert_eq!(said.as_deref(), Some("Editor started it."));
}

#[test]
fn a_held_second_is_told_as_a_range_is() {
    // Goal: a hold answers of its own second. Method: ask of one second.
    let ran = [(7, "node", Some(EDITOR), 900)];
    let at = (node(), Time::Second(MORNING + 2, None));

    let said = said_at("started-second", &ran, at);

    assert_eq!(said.as_deref(), Some("Editor started it."));
}

#[test]
fn a_program_macos_started_on_its_own_is_told_by_macos() {
    // Goal: a daemon is never said to have started itself. Method: one that founded its coalition.
    let daemon = [(7, "fseventsd", Some("fseventsd"), 900)];

    let said = said(
        "started-daemon",
        &daemon,
        Subject::App(executable("fseventsd")),
    );

    assert_eq!(said.as_deref(), Some("macOS started it."));
}

#[test]
fn a_program_the_kernel_s_own_coalition_holds_is_told_by_macos() {
    // Goal: launchd counts for the kernel's process, whose name tells most readers nothing.
    let launchd = [(1, "launchd", Some("kernel_task"), 900)];

    let said = said(
        "started-launchd",
        &launchd,
        Subject::App(executable("launchd")),
    );

    assert_eq!(said.as_deref(), Some("macOS started it."));
}

#[test]
fn nothing_is_told_of_the_kernel_itself() {
    // Goal: the core of macOS runs from the start, so no sentence says that macOS started it.
    let kernel = [(1, "kernel_task", Some("kernel_task"), 900)];

    let said = said(
        "started-kernel",
        &kernel,
        Subject::App(executable("kernel_task")),
    );

    assert_eq!(said, None);
}

#[test]
fn an_app_the_user_opened_is_told_nothing_of() {
    // Goal: no card says that Editor started Editor. Method: an App that founded its coalition.
    let editor = [(7, EDITOR, Some(EDITOR), 900)];

    let said = said("started-app", &editor, Subject::App(bundle("Editor")));

    assert_eq!(said, None);
}

#[test]
fn an_app_another_opened_at_times_is_told_as_partly_its() {
    // Goal: an App opened by the user and by another program says what of it is not the user's.
    let editor = [
        (7, EDITOR, Some(EDITOR), 900),
        (8, EDITOR, Some(LAUNCHER), 300),
    ];

    let said = said("started-both", &editor, Subject::App(bundle("Editor")));

    assert_eq!(said.as_deref(), Some("Launcher started some of it."));
}

#[test]
fn two_apps_are_told_with_the_one_of_most_work_first() {
    // Goal: the App behind the work the page speaks of comes first, however its name sorts.
    let ran = [
        (7, "node", Some(EDITOR), 100),
        (8, "node", Some(LAUNCHER), 900),
    ];

    let said = said("started-two", &ran, node());

    assert_eq!(said.as_deref(), Some("Launcher and Editor started it."));
}

#[test]
fn starters_of_one_name_are_told_once() {
    // Goal: no sentence says "macOS and macOS". Method: a program macOS started both on its own and
    // from its core, and one that an App in two folders started.
    let of_macos = [
        (7, "node", Some("node"), 900),
        (8, "node", Some("kernel_task"), 100),
    ];
    let of_editors = [
        (7, "node", Some(EDITOR), 900),
        (8, "node", Some("Editor /Applications/Old/Editor.app"), 100),
    ];

    let by_macos = said("started-macos-twice", &of_macos, node());
    let by_editors = said("started-editors", &of_editors, node());

    assert_eq!(by_macos.as_deref(), Some("macOS started it."));
    assert_eq!(by_editors.as_deref(), Some("Editor started it."));
}

#[test]
fn many_apps_are_told_by_the_first_two_and_a_count() {
    // Goal: the line stays short. Method: four Apps, each with less of the work than the last.
    let ran = [
        (7, "node", Some(EDITOR), 900),
        (8, "node", Some(LAUNCHER), 700),
        (9, "node", Some("zsh"), 500),
        (10, "node", Some("node"), 300),
    ];

    let said = said("started-many", &ran, node());

    assert_eq!(
        said.as_deref(),
        Some("Editor, Launcher and 2 others started it.")
    );
}

#[test]
fn an_app_whose_process_rested_is_told_after_those_whose_worked() {
    // Goal: an idle server still leads to its App. Method: one node at work and one at rest.
    let ran = [
        (7, "node", Some(EDITOR), 0),
        (8, "node", Some(LAUNCHER), 900),
    ];

    let said = said("started-rests", &ran, node());

    assert_eq!(said.as_deref(), Some("Launcher and Editor started it."));
}

#[test]
fn a_program_from_before_the_recording_kept_it_is_told_as_not_known() {
    // Goal: the page names nobody where the recording says nothing.
    let said = said("started-unknown", &[(7, "node", None, 900)], node());

    assert_eq!(said.as_deref(), Some("What started it is not known."));
}

#[test]
fn an_app_from_before_the_recording_kept_it_is_told_nothing_of() {
    // Goal: people know who opened their Apps, so a card that knows nothing says nothing.
    let editor = [(7, EDITOR, None, 900)];

    let said = said(
        "started-app-unknown",
        &editor,
        Subject::App(bundle("Editor")),
    );

    assert_eq!(said, None);
}

#[test]
fn a_program_known_for_part_of_the_time_is_told_as_partly_an_app_s() {
    // Goal: a range that began before the recording kept it claims nothing of that part.
    let ran = [(7, "node", Some(EDITOR), 500), (8, "node", None, 500)];

    let said = said("started-partly", &ran, node());

    assert_eq!(said.as_deref(), Some("Editor started some of it."));
}

#[test]
fn a_program_of_one_app_leaves_out_what_others_ran_of_it() {
    // Goal: node inside one App is told apart from every other node. Method: two Apps that bring
    // one each, of which another App started one.
    let ran = [
        (7, "node /Applications/Editor.app", Some(EDITOR), 500),
        (8, "node /Applications/Launcher.app", Some("zsh"), 500),
    ];
    let subject = |app| Subject::Program {
        app,
        executable: b"node".to_vec(),
    };

    let inside = said("started-inside", &ran, subject(Some(bundle("Editor"))));
    let every = said("started-everywhere", &ran, subject(None));

    assert_eq!(inside.as_deref(), Some("Editor started it."));
    assert_eq!(every.as_deref(), Some("Editor and zsh started it."));
}

#[test]
fn a_process_is_told_by_its_own_start() {
    // Goal: two processes of one program lead to an App each.
    let ran = [
        (7, "node", Some(EDITOR), 500),
        (8, "node", Some(LAUNCHER), 500),
    ];
    let subject = Subject::Process {
        pid: 8,
        executable: b"node".to_vec(),
    };

    let said = said("started-process", &ran, subject);

    assert_eq!(said.as_deref(), Some("Launcher started it."));
}

/// What a line names as what started process 7, the program `program`, of a recording in which it
/// ran, started by `starter`.
fn named(label: &str, program: &str, starter: Option<&str>) -> Option<String> {
    let path = recording(label, &[(7, program, starter, 900)]);
    let asked = StartedAsked {
        subject: Subject::Process {
            pid: 7,
            executable: program.split(' ').next().unwrap().into(),
        },
        measure: measure_index("cpu_ns"),
        time: Time::Range(MORNING..MORNING + 4),
    };
    let found = asked.read(&mut Reader::new(), &path).unwrap();
    std::fs::remove_dir_all(path).unwrap();
    found.names(&asked.subject)
}

#[test]
fn a_line_names_who_started_a_process() {
    // Goal: a line that asks who started a process answers with a name alone, or says that nobody
    // knows. Method: a process an App started, one macOS did, and one of an older recording.
    let of_editor = named("named-editor", "node", Some(EDITOR));
    let of_macos = named("named-macos", "node", Some("node"));
    let of_nobody_known = named("named-unknown", "node", None);

    assert_eq!(of_editor.as_deref(), Some("Editor"));
    assert_eq!(of_macos.as_deref(), Some("macOS"));
    assert_eq!(of_nobody_known.as_deref(), Some("Not known"));
}

#[test]
fn no_line_names_who_started_an_app_the_user_opened_or_the_core_of_macos() {
    // Goal: a card has no line that says Editor started Editor, or that macOS started macOS.
    // Method: ask of an App that counts as started by itself, and of the kernel's own.
    let opened = named("named-opened", EDITOR, Some(EDITOR));
    let kernel = named("named-kernel", "kernel_task", Some("kernel_task"));

    assert_eq!(opened, None);
    assert_eq!(kernel, None);
}

#[test]
fn a_program_that_did_not_run_is_told_nothing_of() {
    // Goal: no answer is made up for a time without the program.
    let said = said("started-absent", &[(7, "zsh", Some(EDITOR), 500)], node());

    assert_eq!(said, None);
    assert_eq!(Started::default().sentence(&node()), None);
}
