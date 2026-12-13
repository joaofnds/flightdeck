use std::path::Path;

use super::helper_of;

#[test]
fn an_app_in_a_bundle_finds_its_helper_among_the_bundle_s_helpers() {
    // Goal: the packaged app starts the helpers the bundle carries.
    // Method: look up a helper for an executable in a bundle's Contents/MacOS.
    let executable = Path::new("/Applications/Flightdeck.app/Contents/MacOS/flightdeck");

    let helper = helper_of(executable, "collector").unwrap();

    assert_eq!(
        helper,
        Path::new("/Applications/Flightdeck.app/Contents/Helpers/collector")
    );
}

#[test]
fn a_helper_in_a_bundle_finds_another_beside_it() {
    // Goal: a helper the app started starts the helpers the same bundle carries.
    // Method: look up a helper for an executable in a bundle's Contents/Helpers.
    let executable = Path::new("/Applications/Flightdeck.app/Contents/Helpers/collector");

    let helper = helper_of(executable, "recording_build").unwrap();

    assert_eq!(
        helper,
        Path::new("/Applications/Flightdeck.app/Contents/Helpers/recording_build")
    );
}

#[test]
fn a_program_outside_a_bundle_finds_its_helper_beside_it() {
    // Goal: a build's programs start the helpers the same build put beside them.
    // Method: look up a helper for an executable in a target directory's profile.
    let executable = Path::new("/checkout/target/debug/flightdeck");

    let helper = helper_of(executable, "collector").unwrap();

    assert_eq!(helper, Path::new("/checkout/target/debug/collector"));
}

#[test]
fn a_program_in_a_macos_directory_outside_a_bundle_finds_its_helper_beside_it() {
    // Goal: only a bundle's Contents/MacOS counts as a bundle, as the bundle's own check says.
    // Method: look up a helper for an executable in a MacOS directory with no Contents above it.
    let executable = Path::new("/checkout/MacOS/flightdeck");

    let helper = helper_of(executable, "collector").unwrap();

    assert_eq!(helper, Path::new("/checkout/MacOS/collector"));
}

#[test]
fn a_program_with_no_directory_is_refused() {
    // Goal: a lookup never makes up a place for a helper.
    // Method: look up a helper for an executable path with no parent.
    let refused = helper_of(Path::new("/"), "collector");

    assert_eq!(
        refused.map_err(|error| error.kind()),
        Err(std::io::ErrorKind::InvalidInput)
    );
}
