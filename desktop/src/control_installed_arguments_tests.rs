use super::{arguments_of, files, files_of};

/// What `kern.procargs2` gives of a process: the count of its arguments, the path it was executed
/// by, zeros up to the next word, each argument, and its environment after them.
fn given(count: i32, executed: &str, arguments: &[&str]) -> Vec<u8> {
    let mut bytes = count.to_ne_bytes().to_vec();
    bytes.extend(executed.as_bytes());
    bytes.extend([0, 0, 0]);
    for argument in arguments {
        bytes.extend(argument.as_bytes());
        bytes.push(0);
    }
    bytes.extend(b"HOME=/Users/example\0");
    bytes
}

#[test]
fn the_arguments_of_a_process_are_read_without_its_environment() {
    // Goal: what a process was started with is told from the environment macOS gives after it.
    // Method: read what macOS gives of a process with three arguments.
    let executed = "/Applications/Example.app/Contents/MacOS/example";
    let bytes = given(3, executed, &[executed, "--files", "/scratch/a b"]);

    let arguments = arguments_of(&bytes);

    let expected = [executed, "--files", "/scratch/a b"].map(str::to_owned);
    assert_eq!(arguments, Some(expected.to_vec()));
}

#[test]
fn arguments_cut_short_are_refused() {
    // Goal: a reply that ends before the arguments it counts is never read as fewer arguments.
    // Method: read one that counts an argument more than it holds, its environment cut off.
    let mut bytes = given(3, "/example", &["/example", "--files"]);
    bytes.truncate(bytes.len() - b"HOME=/Users/example\0".len());

    assert_eq!(arguments_of(&bytes), None);
}

#[test]
fn a_negative_count_of_arguments_is_refused() {
    let bytes = given(-1, "/example", &["/example"]);

    assert_eq!(arguments_of(&bytes), None);
}

#[test]
fn the_files_a_process_records_into_follow_its_files_flag() {
    // Goal: the recording whose age the report gives is the one the running app writes.
    // Method: read the files of an app started on files of its own, and of one started on none.
    let named = ["/example", "--files", "/scratch/a b", "--control", "/s"].map(str::to_owned);
    let own = ["/example".to_owned()];

    assert_eq!(files_of(&named), Some("/scratch/a b".into()));
    assert_eq!(files_of(&own), None);
}

#[test]
fn a_process_that_exited_records_into_no_files() {
    // Goal: an app that exits between macOS listing it and the report reading it, as one that
    // crashed does, is an app with no recording, and never a failed report.
    // Method: read the files of a process that has exited and been waited for.
    let mut exited = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    assert!(exited.wait().unwrap().success());
    let pid = i32::try_from(exited.id()).unwrap();

    assert_eq!(files(pid), Ok(None));
}
