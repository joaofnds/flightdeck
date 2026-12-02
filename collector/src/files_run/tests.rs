use collector::clock::Timebase;

#[test]
fn a_pass_names_its_boot_by_the_boot_session_as_todays_retention_does() {
    // Goal: a step of the wall clock within one boot never reads as a reboot, so the files key
    // a boot as today's retention does, by its session UUID, which macOS keeps for the boot
    // whatever the wall clock does (docs/recording-format.md, Retention).
    // Method: read the clocks as a seal pass does, and compare its boot with the session's 128
    // bits read by today's rule.
    let session = collector::recording::boot_identity().unwrap();

    let reading = super::reading(Timebase::read().unwrap()).unwrap();

    let expected = (u128::from(session.0[0]) << 64) | u128::from(session.0[1]);
    assert_eq!(expected, reading.boot);
}

fn options_of(arguments: &[&str]) -> Option<Result<super::FilesOptions, String>> {
    let arguments: Vec<String> = arguments.iter().map(|&text| text.to_owned()).collect();
    super::options(&arguments)
}

#[test]
fn the_files_mode_refuses_a_recording_named_twice() {
    // Goal: a run records where it was told, never the last of two places named.
    // Method: parse `--files` given twice.
    let parsed = options_of(&["--files", "a", "--files", "b"]);

    assert!(matches!(parsed, Some(Err(_))), "{parsed:?}");
}

#[test]
fn the_files_mode_refuses_a_run_of_no_seconds() {
    // Goal: `--seconds 0` asks for nothing the run could do, so it is refused rather than run
    // a tick.
    // Method: parse `--seconds 0`.
    let parsed = options_of(&["--files", "a", "--seconds", "0"]);

    assert!(matches!(parsed, Some(Err(_))), "{parsed:?}");
}

#[test]
fn the_files_mode_takes_a_recording_and_its_seconds() {
    // Goal: the flags a test run gives reach the run.
    // Method: parse `--files a --seconds 5`.
    let parsed = options_of(&["--files", "a", "--seconds", "5"]);

    assert_eq!(
        parsed,
        Some(Ok(super::FilesOptions {
            path: "a".into(),
            seconds: Some(5),
            until_input_ends: false,
        }))
    );
}

#[test]
fn the_files_mode_takes_a_stop_at_the_end_of_its_input() {
    // Goal: the app that starts the process can tie the process's life to its own.
    // Method: parse `--until-input-ends` after the recording.
    let parsed = options_of(&["--files", "a", "--until-input-ends"]);

    assert_eq!(
        parsed,
        Some(Ok(super::FilesOptions {
            path: "a".into(),
            seconds: None,
            until_input_ends: true,
        }))
    );
}

#[test]
fn a_start_that_fails_for_want_of_space_says_the_disk_is_full() {
    // Goal: a recovery that fails at start for a full disk is served as a full disk, not as the
    // debug text of the failure.
    // Method: make the refusal of a start whose seal failed with `StorageFull`, and its reason.
    let failure = recording_files::lifecycle::Failure::Io(std::io::ErrorKind::StorageFull.into());

    let refusal = super::start_error(failure).into();

    assert_eq!(super::refusal_reason(&refusal), "the disk is full");
}
