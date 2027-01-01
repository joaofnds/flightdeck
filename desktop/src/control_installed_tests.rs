use super::{report_running_executable, run};

#[test]
fn an_identity_no_bundle_has_is_refused() {
    // Goal: a slip in the identity never reads as an app that does not run.
    // Method: ask about one.
    assert_eq!(
        run("releases"),
        Err("--installed takes release or build, not \"releases\"".into())
    );
}

#[test]
fn a_process_that_runs_has_the_executable_it_runs() {
    // Goal: an app that runs is told from one macOS still lists after its process ended.
    // Method: ask for the executable of this test's own process.
    let pid = i32::try_from(std::process::id()).unwrap();

    let executable = report_running_executable(pid);

    assert_eq!(executable, Some(std::env::current_exe().unwrap()));
}

#[test]
fn a_process_that_exited_has_no_executable() {
    // Goal: the report lists no app whose process is gone, which macOS still lists for a moment
    // after a crash, beside the app that came back.
    // Method: ask for the executable of a process that has exited and been waited for.
    let mut exited = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    assert!(exited.wait().unwrap().success());
    let pid = i32::try_from(exited.id()).unwrap();

    assert_eq!(report_running_executable(pid), None);
}
