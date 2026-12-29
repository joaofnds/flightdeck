use recording_files::apps::KeyKind;

use super::{MACOS, MACOS_APPS, TOOLS, purpose};

/// The bytes a process's key has before the name of its program.
const IDENTITY_BYTES: usize = 36;

fn sentence(kind: KeyKind, key: &str) -> Option<String> {
    let known = purpose(&(kind, key.as_bytes().to_vec()));
    known.map(super::Purpose::sentence)
}

fn executable(name: &str) -> Option<String> {
    sentence(KeyKind::Executable, name)
}

#[test]
fn a_program_of_macos_is_told_as_a_part_of_it() {
    // Goal: the user learns both what a strange name does and that it belongs to the Mac.
    assert_eq!(
        executable("fseventsd").unwrap(),
        "It is the part of macOS that tells programs when files change."
    );
}

#[test]
fn a_tool_is_told_by_what_it_does_alone() {
    // Goal: what the user installed is never called a part of macOS.
    assert_eq!(
        executable("node").unwrap(),
        "It runs programs written in JavaScript."
    );
}

#[test]
fn a_tool_whose_name_ends_in_its_version_is_known_without_it() {
    // Goal: a new version of a tool needs no new entry. Method: the forms versions take.
    let python = executable("python");

    assert!(python.is_some());
    assert_eq!(executable("python3"), python);
    assert_eq!(executable("python3.15"), python);
    assert_eq!(executable("emacs-31.1"), executable("emacs"));
    assert_eq!(
        executable("rust-analyzer-2026-10-12"),
        executable("rust-analyzer")
    );
}

#[test]
fn a_browser_s_own_copy_of_webkit_is_known_as_the_mac_s_is() {
    // Goal: the three programs behind a page are told in a browser that brings its own.
    let own = executable("com.apple.WebKit.WebContent.Development");

    assert!(own.is_some());
    assert_eq!(own, executable("com.apple.WebKit.WebContent"));
}

#[test]
fn a_process_is_told_by_the_program_it_runs() {
    // Goal: the rows of processes explain themselves as those of programs do.
    let mut key = vec![0; IDENTITY_BYTES];
    key.extend(b"node");

    let known = purpose(&(KeyKind::Process, key)).map(super::Purpose::sentence);

    assert_eq!(known, executable("node"));
}

#[test]
fn an_app_is_known_only_where_macos_brought_it() {
    // Goal: an App the user installed is never taken for one of macOS that shares its name.
    let dock = "/System/Library/CoreServices/Dock.app";

    assert_eq!(
        sentence(KeyKind::Bundle, dock).unwrap(),
        "It is the part of macOS that shows the Dock and Mission Control."
    );
    assert_eq!(sentence(KeyKind::Bundle, "/Applications/Dock.app"), None);
}

#[test]
fn a_program_nobody_described_says_nothing() {
    // Goal: no guess stands where nothing is known. Method: an unknown name, one that only starts
    // as a known one does, and a version alone.
    assert_eq!(executable("otherd"), None);
    assert_eq!(executable("nodes"), None);
    assert_eq!(executable("3.15"), None);
}

#[test]
fn the_names_are_in_the_order_a_search_needs() {
    // Goal: every entry is found. Method: each name of each list is greater than the one before.
    for known in [&MACOS[..], &MACOS_APPS, &TOOLS] {
        let ordered = known.windows(2).all(|pair| pair[0].0 < pair[1].0);
        assert!(ordered);
    }
}

#[test]
fn what_a_program_does_reads_on_from_its_name() {
    // Goal: each phrase fits the sentence it stands in. Method: every one starts with a verb in
    // the present, whose first word ends in s, and ends without a stop.
    for (name, does) in MACOS.iter().chain(&MACOS_APPS).chain(&TOOLS) {
        let verb = does.split(' ').next().unwrap();
        assert!(verb.ends_with('s'), "{name}: {does}");
        assert!(
            verb.chars().all(|letter| letter.is_ascii_lowercase()),
            "{name}: {does}"
        );
        assert!(!does.ends_with('.'), "{name}: {does}");
    }
}
