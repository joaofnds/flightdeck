use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};

use super::{RETAIN, directory};

/// What a child run of this binary does, named in its environment.
const ROLE: &str = "SCRATCH_TEST_ROLE";
/// What starts the line on which the child names its directory.
const DIRECTORY_LINE: &str = "directory: ";

#[test]
fn a_process_that_exits_removes_its_directory() {
    // Goal: a test process that ends normally leaves nothing in the temporary directory.
    // Method: a child process makes its directory, writes a file in it and exits.
    let (mut child, path) = started("exit", &[]);

    let status = child.wait().unwrap();

    assert!(status.success());
    assert!(!path.exists(), "{} stayed", path.display());
}

#[test]
fn a_process_whose_test_fails_removes_its_directory() {
    // Goal: a failed test, which ends its process with an error, leaves nothing either.
    // Method: a child process makes its directory, then panics, so libtest exits with 101.
    let (mut child, path) = started("panic", &[]);

    let status = child.wait().unwrap();

    assert_eq!(status.code(), Some(101));
    assert!(!path.exists(), "{} stayed", path.display());
}

#[test]
fn a_new_process_removes_what_a_killed_one_left() {
    // Goal: a directory whose process was killed, and so never exited, goes when the next test
    // process starts.
    // Method: kill a child that holds its directory, check it stayed, then run another child.
    let (mut killed, path) = started("wait", &[]);
    killed.kill().unwrap();
    killed.wait().unwrap();
    assert!(path.exists());

    let (mut next, _) = started("exit", &[]);

    assert!(next.wait().unwrap().success());
    assert!(!path.exists(), "{} stayed", path.display());
}

#[test]
fn a_new_process_keeps_the_directory_of_a_running_one() {
    // Goal: a test process starting never removes what a running one still uses.
    // Method: run a child while another holds its directory, then let the holder exit.
    let (mut running, path) = started("wait", &[]);

    let (mut next, _) = started("exit", &[]);

    assert!(next.wait().unwrap().success());
    assert!(path.exists());
    drop(running.stdin.take());
    assert!(running.wait().unwrap().success());
    assert!(!path.exists());
}

#[test]
fn a_retained_directory_stays_past_its_process_and_the_next() {
    // Goal: asked to retain, a process keeps its directory for a reader, and no later process
    // removes it.
    // Method: a child exits with the retain variable set, another runs, then the test removes
    // what stayed.
    let (mut retaining, path) = started("exit", &[(RETAIN, "1")]);
    assert!(retaining.wait().unwrap().success());
    let retained = super::retained_path(&path);

    let (mut next, _) = started("exit", &[]);

    assert!(next.wait().unwrap().success());
    assert!(!path.exists());
    assert!(
        retained.join("written").is_file(),
        "{} is missing",
        retained.display()
    );
    std::fs::remove_dir_all(&retained).unwrap();
}

#[test]
fn the_directory_is_private_to_the_user() {
    // Goal: no other user can read or write what a test makes.
    // Method: read the directory's mode.
    use std::os::unix::fs::PermissionsExt;

    let mode = std::fs::metadata(directory()).unwrap().permissions().mode();

    assert_eq!(mode & 0o777, 0o700);
}

/// The child's side of the tests above, which does nothing unless a test started it.
#[test]
fn child() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    std::fs::write(directory().join("written"), b"written").unwrap();
    // On a line of its own, since libtest's line for this test is still open.
    println!("\n{DIRECTORY_LINE}{}", directory().display());
    std::io::stdout().flush().unwrap();
    match role.as_str() {
        "exit" => {}
        "panic" => panic!("the child's test fails"),
        "wait" => {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
        }
        other => panic!("unknown role {other}"),
    }
}

/// Starts this binary's `child` test in `role`, and returns it with the directory it made.
fn started(role: &str, environment: &[(&str, &str)]) -> (Child, PathBuf) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::child", "--nocapture", "--test-threads=1"])
        .env(ROLE, role)
        .env_remove(RETAIN)
        .envs(environment.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let path = directory_line(child.stdout.take().unwrap());
    assert!(path.starts_with(std::env::temp_dir()));
    (child, path)
}

/// The directory the child named, past libtest's own lines. The rest
/// is read to its end on a thread of its own, so the child's later lines never meet a closed pipe.
fn directory_line(stdout: ChildStdout) -> PathBuf {
    let mut lines = BufReader::new(stdout).lines();
    for _line in 0..8 {
        let line = lines.next().unwrap().unwrap();
        if let Some(path) = line.strip_prefix(DIRECTORY_LINE) {
            let path = PathBuf::from(path);
            std::thread::spawn(move || lines.for_each(|rest| assert!(rest.is_ok())));
            return path;
        }
    }
    panic!("the child named no directory");
}
