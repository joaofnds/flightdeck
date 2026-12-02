use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use collector::helpers::{bundle_contents, helper_of};

pub fn create() -> Result<(), Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?;
    let arguments: Vec<_> = std::env::args().skip(1).take(3).collect();

    if arguments == ["--bundle", "--check"] {
        validate_bundle(&executable)?;
        println!("Validated packaged Flightdeck and its helpers");
        return Ok(());
    }

    if arguments != ["--bundle"] {
        return Err("Use --bundle or --bundle --check".into());
    }

    let output = executable
        .parent()
        .ok_or("Executable has no directory")?
        .parent()
        .ok_or("Profile has no directory")?
        .join("Flightdeck.app");
    let inputs = Inputs { executable, output };

    create_from(&inputs)?;
    println!("{}", inputs.output.display());

    Ok(())
}

/// The app's executable, beside which the build put the helpers of its profile, and the bundle
/// to make of them.
struct Inputs {
    executable: PathBuf,
    output: PathBuf,
}

/// The programs the packaged app starts, which the bundle carries in `Contents/Helpers`.
const HELPERS: [&str; 3] = ["collector", "persister", "recorder"];

const RESOURCES: [(&str, &[u8]); 3] = [
    ("Info.plist", include_bytes!("../Info.plist")),
    (
        "Resources/schematic_chassis.png",
        include_bytes!("../resources/schematic_chassis.png"),
    ),
    (
        "Resources/schematic_rotor.png",
        include_bytes!("../resources/schematic_rotor.png"),
    ),
];

fn create_from(inputs: &Inputs) -> io::Result<()> {
    validate_name(&inputs.executable)?;
    validate_executable(&inputs.executable)?;
    for name in HELPERS {
        validate_executable(&helper_of(&inputs.executable, name)?)?;
    }

    let contents = inputs.output.join("Contents");
    let packaged = contents.join("MacOS/flightdeck");
    std::fs::create_dir_all(contents.join("MacOS"))?;
    std::fs::create_dir_all(contents.join("Resources"))?;
    create_from_executable(&inputs.executable, &packaged)?;
    for name in HELPERS {
        let helper = helper_of(&packaged, name)?;
        std::fs::create_dir_all(helper.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        create_from_executable(&helper_of(&inputs.executable, name)?, &helper)?;
    }
    for (name, bytes) in RESOURCES {
        std::fs::write(contents.join(name), bytes)?;
    }
    validate_bundle(&packaged)
}

/// Copies an executable beside its place and renames it over the old one. macOS kills a
/// program whose file was rewritten after a run of it, so a copy in place would fail the
/// packaged check whenever the bundle ran before, or still runs.
fn create_from_executable(source: &Path, target: &Path) -> io::Result<()> {
    let mut staged = target.as_os_str().to_owned();
    staged.push(".staged");
    std::fs::copy(source, &staged)?;
    std::fs::rename(&staged, target)
}

fn validate_bundle(executable: &Path) -> io::Result<()> {
    validate_name(executable)?;
    validate_executable(executable)?;
    let Some(contents) = bundle_contents(executable) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Bundle validation must run from Contents/MacOS/flightdeck",
        ));
    };

    // The helpers are checked where the packaged app looks for them.
    for name in HELPERS {
        validate_executable(&helper_of(executable, name)?)?;
    }

    for (name, expected) in RESOURCES {
        let path = contents.join(name);
        if std::fs::metadata(&path)?.len()
            != u64::try_from(expected.len()).map_err(io::Error::other)?
        {
            return Err(resource_error(&path));
        }

        if std::fs::read(&path)? != expected {
            return Err(resource_error(&path));
        }
    }

    Ok(())
}

fn validate_name(path: &Path) -> io::Result<()> {
    if path.file_name() != Some(std::ffi::OsStr::new("flightdeck")) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Bundle input must be the flightdeck application executable",
        ));
    }

    Ok(())
}

fn validate_executable(path: &Path) -> io::Result<()> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Required executable is not a regular file: {}",
                path.display()
            ),
        ));
    }

    if metadata.permissions().mode() & 0o111 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("Required file is not executable: {}", path.display()),
        ));
    }

    Ok(())
}

fn resource_error(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "Packaged resource differs from this build: {}",
            path.display()
        ),
    )
}

#[cfg(test)]
#[path = "bundle_tests.rs"]
mod tests;
