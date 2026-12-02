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

fn options_of(arguments: &[&str]) -> Option<Result<(std::path::PathBuf, Option<u64>), String>> {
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

    assert_eq!(parsed, Some(Ok(("a".into(), Some(5)))));
}
