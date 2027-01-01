//! Runs the built `flightctl` on a recording that states its readings, with no
//! Flightdeck app running, as a check of a change to the pages does.

#[cfg(not(feature = "automation"))]
#[test]
fn a_build_without_the_automation_feature_says_what_a_recording_needs() {
    // Goal: someone who asks a build that takes no commands about a recording learns which
    // build does, since only a build with the automation feature reads one.
    // Method: ask the CLI of a build without the feature about a recording, and read how it
    // ends.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_flightctl"))
        .args(["--recording", "/tmp/none", "--command", "state"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, b"");
    let reported = std::str::from_utf8(&output.stderr).unwrap();
    let refusal = "--read /tmp/none needs a build with the automation feature";
    assert!(reported.contains(refusal), "{reported}");
}

#[cfg(not(feature = "automation"))]
#[test]
fn a_build_without_the_automation_feature_plays_and_obeys_nothing() {
    // Goal: the app a release ships shows only what the Mac read and takes no command, since
    // both are for a check of the app and neither is for its user.
    // Method: start `flightdeck` without the feature to play a text, to open a socket and to
    // open one with its window closed, and read how each ends and that none left a recording.
    let folder = std::env::temp_dir().join(format!("flightdeck-refused-{}", std::process::id()));
    let asked: [&[&str]; 3] = [
        &["--play", "/tmp/none.txt"],
        &["--control", "/tmp/none.sock"],
        &["--control", "/tmp/none.sock", "--closed"],
    ];
    for options in asked {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_flightdeck"))
            .arg("--files")
            .arg(&folder)
            .args(options)
            .output()
            .unwrap();

        assert_eq!(output.status.code(), Some(1), "{options:?}");
        let reported = std::str::from_utf8(&output.stderr).unwrap();
        let refusal = "needs a build with the automation feature";
        assert!(reported.contains(refusal), "{reported}");
        assert!(!folder.exists(), "{options:?}");
    }
}

#[test]
fn a_read_of_more_than_one_recording_is_refused() {
    // Goal: a launch that names a recording to read and anything more is refused in every
    // build, so no word after the path is silently dropped.
    // Method: start `flightdeck` to read two paths, and read how it ends.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_flightdeck"))
        .args(["--read", "/tmp/none", "/tmp/other"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
    let reported = std::str::from_utf8(&output.stderr).unwrap();
    let refusal = "--read takes the path of one recording and nothing else";
    assert!(reported.contains(refusal), "{reported}");
}

#[test]
fn a_run_takes_one_source() {
    // Goal: a run reads one source, so a check never mistakes a saved recording's reply for
    // the running app's, never starts an app beside the one it meant to drive, and a run that
    // names none is told what to name.
    // Method: give the CLI both a recording and a socket, a start and a socket, then nothing,
    // and read how each run ends.
    let sources: [&[&str]; 5] = [
        &["--recording", "/tmp/none", "--socket", "/tmp/none.sock"],
        &["--start", "/tmp/none", "--socket", "/tmp/none.sock"],
        &["--descriptor-trial", "both", "--recording", "/tmp/none"],
        &["--installed", "release", "--socket", "/tmp/none.sock"],
        &[],
    ];

    let outputs = sources.map(|source| {
        std::process::Command::new(env!("CARGO_BIN_EXE_flightctl"))
            .args(source)
            .args(["--command", "state"])
            .output()
            .unwrap()
    });

    for output in outputs {
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout, b"");
        let reported = std::str::from_utf8(&output.stderr).unwrap();
        let refusal = "give one of --socket PATH, --recording PATH, \
                       --descriptor-trial MODE, --start FOLDER or --installed IDENTITY";
        assert!(reported.contains(refusal), "{reported}");
    }
}

#[test]
fn a_run_about_the_installed_app_takes_no_command() {
    // Goal: a check that means to drive an app learns that the installed one cannot be driven,
    // rather than read a reply that dropped its command.
    // Method: ask the CLI about the installed app beside a command, and read how it ends.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_flightctl"))
        .args(["--installed", "release", "--command", "state"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, b"");
    let reported = std::str::from_utf8(&output.stderr).unwrap();
    let refusal = "--installed takes no --command, since that app takes none";
    assert!(reported.contains(refusal), "{reported}");
}

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
#[cfg(feature = "automation")]
mod automation {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    use serde_json::Value;

    #[test]
    fn a_descriptor_trial_keeps_the_launchers_extra_descriptor_out_of_the_scan() {
        // Give flightctl an extra copy of its output pipe. The trial child must
        // still pass its three-stream check and report only its own sockets.
        use std::os::unix::process::CommandExt;

        let mut command = Command::new(env!("CARGO_BIN_EXE_flightctl"));
        command.env_remove(scratch::RETAIN).args([
            "--descriptor-trial",
            "both",
            "--command",
            "page",
        ]);
        // SAFETY: fcntl is async-signal-safe. Duplicate into a free slot in
        // this child only, without the close-on-exec flag.
        unsafe {
            command.pre_exec(|| {
                if libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let output = trial(&mut command);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        let counts = &reply["result"]["process"]["detail"]["descriptors"];
        // Three standard streams, control copy, scratch lock, file, Unix listener
        // and three TCP sockets. A leaked pipe would also appear in this list.
        assert_eq!(counts["files"]["listed"], 10);
        assert_eq!(counts["files"]["local_sockets"], 1);
        assert_eq!(counts["network"]["count"], 3);
    }

    #[test]
    fn a_held_process_keeps_its_published_lists_as_the_recording_grows() {
        // Add a file and listener after opening the first card. Publish
        // the two sources separately, then withdraw just the file grant.
        let reply = held_descriptors_history("during");

        let first = held_descriptors_counts(5, 1);
        let second = held_descriptors_counts(6, 2);
        let mut partial = second.clone();
        partial["network"] = serde_json::json!({"status":"No observation"});
        let mut remaining = first.clone();
        remaining["files"] = serde_json::json!({"status":"Denied"});
        assert_eq!(
            reply,
            serde_json::json!({"ok":true,"result":{
                "first":first, "partial":partial, "second":second,
                "held":first, "withdrawn":remaining
            }})
        );
    }

    #[test]
    fn held_descriptors_follow_the_selected_process_and_second_after_exit() {
        // The second child exits after its ordinary sample but before its scan.
        // Check both cards across the gap and exit, then withdraw file access.
        let reply = held_descriptors_history("history");

        assert_eq!(reply, held_descriptors_expected("files"));
    }

    #[test]
    fn held_descriptors_keep_only_files_after_network_access_is_withdrawn() {
        // Withdraw network access instead and reopen both holds with the original grants.
        let reply = held_descriptors_history("history-revoke-network");

        assert_eq!(reply, held_descriptors_expected("network"));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn held_descriptors_distinguish_a_partial_scan_from_an_empty_list() {
        // Inspect one child after exit, from an empty list through denial,
        // a missed socket and truncation, then back to the first hold.
        let reply = held_descriptors_history("coverage");
        let holds = reply["result"]["holds"].as_array().unwrap();
        assert_eq!(holds.len(), 5);
        assert_eq!(holds[0], holds[4]);
        let empty = &holds[0]["network"];
        assert_eq!(empty["status"], "Observed");
        assert_eq!(empty["count"], 0);
        assert_eq!(empty["listeners"], 0);
        for hold in &holds[1..4] {
            assert_eq!(hold["network"]["status"], "Partial");
        }
        assert_eq!(holds[1]["network"]["denied"], 1);
        assert!(holds[1]["network"].get("listeners").is_none());
        assert_eq!(
            holds[2]["network"],
            serde_json::json!({
                "status":"Partial", "count":1, "listeners":1, "listed":2, "missed":1,
                "denied":0, "unsupported":0, "truncated":false
            })
        );
        assert_eq!(holds[3]["network"]["truncated"], true);
        assert!(holds[3]["network"].get("listeners").is_none());
        assert_eq!(holds[1]["files"], "Observed");
        assert_eq!(holds[2]["files"], "No observation");
        assert_eq!(holds[3]["files"], "Observed");
    }

    #[cfg(debug_assertions)]
    #[test]
    fn held_descriptors_match_the_files_and_listeners_each_child_opened() {
        // Compare every local reveal with the child's own handles, including
        // later pages and earlier holds revisited after both children exited.
        let reply = held_descriptors_history("details");

        assert_eq!(
            reply,
            serde_json::json!({"ok":true,"result":{
                "first_verified_ticks":[1,2,4,5,6,7,8,2],
                "second_verified_ticks":[2,4,4],
                "no_observation":{"first":[3],"second":[3,5,6]}
            }})
        );
    }

    /// What a trial printed. A trial gives up when this Mac was too busy to scan within a tick's
    /// second, which says nothing of the histories, so run that one again and no other failure.
    fn trial(command: &mut Command) -> Output {
        for _ in 1..3 {
            let output = command.output().unwrap();
            if !String::from_utf8_lossy(&output.stderr).contains("this Mac was too busy") {
                return output;
            }
        }

        command.output().unwrap()
    }

    fn held_descriptors_history(mode: &str) -> Value {
        let output = trial(
            Command::new(env!("CARGO_BIN_EXE_flightctl"))
                .env_remove(scratch::RETAIN)
                .args(["--descriptor-trial", mode, "--command", "page"]),
        );

        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // A Mac without a sensor can report that source on every ordinary tick.
        let diagnostics = std::str::from_utf8(&output.stderr).unwrap();
        for line in diagnostics.lines() {
            assert!(line.starts_with("collector: "), "{line}");
            for hidden in ["trial-file", "trial-socket", "127.0.0.1"] {
                assert!(!line.contains(hidden));
            }
        }
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn held_descriptors_expected(withdrawn: &str) -> Value {
        let first = held_descriptors_counts(6, 2);
        let second = held_descriptors_counts(13, 9);
        let missing = serde_json::json!({"status":"No observation"});
        let mut first_remaining = first.clone();
        let mut second_remaining = second.clone();
        first_remaining[withdrawn] = serde_json::json!({"status":"Denied"});
        second_remaining[withdrawn] = serde_json::json!({"status":"Denied"});

        // Check the whole reply so an extra field cannot disclose a path or port.
        serde_json::json!({"ok":true, "result":{
            "second_start_ticks":[2], "second_exit_ticks":[6],
            "before_start": {
                "listed":1, "second_present":false, "first":held_descriptors_counts(5, 1)
            },
            "first_before": first,
            "second_before": held_descriptors_counts(12, 8),
            "second_after": second,
            "first_after": held_descriptors_counts(7, 3),
            "before_scan": {
                "exited":false, "descriptors":{"files":missing, "network":missing},
                "first":held_descriptors_counts(8, 4)
            },
            "at_exit": {
                "exited":true, "descriptors":{"files":missing, "network":missing},
                "first":held_descriptors_counts(9, 5)
            },
            "after_exit": {
                "listed":1, "second_present":false, "first":held_descriptors_counts(10, 6)
            },
            "continued": {
                "listed":1, "second_present":false, "first":held_descriptors_counts(11, 7)
            },
            "second_revisited": second,
            "gap": {"files":missing, "network":missing},
            "revisited": first,
            "withdrawn": first_remaining,
            "second_withdrawn": second_remaining,
            "reopened": {"first_before":first_remaining, "second_after":second_remaining}
        }})
    }

    fn held_descriptors_counts(files: u32, listeners: u32) -> Value {
        // The loopback connection adds two sockets. Two descriptors are unsupported.
        let sockets = listeners + 2;
        let listed = files + sockets + 2;
        let observed = serde_json::json!({
            "status":"Observed", "listed":listed, "missed":0, "denied":0,
            "unsupported":2, "truncated":false
        });
        let mut counts = serde_json::json!({"files":observed, "network":observed});
        counts["files"]["count"] = files.into();
        counts["files"]["local_sockets"] = 1.into();
        counts["network"]["count"] = sockets.into();
        counts["network"]["listeners"] = listeners.into();
        counts
    }

    fn held_without(source: &str, files: u32, listeners: u32, status: &str) -> Value {
        let mut detail = held_descriptors_counts(files, listeners);
        detail[source] = serde_json::json!({"status":status});

        detail
    }

    #[cfg(debug_assertions)]
    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_by_eligibility() {
        // The helper receives a live identity, then waits for its exit.
        // The three other children must still have both lists at that tick.
        let reply = held_descriptors_history("eligibility");
        let result = &reply["result"];

        assert_eq!(result["population"], "controlled children");
        assert_eq!(result["live_cards_after_restart"], 4);
        assert_eq!(
            result["fresh_after_restart"],
            serde_json::json!([held_descriptors_counts(5, 1), held_descriptors_counts(9, 5)])
        );
        assert_eq!(result["eligible"], serde_json::json!([2, 2, 4, 4, 2, 2]));
        assert_eq!(result["file_histories"], 16);
        assert_eq!(result["socket_histories"], 16);
        assert_eq!(result["observed_cards"], 16);
        assert_eq!(result["excluded_cards"], 12);
        assert_eq!(result["outside_lifetime"], 8);
        let gap = serde_json::json!({"status":"No observation"});
        assert_eq!(
            result["exit_before_scan"],
            serde_json::json!({
                "departed":{"files":gap, "network":gap},
                "neighbors":[held_descriptors_counts(5, 1), held_descriptors_counts(9, 5),
                             held_descriptors_counts(7, 3)]
            })
        );
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_at_scale() {
        // A short run must verify both archives, the journal and the real
        // process cards. It cannot certify five minutes of CPU consumption.
        let reply = held_descriptors_history("cpu-smoke");
        let result = &reply["result"];

        assert_eq!(result["verdict"], "smoke");
        assert!(result["child_cuts"].as_u64().unwrap() > 0 || result["extra_builder"] == true);
        let upper = &result["bursts"][0]["arrival"]["upper"];
        assert_eq!(
            upper["combined_ns"],
            upper["recorder_ns"].as_u64().unwrap()
                + upper["helper_ns"].as_u64().unwrap()
                + upper["other_children_ns"].as_u64().unwrap()
        );
        assert_eq!(result["complete"], false);
        assert_eq!(result["workload"]["modeled"], 915);
        assert_eq!(
            result["workload"]["network_queries"].as_u64().unwrap()
                + result["missing_network_queries"].as_u64().unwrap(),
            result["workload"]["ticks"].as_u64().unwrap()
        );
        assert_eq!(result["workload"]["rotating"], 14);
        assert!(result["workload"]["verified_ticks"].as_u64().unwrap() >= 8);
        assert_eq!(result["card_pairs"], 2);
        assert_eq!(result["events"]["drops"], 0);
        let burst = &result["events"]["bursts"][0];
        assert_eq!(burst["tick"], 9);
        assert_eq!(burst["total"], 300_000);
        assert_eq!(result["bursts"][0]["events"], burst["total"]);
        assert_eq!(result["bursts"][0]["limit_ppm"], 100_000);
        let suffix: u64 = burst["journal_suffix"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_u64().unwrap())
            .sum();
        assert_eq!(suffix, 300_000 - 20_736);
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_in_a_burst() {
        // Cross the sample limit while two children hold distinct lists.
        // Reopen the event sequence and both cards after a recorder restart.
        let reply = held_descriptors_history("overflow");

        let result = &reply["result"];
        assert_eq!(result["injected"], 21_282);
        assert_eq!(result["inline"], 20_736);
        assert_eq!(result["recovered"], result["injected"]);
        assert_eq!(result["missing"], 0);
        assert_eq!(result["lost_readings"], 0);
        assert_eq!(result["distinct_runs"], true);
        assert_eq!(result["sample_omissions"], result["journal_suffix"]);
        let suffix: u64 = result["journal_suffix"]
            .as_array()
            .unwrap()
            .iter()
            .map(|count| count.as_u64().unwrap())
            .sum();
        assert!(suffix >= 546);
        assert_eq!(result["all_events"], 20_736 + suffix);
        let expected =
            serde_json::json!([held_descriptors_counts(5, 1), held_descriptors_counts(9, 5)]);
        assert_eq!(result["burst"], expected);
        assert_eq!(result["restarted"], expected);
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_with_network_off() {
        // Withdraw socket history during an unsaved minute. Revisit the saved,
        // pending and subsequent file lists after a restart and process exit.
        let before = held_descriptors_counts(9, 5);
        let files_only = |files, listeners| held_without("network", files, listeners, "Denied");
        let saved = files_only(5, 1);
        let continued = files_only(7, 3);

        let reply = held_descriptors_history("withdraw-network");

        assert_eq!(
            reply,
            serde_json::json!({"ok":true, "result":{
                "before":before, "held":files_only(9, 5),
                "remaining":{"files":"on","network":"off"},
                "saved":saved, "pending":files_only(6, 2),
                "continued":continued, "restarted":continued
            }})
        );
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_and_sockets_resume() {
        // Keep a revealed card across deletion and renewal. Reopen the old,
        // disabled and newly recorded seconds after all three children exit.
        let reply = held_descriptors_history("renew-network");

        assert_eq!(reply, held_renewal_expected("network"));
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_and_files_resume() {
        // Check the held file list stays hidden and only new seconds have
        // file paths. Revisit the same children's sockets across both changes.
        let reply = held_descriptors_history("renew-files");

        assert_eq!(reply, held_renewal_expected("files"));
    }

    fn held_renewal_expected(source: &str) -> Value {
        let unobserved =
            |files, listeners| held_without(source, files, listeners, "No observation");
        let old = unobserved(5, 1);
        let mut disabled = unobserved(6, 2);
        let mut short_lived = unobserved(7, 3);
        if source == "files" {
            // With paths off the scanner skips the two unnamed Unix sockets.
            disabled["network"]["unsupported"] = 0.into();
            short_lived["network"]["unsupported"] = 0.into();
        }
        let new = held_descriptors_counts(7, 3);

        serde_json::json!({"ok":true, "result":{
            "before":held_descriptors_counts(9, 5),
            "held":held_without(source, 9, 5, "Denied"),
            "saved":old, "before_deletion":old, "disabled":disabled,
            "short_lived":short_lived,
            "last_disabled":disabled, "renewed":new, "restarted":new,
            "steady_old":unobserved(9, 5),
            "steady_new":held_descriptors_counts(9, 5)
        }})
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_and_data_ages() {
        // Check that shortening retention expires both lists on a held card.
        // Restore the period and reopen the newer card after both children exit.
        let expired = serde_json::json!({"status":"Expired"});
        let recent = held_descriptors_counts(6, 2);

        let reply = held_descriptors_history("retention");

        assert_eq!(
            reply,
            serde_json::json!({"ok":true, "result":{
                "before":held_descriptors_counts(5, 1),
                "expired":{"files":expired, "network":expired},
                "retained":recent, "reopened":recent
            }})
        );
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_and_restarts() {
        // One child spans a scan, another lives entirely between sweeps.
        // Only the first can supply lists, even if both exits are recorded.
        let initial = held_descriptors_counts(5, 1);
        let changed = held_descriptors_counts(6, 2);
        let steady = held_descriptors_counts(9, 5);
        let mut continued = changed.clone();
        let mut other = steady.clone();
        // With paths off the scanner skips the two unnamed Unix sockets.
        continued["network"]["unsupported"] = 0.into();
        other["network"]["unsupported"] = 0.into();

        let reply = held_descriptors_history("settings");

        assert_eq!(
            reply,
            serde_json::json!({"ok":true, "result":{
                "initial":{"files":"off","network":"off"},
                "enabled":{"files":"on","network":"on"},
                "live":[initial,steady],
                "during":[changed,steady],
                "later":[changed,steady],
                "short_lived":held_descriptors_counts(7,3),
                "between_sweeps":"no observation",
                "reopened":[initial,steady],
                "remaining":{"files":"off","network":"on"},
                "prior":[initial["network"],steady["network"]],
                "continued":[continued["network"],other["network"]],
                "deleted":true
            }})
        );
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_mid_run() {
        // Start another child after publication. Revisit their shared tick after both exit.
        let overlap = serde_json::json!({
            "first": held_descriptors_counts(6, 2),
            "second": held_descriptors_counts(9, 5)
        });

        let reply = held_descriptors_history("recorder-children");

        assert_eq!(
            reply,
            serde_json::json!({"ok":true, "result":{
                "verified_ticks":10,
                "before":held_descriptors_counts(5, 1),
                "live":overlap,
                "continued":held_descriptors_counts(6, 2),
                "reopened":overlap
            }})
        );
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits_and_while_live() {
        // Change the child's handles after publication. The first card must still show
        // its original lists while the recorder runs, and the final one the extra pair.
        let reply = held_descriptors_history("recorder-live");

        assert_eq!(
            reply,
            serde_json::json!({"ok":true, "result":{
                "live":held_descriptors_counts(5, 1),
                "stopped":held_descriptors_counts(6, 2)
            }})
        );
    }

    #[test]
    #[ignore = "requires the incident-probe collector beside flightdeck"]
    fn the_recorder_keeps_only_the_requested_histories_after_the_child_exits() {
        // Reopen a real recording with no trial metadata and inspect the child's last tick.
        for (mode, off) in [
            ("recorder", None),
            ("recorder-files", Some("network")),
            ("recorder-network", Some("files")),
        ] {
            let mut expected = held_descriptors_counts(5, 1);
            if let Some(source) = off {
                expected[source] = serde_json::json!({"status":"Off"});
            }
            if off == Some("files") {
                // Both unnamed Unix sockets are skipped before path inspection.
                expected["network"]["unsupported"] = 0.into();
            }

            let reply = held_descriptors_history(mode);

            assert_eq!(
                reply,
                serde_json::json!({"ok":true, "result":expected}),
                "{mode}"
            );
        }
    }

    #[test]
    fn descriptor_trials_report_only_the_selected_sources_after_exit() {
        // Each run takes one real snapshot and opens the exited child's held process card.
        // Look for both the listener and private markers that must never reach stdout.
        for mode in ["both", "files", "network"] {
            let output = trial(
                Command::new(env!("CARGO_BIN_EXE_flightctl"))
                    .env_remove(scratch::RETAIN)
                    .args(["--descriptor-trial", mode, "--command", "page"]),
            );

            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let text = std::str::from_utf8(&output.stdout).unwrap();
            for hidden in ["trial-file", "trial-socket", "127.0.0.1"] {
                assert!(!text.contains(hidden));
            }
            let reply: Value = serde_json::from_str(text).unwrap();
            let detail = &reply["result"]["process"]["detail"];
            let counts = &detail["descriptors"];
            if mode == "network" {
                assert_eq!(counts["files"], serde_json::json!({"status":"Off"}));
            } else {
                assert!(counts["files"]["count"].as_u64().unwrap() >= 2);
                assert_eq!(counts["files"]["local_sockets"], 1);
            }
            if mode == "files" {
                assert_eq!(counts["network"], serde_json::json!({"status":"Off"}));
            } else {
                assert_eq!(counts["network"]["listeners"], 1);
                assert_eq!(counts["network"]["count"], 3);
            }
            assert_eq!(detail["transfer"]["connections"], 0);
        }
    }

    /// Three seconds of two CPUs: in the second the slower is busy 30 of its 100 ticks and the
    /// faster 60, and in the third 10 and 20.
    const STATED: &str = "cpus 1 1
    second 6000
    second 6001
    reading cpu_user_ticks.0 30
    reading cpu_system_ticks.0 0
    reading cpu_nice_ticks.0 0
    reading cpu_idle_ticks.0 70
    reading cpu_user_ticks.1 60
    reading cpu_system_ticks.1 0
    reading cpu_nice_ticks.1 0
    reading cpu_idle_ticks.1 40
    second 6002
    reading cpu_user_ticks.0 40
    reading cpu_system_ticks.0 0
    reading cpu_nice_ticks.0 0
    reading cpu_idle_ticks.0 160
    reading cpu_user_ticks.1 80
    reading cpu_system_ticks.1 0
    reading cpu_nice_ticks.1 0
    reading cpu_idle_ticks.1 120
    ";

    /// A new recording of `STATED` in the test process's directory, under a name no other test
    /// takes.
    fn stated(label: &str) -> PathBuf {
        let recording = scratch::directory().join(format!("{label}-recording"));
        assert_eq!(recording_files::stated::write(STATED, &recording), Ok(3));

        recording
    }

    /// What `flightctl` printed and how it ended, asked `commands` of `recording`.
    fn control(recording: &Path, commands: &[&str]) -> Output {
        let mut control = Command::new(env!("CARGO_BIN_EXE_flightctl"));
        control.arg("--recording").arg(recording);
        for command in commands {
            control.arg("--command").arg(command);
        }

        control.output().unwrap()
    }

    /// The replies in `output`, one for each line it printed.
    fn replies(output: &Output) -> Vec<Value> {
        let printed = std::str::from_utf8(&output.stdout).unwrap();

        printed
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn a_recording_answers_what_a_page_shows_at_a_second() {
        // Goal: a check reads what a page shows at a second of a recording through the CLI, with no
        // Flightdeck app running and nothing printed but the replies.
        // Method: write a recording whose second and third seconds state different CPU readings,
        // ask the CLI for Everything held at the second, and read the use of each kind of core.
        let recording = stated("control-held");

        let output = control(&recording, &["navigate everything", "hold 6001", "page"]);

        assert_eq!(std::str::from_utf8(&output.stderr), Ok(""));
        assert_eq!(output.status.code(), Some(0));
        let replies = replies(&output);
        assert_eq!(replies.len(), 3);
        let page = &replies[2]["result"];
        assert_eq!(page["held_second"], 6_001);
        assert_eq!(page["last_second"], 6_002);
        let charts = page["board"]["charts"].as_array().unwrap();
        let cores = charts.iter().find(|chart| chart["id"] == "board-cores");
        assert_eq!(cores.unwrap()["reading"], "Super 60%, Performance 30%");
    }

    #[test]
    fn a_graph_writes_its_times_in_the_hours_asked_for() {
        // Goal: a graph already drawn takes the hours its reader turned to, and a recording nobody
        // asked otherwise reads the same on every Mac.
        // Method: read the times under the processor's graph as they come, in twelve hours and in
        // twenty-four again. A time of twelve hours ends with the half of its day.
        let recording = stated("control-hours");
        let asked = [
            "hold 6001",
            "state",
            "hours 12",
            "state",
            "hours 24",
            "state",
        ];

        let output = control(&recording, &asked);

        assert_eq!(std::str::from_utf8(&output.stderr), Ok(""));
        let replies = replies(&output);
        let [first, twelve, back] = [1, 3, 5].map(|place| {
            let state = &replies[place]["result"];
            let times = state["plots"]["charts"]["board-cpu"]["times"].clone();
            (
                state["hours"].clone(),
                serde_json::from_value::<Vec<String>>(times).unwrap(),
            )
        });
        let halved = |time: &String| time.ends_with(['M']) && time.contains('\u{202f}');
        assert_eq!([&first.0, &twelve.0], [24, 12]);
        assert!(!first.1.iter().any(halved), "{:?}", first.1);
        assert!(!twelve.1.is_empty());
        assert!(twelve.1.iter().all(halved), "{:?}", twelve.1);
        assert_eq!(first, back);
    }

    #[test]
    fn a_recording_reports_a_command_the_pages_refuse() {
        // Goal: a check learns from the exit status that a command was refused, as it does from a
        // running app, and still gets the replies of the commands around it.
        // Method: ask the CLI to quit between two commands the pages take, and read the status and
        // each reply.
        let recording = stated("control-refusal");

        let output = control(&recording, &["navigate memory-dashboard", "quit", "state"]);

        assert_eq!(output.status.code(), Some(1));
        let replies = replies(&output);
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["ok"], true);
        assert_eq!(
            replies[1]["error"],
            "quit needs a running app; help lists what the pages take"
        );
        assert_eq!(replies[2]["result"]["route"], "memory-dashboard");
    }

    #[test]
    fn a_folder_that_holds_no_recording_is_an_error() {
        // Goal: a check that names the wrong folder is told so, and no reply stands in for one.
        // Method: ask the CLI about a folder nothing was written to, and read what it printed.
        let missing = scratch::directory().join("control-missing-recording");

        let output = control(&missing, &["state"]);

        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout, b"");
        let reported = std::str::from_utf8(&output.stderr).unwrap();
        assert!(reported.contains("holds no recording"), "{reported}");
        assert!(
            reported.contains("before answering \"state\""),
            "{reported}"
        );
    }
}
