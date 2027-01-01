use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{RETAIN, directory, enterable_directory, test_directory_removed};

/// What a child run of this binary does, named in its environment.
const ROLE: &str = "SCRATCH_TEST_ROLE";
/// What starts the line on which the child names its directory.
const DIRECTORY_LINE: &str = "directory: ";
/// How long a child that should end on its own may take before the test gives up on it.
const CHILD_LIMIT: Duration = Duration::from_secs(20);

#[test]
fn a_process_that_exits_leaves_nothing() {
    // Goal: a test process that ends normally leaves nothing in the temporary directory.
    // Method: a child process makes its directory, writes a file in it and exits.
    if child_role() {
        return;
    }
    let parent = Parent::new("tests::a_process_that_exits_leaves_nothing");
    let mut child = parent.started("exit");

    let status = child.wait().unwrap();

    assert!(status.success());
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn a_process_whose_test_fails_leaves_nothing() {
    // Goal: a failed test, which ends its process with an error, leaves nothing either.
    // Method: a child process makes its directory, then panics, so libtest exits with 101.
    if child_role() {
        return;
    }
    let parent = Parent::new("tests::a_process_whose_test_fails_leaves_nothing");
    let mut child = parent.started("panic");

    let status = child.wait().unwrap();

    assert_eq!(status.code(), Some(101));
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn a_failed_test_whose_directory_cannot_be_removed_ends_as_any_failed_test() {
    // Goal: a failed test ends with its own failure where its directory cannot be removed too,
    // since a second panic would abort the process, with every test still to run.
    // Method: a child process fails a test whose directory is already gone, so libtest exits
    // with 101.
    if child_role() {
        return;
    }
    let parent = Parent::new(
        "tests::a_failed_test_whose_directory_cannot_be_removed_ends_as_any_failed_test",
    );
    let mut child = parent.started("panic-without-directory");

    let status = child.wait().unwrap();

    assert_eq!(status.code(), Some(101), "{status}");
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn a_directory_a_test_locked_goes_with_the_test() {
    // Goal: a test that takes the modes of a directory away, and fails before it gives them
    // back, leaves nothing for the tests after it.
    // Method: remove a test's directory holding one of mode 000 with a file in it.
    let path = directory().join("locked-by-a-test");
    let locked = path.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("inner"), b"inner").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

    test_directory_removed(&path);

    assert!(!path.exists());
}

#[test]
#[should_panic(expected = "stayed")]
fn a_directory_that_stays_fails_a_test_that_passed() {
    // Goal: a test that passed fails where its directory cannot be removed, so a file it lost
    // track of shows.
    // Method: remove a directory that is already gone.
    test_directory_removed(&directory().join("gone-before-its-test"));
}

#[test]
fn a_process_that_made_a_directory_read_only_leaves_nothing() {
    // Goal: a test that leaves a directory it may no longer change still leaves nothing, as a
    // failed test that set a mode and never restored it does.
    // Method: a child process makes a directory of mode 500 holding a file, then exits.
    if child_role() {
        return;
    }
    let parent = Parent::new("tests::a_process_that_made_a_directory_read_only_leaves_nothing");
    let mut child = parent.started("shielded-exit");

    let status = child.wait().unwrap();

    assert!(status.success());
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn a_new_process_removes_what_a_killed_one_left() {
    // Goal: what a process that was killed, and so never exited, left goes when the next test
    // process starts.
    // Method: kill a child that holds its directory, then run another child to its exit.
    if child_role() {
        return;
    }
    let parent = Parent::new("tests::a_new_process_removes_what_a_killed_one_left");
    let mut killed = parent.started("wait");
    killed.kill().unwrap();
    killed.wait().unwrap();

    let mut next = parent.started("exit");

    assert!(next.wait().unwrap().success());
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn a_new_process_removes_a_read_only_directory_a_killed_one_left() {
    // Goal: a killed process's directory goes even where it holds a directory of mode 500,
    // which a plain removal cannot empty.
    // Method: kill a child that made such a directory, then run another child to its exit.
    if child_role() {
        return;
    }
    let parent =
        Parent::new("tests::a_new_process_removes_a_read_only_directory_a_killed_one_left");
    let mut killed = parent.started("shielded-wait");
    killed.kill().unwrap();
    killed.wait().unwrap();

    let mut next = parent.started("exit");

    assert!(next.wait().unwrap().success());
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn a_new_process_removes_the_lock_of_one_killed_before_its_directory() {
    // Goal: a process killed after making its lock file and before its directory leaves
    // nothing past the next test process's start.
    // Method: a child makes a lock file as a test process does first, then is killed, and
    // another child runs to its exit.
    if child_role() {
        return;
    }
    let parent =
        Parent::new("tests::a_new_process_removes_the_lock_of_one_killed_before_its_directory");
    let mut killed = parent.started("locked");
    killed.kill().unwrap();
    killed.wait().unwrap();

    let mut next = parent.started("exit");

    assert!(next.wait().unwrap().success());
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn a_new_process_keeps_the_lock_file_of_a_running_one_yet_to_lock_it() {
    // Goal: a test process starting never removes the lock file of a running one caught between
    // making the file and taking its lock, which the kernel does one after the other, so the
    // running one is never left without its lock.
    // Method: a child makes its lock file without taking the lock, as a process does in that
    // moment, while another child runs to its exit.
    if child_role() {
        return;
    }
    let parent =
        Parent::new("tests::a_new_process_keeps_the_lock_file_of_a_running_one_yet_to_lock_it");
    let (mut making, lock_path) = parent.started_with("unlocked", &[]);

    let mut next = parent.started("exit");

    assert!(next.wait().unwrap().success());
    assert!(lock_path.is_file());
    drop(making.stdin.take());
    assert!(making.wait().unwrap().success());
}

#[test]
fn a_new_process_keeps_the_directory_of_a_running_one() {
    // Goal: a test process starting never removes what a running one still uses.
    // Method: run a child while another holds its directory, then let the holder exit.
    if child_role() {
        return;
    }
    let parent = Parent::new("tests::a_new_process_keeps_the_directory_of_a_running_one");
    let mut running = parent.started("wait");
    let path = running_directory(&parent);

    let mut next = parent.started("exit");

    assert!(next.wait().unwrap().success());
    assert!(path.join("written").is_file());
    drop(running.stdin.take());
    assert!(running.wait().unwrap().success());
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn a_disk_attached_inside_a_killed_process_s_directory_keeps_its_files() {
    // Goal: removing what a killed process left never reaches into a disk image attached inside
    // it, and the directory goes once the image is detached.
    // Method: attach an image inside a child's directory and write a file on it, kill the child,
    // run another, then detach the image and run a third.
    if child_role() {
        return;
    }
    let parent =
        Parent::new("tests::a_disk_attached_inside_a_killed_process_s_directory_keeps_its_files");
    let mut killed = parent.started("wait");
    let path = running_directory(&parent);
    let disk = Disk::attached(&path.join("mount"));
    std::fs::write(path.join("mount/kept"), b"kept").unwrap();
    killed.kill().unwrap();
    killed.wait().unwrap();

    let mut next = parent.started("exit");

    assert!(next.wait().unwrap().success());
    assert!(path.join("mount/kept").is_file());
    drop(disk);
    let mut last = parent.started("exit");
    assert!(last.wait().unwrap().success());
    assert_eq!(parent.names(), Vec::<String>::new());
}

#[test]
fn entries_of_other_kinds_neither_hold_nor_fail_a_process() {
    // Goal: an entry in the temporary directory named as a test's but of another kind, which a
    // careless or hostile program may make, never hangs or fails a test process.
    // Method: make a pipe and a directory holding a pipe under test names, then run a child to
    // its exit within a limit.
    if child_role() {
        return;
    }
    let parent = Parent::new("tests::entries_of_other_kinds_neither_hold_nor_fail_a_process");
    pipe_made(&parent.path.join("flightdeck-test-1-1.lock"));
    std::fs::create_dir(parent.path.join("flightdeck-test-2-2")).unwrap();
    pipe_made(&parent.path.join("flightdeck-test-2-2/lock"));
    let mut child = parent.spawned("exit", &[]);

    let status = exited_within(&mut child, CHILD_LIMIT);

    assert_eq!(status.map(|status| status.success()), Some(true));
}

#[test]
fn a_retained_directory_stays_past_its_process_and_the_next() {
    // Goal: asked to retain, a process keeps its directory for a reader, and no later process
    // removes it.
    // Method: a child exits with the retain variable set, then another runs.
    if child_role() {
        return;
    }
    let parent = Parent::new("tests::a_retained_directory_stays_past_its_process_and_the_next");
    let (mut retaining, _) = parent.started_with("exit", &[(RETAIN, "1")]);
    assert!(retaining.wait().unwrap().success());

    let mut next = parent.started("exit");

    assert!(next.wait().unwrap().success());
    let names = parent.names();
    assert_eq!(names.len(), 1);
    assert!(names[0].ends_with(".retained"), "{names:?}");
    assert!(parent.path.join(&names[0]).join("written").is_file());
}

#[test]
fn the_directory_is_private_to_the_user() {
    // Goal: no other user can read or write what a test makes.
    // Method: read the directory's mode.
    let mode = std::fs::metadata(directory()).unwrap().permissions().mode();

    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn every_user_may_enter_the_enterable_directory_and_none_may_list_or_change_it() {
    // Goal: a process of another user, as a test starts it, reaches what a test puts in the
    // enterable directory by its path, and cannot list the directory or write in it.
    // Method: read the mode of the directory and of every directory above it.
    let path = enterable_directory();

    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    let closed: Vec<_> = path
        .ancestors()
        .skip(1)
        .filter(|above| std::fs::metadata(above).unwrap().permissions().mode() & 0o001 == 0)
        .collect();

    assert_eq!(mode & 0o777, 0o711);
    assert_eq!(closed, Vec::<&Path>::new());
}

#[test]
fn a_process_that_exits_leaves_no_enterable_directory() {
    // Goal: a test process that ends normally leaves nothing of its enterable directory.
    // Method: a child process makes its enterable directory, writes a file in it and exits.
    if child_role() {
        return;
    }
    let parent = Parent::new("tests::a_process_that_exits_leaves_no_enterable_directory");
    let (mut child, path) = parent.started_with("enterable-exit", &[]);

    let status = child.wait().unwrap();

    assert!(status.success());
    assert!(!path.exists());
    assert!(!lock_path_of(&path).exists());
}

#[test]
fn a_new_process_removes_the_enterable_directory_a_killed_one_left() {
    // Goal: what a killed process left in its enterable directory goes when the next test
    // process makes its own.
    // Method: kill a child that holds its enterable directory, then run another child that
    // makes one to its exit.
    if child_role() {
        return;
    }
    let parent =
        Parent::new("tests::a_new_process_removes_the_enterable_directory_a_killed_one_left");
    let (mut killed, path) = parent.started_with("enterable-wait", &[]);
    killed.kill().unwrap();
    killed.wait().unwrap();

    let (mut next, _) = parent.started_with("enterable-exit", &[]);

    assert!(next.wait().unwrap().success());
    assert!(!path.exists());
    assert!(!lock_path_of(&path).exists());
}

/// Whether this process is a child a test above started, run again as that test in the role
/// `ROLE` names, in which case it has acted out that ending of a test process: made its
/// directory, or its enterable directory where the role starts with `enterable-`, written a file
/// in it and named it on stdout, then ended as the role says. The roles `locked` and `unlocked`
/// make only a lock file, holding its lock or not, name it and wait.
fn child_role() -> bool {
    let role = match std::env::var(ROLE) {
        Ok(role) => role,
        Err(std::env::VarError::NotPresent) => return false,
        Err(error) => panic!("invalid child role: {error}"),
    };
    if role == "locked" || role == "unlocked" {
        let lock_path =
            std::env::temp_dir().join(format!("flightdeck-test-{}-1.lock", std::process::id()));
        let _lock = if role == "locked" {
            super::lock_created(&lock_path).unwrap()
        } else {
            std::fs::File::create_new(&lock_path).unwrap()
        };
        println!("\n{DIRECTORY_LINE}{}", lock_path.display());
        std::io::stdout().flush().unwrap();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        return true;
    }
    let (made, ending) = match role.strip_prefix("enterable-") {
        Some(ending) => (enterable_directory(), ending),
        None => (directory(), role.as_str()),
    };
    std::fs::write(made.join("written"), b"written").unwrap();
    if ending.starts_with("shielded") {
        let shielded = made.join("shielded");
        std::fs::create_dir(&shielded).unwrap();
        std::fs::write(shielded.join("inner"), b"inner").unwrap();
        std::fs::set_permissions(&shielded, std::fs::Permissions::from_mode(0o500)).unwrap();
    }
    // On a line of its own, since libtest's line for this test is still open.
    println!("\n{DIRECTORY_LINE}{}", made.display());
    std::io::stdout().flush().unwrap();
    match ending {
        "exit" | "shielded-exit" => {}
        "panic" => panic!("the child's test fails"),
        "panic-without-directory" => {
            let _directory = TestDirectory(made.join("gone"));
            panic!("the child's test fails");
        }
        "wait" | "shielded-wait" => {
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
        }
        other => panic!("unknown role {other}"),
    }
    true
}

/// A directory of one test, removed when dropped, as each crate's tests keep theirs.
struct TestDirectory(PathBuf);

impl Drop for TestDirectory {
    fn drop(&mut self) {
        test_directory_removed(&self.0);
    }
}

/// A temporary directory of one test's own, in which the children it starts make theirs, so no
/// other test process meets them. It goes with this process's own directory.
struct Parent {
    path: PathBuf,
    /// The test that made it, which its children run again in their roles.
    test: &'static str,
}

impl Parent {
    fn new(test: &'static str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let path = directory().join(format!("parent-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&path).unwrap();
        Self { path, test }
    }

    /// Starts its test again as a child in `role` with this directory as its temporary one,
    /// once it has made its own directory.
    fn started(&self, role: &str) -> Child {
        self.started_with(role, &[]).0
    }

    /// Starts its test again as a child in `role`, as `started` does, with `environment` added,
    /// and gives the directory the child named.
    fn started_with(&self, role: &str, environment: &[(&str, &str)]) -> (Child, PathBuf) {
        let mut child = self.spawned(role, environment);
        let named = directory_line(child.stdout.take().unwrap());
        let Some(path) = named else {
            let status = child.wait().unwrap();
            let mut diagnostics = String::new();
            child
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut diagnostics)
                .unwrap();
            panic!("the child named no directory, {status}: {diagnostics}");
        };
        (child, path)
    }

    /// Starts its test again as a child in `role`, without waiting for it to make its
    /// directory.
    fn spawned(&self, role: &str, environment: &[(&str, &str)]) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", self.test, "--nocapture", "--test-threads=1"])
            .env(ROLE, role)
            .env("TMPDIR", &self.path)
            .env_remove(RETAIN)
            .envs(environment.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// The names this directory holds, sorted.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// The one directory a running child holds in `parent`.
fn running_directory(parent: &Parent) -> PathBuf {
    let directories: Vec<_> = std::fs::read_dir(&parent.path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(directories.len(), 1, "{directories:?}");
    directories.into_iter().next().unwrap()
}

/// The lock file beside the test directory at `path`.
fn lock_path_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(super::LOCK_SUFFIX);
    PathBuf::from(name)
}

/// Whether the child named its directory past libtest's own lines. The rest is read to its end
/// on a thread of its own, so the child's later lines never meet a closed pipe.
fn directory_line(stdout: ChildStdout) -> Option<PathBuf> {
    let mut lines = BufReader::new(stdout).lines();
    for _line in 0..8 {
        let line = lines.next()?.unwrap();
        if let Some(path) = line.strip_prefix(DIRECTORY_LINE) {
            std::thread::spawn(move || lines.for_each(|rest| assert!(rest.is_ok())));
            return Some(PathBuf::from(path));
        }
    }
    None
}

/// The child's exit status, or `None` once `limit` passed, when the child is killed.
fn exited_within(child: &mut Child, limit: Duration) -> Option<std::process::ExitStatus> {
    let started = Instant::now();
    while started.elapsed() < limit {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    None
}

/// Makes a named pipe at `path`.
fn pipe_made(path: &Path) {
    let made = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

/// A small disk image attached at a mount point, detached when dropped.
struct Disk {
    device: String,
}

impl Disk {
    fn attached(mount: &Path) -> Self {
        let image = mount.with_extension("dmg");
        let created = Command::new("hdiutil")
            .args([
                "create", "-quiet", "-size", "1m", "-fs", "HFS+", "-layout", "NONE",
            ])
            .args(["-volname", "fdscratch"])
            .arg(&image)
            .status()
            .unwrap();
        assert!(created.success());
        let attached = Command::new("hdiutil")
            .args(["attach", "-nobrowse", "-noautoopen", "-mountpoint"])
            .arg(mount)
            .arg(&image)
            .output()
            .unwrap();
        assert!(attached.status.success(), "{attached:?}");
        let text = String::from_utf8(attached.stdout).unwrap();
        let device = text.split_whitespace().next().unwrap().to_owned();
        Self { device }
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let detached = Command::new("hdiutil")
            .args(["detach", "-quiet", "-force", &self.device])
            .status()
            .unwrap();
        if !std::thread::panicking() {
            assert!(detached.success());
        }
    }
}
