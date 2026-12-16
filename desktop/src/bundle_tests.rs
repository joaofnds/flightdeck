use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{BUILD_IDENTIFIER, INFO_PLIST, Identity, Inputs, create_from, validate_bundle};

struct Fixture {
    root: PathBuf,
    inputs: Inputs,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            scratch::directory().join(format!("flightdeck-bundle-{}-{serial}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let inputs = Inputs {
            executable: root.join("flightdeck"),
            output: root.join("Flightdeck.app"),
            identity: Identity::Build,
        };
        write_executable(&inputs.executable, b"app");
        write_executable(&root.join("collector"), b"collector");
        write_executable(&root.join("recording_build"), b"recording_build");
        Self { root, inputs }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

fn write_executable(path: &std::path::Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn complete_bundle_keeps_the_built_executables_and_resources() {
    // Goal: distribution uses these build inputs and retains executable permissions.
    // Method: assemble isolated named files and validate the resulting packaged artifact.
    let fixture = Fixture::new();

    create_from(&fixture.inputs).unwrap();
    let contents = fixture.inputs.output.join("Contents");
    validate_bundle(&contents.join("MacOS/flightdeck"), None).unwrap();

    assert_eq!(
        std::fs::read(contents.join("MacOS/flightdeck")).unwrap(),
        b"app"
    );
    assert_eq!(
        std::fs::read(contents.join("Helpers/collector")).unwrap(),
        b"collector"
    );
}

#[test]
fn a_bundle_carries_the_builder_of_hour_and_day_files() {
    // Goal: the recording process starts `recording_build` from beside itself to build each ended
    // hour and day, so the packaged app carries it or its recording keeps no hour or day file.
    // Method: assemble a bundle and read the helper it carries.
    let fixture = Fixture::new();

    create_from(&fixture.inputs).unwrap();

    let contents = fixture.inputs.output.join("Contents");
    assert_eq!(
        std::fs::read(contents.join("Helpers/recording_build")).unwrap(),
        b"recording_build"
    );
}

#[test]
fn rebuilding_a_bundle_retires_the_previous_recording_helpers() {
    // Goal: a reused output directory ships exactly the programs this build starts.
    // Method: add both former helpers, check the stale bundle, then rebuild in place.
    let fixture = Fixture::new();
    create_from(&fixture.inputs).unwrap();
    let contents = fixture.inputs.output.join("Contents");
    let helpers = contents.join("Helpers");
    for name in ["persister", "recorder"] {
        write_executable(&helpers.join(name), b"previous build");
    }

    let stale = validate_bundle(&contents.join("MacOS/flightdeck"), None);
    create_from(&fixture.inputs).unwrap();

    assert!(stale.is_err());
    assert_eq!(std::fs::read_dir(helpers).unwrap().count(), 2);
    validate_bundle(&contents.join("MacOS/flightdeck"), None).unwrap();
}

#[test]
fn an_unexpected_helper_blocks_replacement_and_is_left_alone() {
    // Goal: packaging cannot ship or delete an unknown program.
    // Method: leave a third executable alongside the helpers and change the input app.
    let fixture = Fixture::new();
    create_from(&fixture.inputs).unwrap();
    let contents = fixture.inputs.output.join("Contents");
    let extra = contents.join("Helpers/unknown");
    write_executable(&extra, b"private");
    write_executable(&fixture.inputs.executable, b"replacement");

    let rebuilt = create_from(&fixture.inputs);

    assert!(rebuilt.is_err());
    assert!(validate_bundle(&contents.join("MacOS/flightdeck"), None).is_err());
    assert_eq!(std::fs::read(extra).unwrap(), b"private");
    assert_eq!(
        std::fs::read(contents.join("MacOS/flightdeck")).unwrap(),
        b"app"
    );
}

#[test]
fn a_link_to_another_build_cannot_authorize_helper_removal() {
    // Goal: rebuilding must never follow a link to a different helper directory.
    // Method: point Helpers at a neighbor with a program under an old name.
    let fixture = Fixture::new();
    let contents = fixture.inputs.output.join("Contents");
    std::fs::create_dir_all(&contents).unwrap();
    let other = fixture.root.join("neighbor");
    std::fs::create_dir(&other).unwrap();
    write_executable(&other.join("recorder"), b"keep");
    std::os::unix::fs::symlink(&other, contents.join("Helpers")).unwrap();

    let result = create_from(&fixture.inputs);

    assert!(result.is_err());
    assert_eq!(std::fs::read(other.join("recorder")).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(other).unwrap().count(), 1);
}

#[test]
fn packaging_refuses_redirected_application_directories() {
    // Goal: a link inside the bundle cannot redirect replacement into a neighboring bundle.
    // Method: substitute a link to the original directory before rebuilding.
    for name in ["MacOS", "Resources"] {
        let fixture = Fixture::new();
        create_from(&fixture.inputs).unwrap();
        let contents = fixture.inputs.output.join("Contents");
        let other = fixture.root.join(name);
        std::fs::rename(contents.join(name), &other).unwrap();
        std::os::unix::fs::symlink(&other, contents.join(name)).unwrap();
        write_executable(&fixture.inputs.executable, b"replacement");

        let checked = validate_bundle(&contents.join("MacOS/flightdeck"), None);
        let rebuilt = create_from(&fixture.inputs);

        assert!(checked.is_err(), "{name}");
        assert!(rebuilt.is_err(), "{name}");
        assert_eq!(
            std::fs::read(contents.join("MacOS/flightdeck")).unwrap(),
            b"app"
        );
    }
}

#[test]
fn an_interrupted_helper_copy_is_replaced_on_retry() {
    // Goal: a staged copy cannot ship or prevent the next build from finishing.
    // Method: stop before the rename and retry with new bytes.
    let fixture = Fixture::new();
    create_from(&fixture.inputs).unwrap();
    let contents = fixture.inputs.output.join("Contents");
    let staged = contents.join("Helpers/collector.staged");
    std::fs::write(&staged, b"part").unwrap();
    write_executable(&fixture.root.join("collector"), b"new");

    assert!(validate_bundle(&contents.join("MacOS/flightdeck"), None).is_err());
    create_from(&fixture.inputs).unwrap();

    assert!(!staged.exists());
    assert_eq!(
        std::fs::read(contents.join("Helpers/collector")).unwrap(),
        b"new"
    );
}

#[test]
fn an_existing_link_cannot_redirect_a_bundle_write() {
    // Goal: neither a resource nor a partial copy should overwrite another file.
    // Method: hard link a neighbor at each in-place write destination.
    for path in [
        "Helpers/collector.staged",
        "MacOS/flightdeck.staged",
        "Info.plist",
        "Resources/schematic_rotor.png",
    ] {
        let fixture = Fixture::new();
        let other = fixture.root.join("neighbor");
        std::fs::write(&other, b"private").unwrap();
        let target = fixture.inputs.output.join("Contents").join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::hard_link(&other, target).unwrap();

        let result = create_from(&fixture.inputs);

        assert!(result.is_err(), "{path}");
        assert_eq!(std::fs::read(other).unwrap(), b"private");
    }
}

#[test]
fn a_copy_of_the_bundle_descriptor_cannot_block_the_next_build() {
    // Goal: a concurrent fork cannot hold the output lock past success or failure.
    // Method: keep a copy open through a build, a refused rebuild and an immediate retry.
    let fixture = Fixture::new();
    let output = &fixture.inputs.output;
    std::fs::create_dir(output).unwrap();
    let bundle = std::fs::File::open(output).unwrap();
    let copy = bundle.try_clone().unwrap();
    super::build_with_lock(&fixture.inputs, &bundle).unwrap();
    let extra = output.join("Contents/Helpers/extra");
    write_executable(&extra, b"unexpected");

    let refused = create_from(&fixture.inputs).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::InvalidData);
    let refused = super::build_with_lock(&fixture.inputs, &bundle).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::InvalidData);
    drop(bundle);
    std::fs::remove_file(extra).unwrap();

    create_from(&fixture.inputs).unwrap();
    drop(copy);
}

#[test]
fn a_concurrent_packager_cannot_replace_the_bundle() {
    // Goal: a second build cannot race the helper inventory of the first.
    // Method: hold the output lock during a second build, then release it and retry.
    let fixture = Fixture::new();
    create_from(&fixture.inputs).unwrap();
    let bundle = std::fs::File::open(&fixture.inputs.output).unwrap();
    bundle.try_lock().unwrap();

    let competing = create_from(&fixture.inputs);
    // A concurrent fork can briefly keep the descriptor alive after close.
    bundle.unlock().unwrap();

    assert!(competing.is_err());
    create_from(&fixture.inputs).unwrap();
}

#[test]
fn a_replacement_under_a_retired_name_is_preserved() {
    // Goal: the earlier inventory cannot authorize removing a different file.
    // Method: substitute a new file under the old path between inspection and retirement.
    let fixture = Fixture::new();
    create_from(&fixture.inputs).unwrap();
    let contents = fixture.inputs.output.join("Contents");
    let path = contents.join("Helpers/recorder");
    write_executable(&path, b"old");
    let retired = super::inspect_output(&contents, true).unwrap();
    std::fs::rename(&path, fixture.root.join("moved")).unwrap();
    write_executable(&path, b"new");

    let result = super::retire(&retired);

    assert!(result.is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"new");
}

#[test]
fn packaged_check_rejects_a_corrupted_resource() {
    // Goal: the artifact's own validation catches an incomplete or stale resource copy.
    // Method: replace packaged artwork after assembly without changing the build inputs.
    let fixture = Fixture::new();
    create_from(&fixture.inputs).unwrap();
    let contents = fixture.inputs.output.join("Contents");
    std::fs::write(contents.join("Resources/schematic_rotor.png"), b"corrupt").unwrap();

    let result = validate_bundle(&contents.join("MacOS/flightdeck"), None);

    assert!(result.is_err());
}

#[test]
fn missing_collector_leaves_the_output_untouched() {
    // Goal: a missing helper cannot publish a bundle that fails after distribution.
    // Method: remove its isolated source before assembling and check the output boundary.
    let fixture = Fixture::new();
    std::fs::remove_file(fixture.root.join("collector")).unwrap();

    let result = create_from(&fixture.inputs);

    assert!(result.is_err());
    assert!(!fixture.inputs.output.exists());
}

#[test]
fn missing_recording_build_preserves_an_existing_bundle() {
    // Goal: failed preflight leaves the previous distributable artifact available.
    // Method: seed a prior bundle and remove the last required helper source.
    let fixture = Fixture::new();
    std::fs::create_dir(&fixture.inputs.output).unwrap();
    let previous = fixture.inputs.output.join("previous");
    std::fs::write(&previous, b"accepted bundle").unwrap();
    std::fs::remove_file(fixture.root.join("recording_build")).unwrap();

    let result = create_from(&fixture.inputs);

    assert!(result.is_err());
    assert_eq!(std::fs::read(previous).unwrap(), b"accepted bundle");
    assert!(!fixture.inputs.output.join("Contents").exists());
}

#[test]
fn nonexecutable_collector_cannot_be_packaged() {
    // Goal: a readable helper cannot pass packaging when the OS cannot execute it.
    // Method: remove every execution bit and inspect the output after preflight refusal.
    let fixture = Fixture::new();
    std::fs::set_permissions(
        fixture.root.join("collector"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();

    let result = create_from(&fixture.inputs);

    assert!(result.is_err());
    assert!(!fixture.inputs.output.exists());
}

#[test]
fn rebuilt_bundle_replaces_each_executable_with_a_new_file() {
    // Goal: rebuilding never rewrites an executable in place, since macOS kills a program
    // whose file changed under the signature it read when that file last ran.
    // Method: package twice and compare the file identity and bytes of each executable.
    let fixture = Fixture::new();
    create_from(&fixture.inputs).unwrap();
    let contents = fixture.inputs.output.join("Contents");
    let names = [
        "MacOS/flightdeck",
        "Helpers/collector",
        "Helpers/recording_build",
    ];
    let before = names.map(|name| std::fs::metadata(contents.join(name)).unwrap().ino());
    write_executable(&fixture.inputs.executable, b"rebuilt app");

    create_from(&fixture.inputs).unwrap();

    for (name, inode) in names.into_iter().zip(before) {
        assert_ne!(std::fs::metadata(contents.join(name)).unwrap().ino(), inode);
    }
    assert_eq!(
        std::fs::read(contents.join("MacOS/flightdeck")).unwrap(),
        b"rebuilt app"
    );
}

#[test]
fn a_bundle_other_than_the_release_s_carries_an_identifier_of_its_own() {
    // Goal: a bundle a contributor builds is never taken for the installed app, by Launch
    // Services, by defaults or by the app's launch agent.
    // Method: package a build bundle and read its identifier with plutil.
    let fixture = Fixture::new();

    create_from(&fixture.inputs).unwrap();

    let info = fixture.inputs.output.join("Contents/Info.plist");
    assert_eq!(identifier_of(&info), BUILD_IDENTIFIER);
}

#[test]
fn the_release_bundle_carries_the_repository_s_info_plist_as_it_is() {
    // Goal: the release ships exactly the Info.plist the repository holds.
    // Method: package a release bundle and compare its Info.plist's bytes.
    let mut fixture = Fixture::new();
    fixture.inputs.identity = Identity::Release;

    create_from(&fixture.inputs).unwrap();

    let info = fixture.inputs.output.join("Contents/Info.plist");
    assert_eq!(std::fs::read(info).unwrap(), INFO_PLIST);
}

#[test]
fn the_release_check_refuses_a_bundle_of_another_identity() {
    // Goal: no bundle but the release's passes the check a release runs.
    // Method: package a build bundle and check it for the release identity.
    let fixture = Fixture::new();
    create_from(&fixture.inputs).unwrap();
    let executable = fixture.inputs.output.join("Contents/MacOS/flightdeck");

    let result = validate_bundle(&executable, Some(Identity::Release));

    assert_eq!(
        result.unwrap_err().to_string(),
        "The bundle is dev.flightdeck.desktop.build, not dev.flightdeck.desktop"
    );
}

fn identifier_of(info: &std::path::Path) -> String {
    let output = std::process::Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
        .arg(info)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[cfg(feature = "automation")]
#[test]
fn a_build_that_takes_commands_carries_no_release_identity() {
    // Goal: the app a release ships takes no commands, since only whoever works on the app
    // drives it by command.
    // Method: ask a build with the automation feature for the release identity, and read its
    // refusal.
    let identity = super::create_release();

    assert_eq!(
        identity,
        Err("A build that takes commands packages no bundle under the release identity")
    );
}
