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
