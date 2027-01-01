use std::process::{Command, Stdio};

#[test]
fn the_tree_includes_children_of_the_watched_process() {
    // Goal: a helper contributes to the sample alongside the watched process.
    // Method: keep a child alive on a pipe through the first read, then let it exit.
    let mut helper = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();

    let result = super::watch(std::process::id()).and_then(super::Meter::finish);
    let status = helper.wait().unwrap();
    let report = result.unwrap();

    assert!(status.success());
    assert!(report["processes_max"].as_u64().unwrap() >= 2);
    assert!(report["desktop_peak_bytes"].as_u64().unwrap() > 0);
    assert!(report["combined_sampled_peak_bytes"].as_u64().unwrap() > 0);
}

#[test]
fn the_final_sample_preserves_lifetime_cost_without_charging_released_memory() {
    // Goal: a dead desktop still has a peak but contributes nothing to the current sum.
    // Method: wait without reaping and sample only after exit.
    let mut child = Command::new("/usr/bin/true").spawn().unwrap();
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: waitid fills info and leaves our child available for sampling and wait.
    let waited = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id(),
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOWAIT,
        )
    };

    let result = super::watch(child.id()).and_then(super::Meter::finish);
    let status = child.wait().unwrap();
    let report = result.unwrap();

    assert_eq!(waited, 0);
    assert!(status.success());
    assert_eq!(report["desktop_exit_observed"], true);
    assert!(report["desktop_peak_bytes"].as_u64().unwrap() > 0);
    assert_eq!(report["combined_sampled_peak_bytes"], 0);
    assert_eq!(report["sample_failures"], 0);
    assert_eq!(report["desktop_last"]["footprint_bytes"], 0);
    assert_eq!(report["collectors_max"], 0);
    assert!(report["builder_peak_bytes"].is_null());
    assert!(report["collector_peak_bytes"].is_null());
}

#[test]
fn a_pid_outside_the_collectors_range_is_refused() {
    // Avoid reading an arbitrary PID or tripping the collector's precondition.
    for pid in [0, 100_000, u32::MAX] {
        assert!(super::desktop(pid).is_err());
    }
}

#[test]
fn a_descendant_with_the_recorders_name_is_not_a_second_direct_child() {
    // The desktop starts the recorder directly. Give its child the same name and a
    // different peak so attributing that peak to the recorder is observable too.
    let mut report = super::Report::default();
    assert!(report.helper(b"collector", true, 10));
    assert!(!report.helper(b"collector", false, 20));
    assert!(!report.helper(b"recording_build", false, 30));
    let result = report.summary();
    assert_eq!(result["collector_peak_bytes"], 10);
    assert_eq!(result["builder_peak_bytes"], 30);
    assert_eq!(result["nested_collector_samples"], 1);
}

#[test]
fn a_top_that_runs_as_root_is_counted_and_fails_no_sample() {
    // Goal: the recorder's top, whose footprint macOS gives root alone, leaves a run conclusive.
    // Method: start top under a shell that ends it once its input closes, wait for the sweep
    // that finds it, and take one more with a report of its own.
    let mut shell = Command::new("/bin/sh")
        .args([
            "-c",
            "/usr/bin/top -l 0 -s 60 -stats pid > /dev/null & read line; kill $!",
        ])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let root = super::process_id(shell.id()).unwrap();
    let found = (0..500).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        let mut sweep = super::Report::default();
        sweep.sample(root).unwrap();
        sweep.summary()["unmeasured_top_samples"] == 1
    });

    let mut report = super::Report::default();
    report.sample(root).unwrap();
    shell.wait().unwrap();
    let result = report.summary();

    assert!(found);
    assert_eq!(result["sample_failures"], 0);
    assert_eq!(result["unmeasured_top_samples"], 1);
    assert_eq!(result["processes_max"], 2);
}
