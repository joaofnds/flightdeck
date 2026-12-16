use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use collector::helpers::{BUNDLE_HELPERS, bundle_contents, helper_of};

pub fn create() -> Result<(), Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?;
    let arguments: Vec<_> = std::env::args().skip(1).take(4).collect();
    let arguments: Vec<_> = arguments.iter().map(String::as_str).collect();

    match arguments.as_slice() {
        ["--bundle", "--check"] => {
            validate_bundle(&executable, None)?;
            println!("Validated packaged Flightdeck and its helpers");
            return Ok(());
        }
        ["--bundle", "--check", "--release"] => {
            validate_bundle(&executable, Some(Identity::Release))?;
            println!("Validated packaged Flightdeck, its helpers and its release identity");
            return Ok(());
        }
        _ => {}
    }
    let identity = match arguments.as_slice() {
        ["--bundle"] => Identity::Build,
        ["--bundle", "--release"] => create_release()?,
        _ => return Err("Use --bundle [--release] or --bundle --check [--release]".into()),
    };

    let profile = executable.parent().ok_or("Executable has no directory")?;
    // A test build's bundle stays beside its own build, so packaging a release never replaces
    // the executable a test build's registered agent runs.
    let output = if cfg!(debug_assertions) {
        profile.join("Flightdeck.app")
    } else {
        profile
            .parent()
            .ok_or("Profile has no directory")?
            .join("Flightdeck.app")
    };
    let inputs = Inputs {
        executable,
        output,
        identity,
    };

    create_from(&inputs)?;
    println!("{}", inputs.output.display());

    Ok(())
}

/// The release identity, which only a release build that takes no commands carries, so no test
/// build is ever taken for the app users install, and that app answers no control socket.
fn create_release() -> Result<Identity, &'static str> {
    if cfg!(feature = "automation") {
        return Err("A build that takes commands packages no bundle under the release identity");
    }
    if cfg!(debug_assertions) {
        return Err("A test build packages no bundle under the release identity");
    }
    Ok(Identity::Release)
}

/// Who a bundle is to macOS: Launch Services routes an open to a running app of the same
/// identifier, defaults keep a domain per identifier, and the app's launch agent takes it as its
/// label. Only the bundle a release ships carries the release identity, so a bundle a contributor
/// builds never shadows the installed app nor takes over its agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Identity {
    /// The app users install, whose Info.plist is the repository's as it is.
    Release,
    /// Every other bundle, whose Info.plist names `BUILD_IDENTIFIER` in place of the release's.
    Build,
}

/// The identifier `desktop/Info.plist` gives, which is the release's.
pub const RELEASE_IDENTIFIER: &str = "dev.flightdeck.desktop";
pub const BUILD_IDENTIFIER: &str = "dev.flightdeck.desktop.build";
const INFO_PLIST: &[u8] = include_bytes!("../Info.plist");

impl Identity {
    fn identifier(self) -> &'static str {
        match self {
            Self::Release => RELEASE_IDENTIFIER,
            Self::Build => BUILD_IDENTIFIER,
        }
    }

    /// The Info.plist a bundle of this identity carries.
    fn info_plist(self) -> Vec<u8> {
        let entry = |identifier: &str| {
            format!("<key>CFBundleIdentifier</key><string>{identifier}</string>")
        };
        let Ok(text) = std::str::from_utf8(INFO_PLIST) else {
            unreachable!("desktop/Info.plist is UTF-8 text");
        };
        let release = entry(RELEASE_IDENTIFIER);
        assert_eq!(text.matches(&release).count(), 1);
        text.replacen(&release, &entry(self.identifier()), 1)
            .into_bytes()
    }

    /// The identity whose Info.plist `bytes` are, if any.
    fn of_info_plist(bytes: &[u8]) -> Option<Self> {
        [Self::Release, Self::Build]
            .into_iter()
            .find(|identity| identity.info_plist() == bytes)
    }
}

/// The app's executable, beside which the build put the helpers of its profile, and the bundle
/// to make of them.
struct Inputs {
    executable: PathBuf,
    output: PathBuf,
    identity: Identity,
}

/// The programs the packaged app starts, which the bundle carries in `Contents/Helpers`.
const HELPERS: [&str; 2] = ["collector", "recording_build"];

const RESOURCES: [(&str, &[u8]); 2] = [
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

    std::fs::create_dir_all(&inputs.output)?;
    inspect_path(&inputs.output, true)?;
    let bundle = std::fs::File::open(&inputs.output)?;
    build_with_lock(inputs, &bundle)
}

fn build_with_lock(inputs: &Inputs, bundle: &std::fs::File) -> io::Result<()> {
    bundle.try_lock()?;
    // A concurrent fork can keep the descriptor alive after either build outcome.
    let written = write_bundle(inputs);
    match (written, bundle.unlock()) {
        (Err(build), Err(unlock)) => Err(io::Error::new(
            build.kind(),
            format!("{build}. Releasing the bundle lock also failed with {unlock}"),
        )),
        (result, Ok(())) | (Ok(()), result) => result,
    }
}

fn write_bundle(inputs: &Inputs) -> io::Result<()> {
    let contents = inputs.output.join("Contents");
    let retired = inspect_output(&contents, true)?;
    let packaged = contents.join("MacOS/flightdeck");
    std::fs::create_dir_all(contents.join("MacOS"))?;
    std::fs::create_dir_all(contents.join("Resources"))?;
    create_from_executable(&inputs.executable, &packaged)?;
    for name in HELPERS {
        let helper = helper_of(&packaged, name)?;
        std::fs::create_dir_all(helper.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        create_from_executable(&helper_of(&inputs.executable, name)?, &helper)?;
    }
    std::fs::write(contents.join("Info.plist"), inputs.identity.info_plist())?;
    for (name, bytes) in RESOURCES {
        std::fs::write(contents.join(name), bytes)?;
    }
    retire(&retired)?;
    validate_bundle(&packaged, Some(inputs.identity)).map(|_identity| ())
}

/// Keep the old file open so a replacement cannot reuse its identity during the build.
struct Retired {
    path: PathBuf,
    file: std::fs::File,
}

fn retire(retired: &[Retired]) -> io::Result<()> {
    for old in retired {
        let before = old.file.metadata()?;
        let now = old.path.symlink_metadata()?;
        if (before.dev(), before.ino()) != (now.dev(), now.ino()) {
            return Err(unexpected_entry(&old.path));
        }
        std::fs::remove_file(&old.path)?;
    }
    Ok(())
}

fn inspect_path(path: &Path, directory: bool) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(metadata) if directory && metadata.is_dir() => Ok(()),
        Ok(metadata) if !directory && metadata.is_file() && metadata.nlink() == 1 => Ok(()),
        Ok(_) => Err(unexpected_entry(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Only a rebuild may replace a staged copy or retire the previous pipeline.
/// Check every destination before the first write.
fn inspect_output(contents: &Path, rebuilding: bool) -> io::Result<Vec<Retired>> {
    const RETIRED: [&str; 2] = ["recorder", "persister"];
    let helpers = contents.join(BUNDLE_HELPERS);
    let bundle = contents.parent().ok_or(io::ErrorKind::InvalidInput)?;
    inspect_path(bundle, true)?;
    inspect_path(contents, true)?;
    for directory in ["MacOS", "Resources", BUNDLE_HELPERS] {
        inspect_path(&contents.join(directory), true)?;
    }
    let staged = contents.join("MacOS/flightdeck.staged");
    inspect_path(&staged, false)?;
    if !rebuilding && staged.try_exists()? {
        return Err(unexpected_entry(&staged));
    }
    for file in ["MacOS/flightdeck", "Info.plist"] {
        inspect_path(&contents.join(file), false)?;
    }
    for (name, _) in RESOURCES {
        inspect_path(&contents.join(name), false)?;
    }

    let mut retired = Vec::new();
    if !helpers.try_exists()? {
        return Ok(retired);
    }
    let limit = 2 * HELPERS.len() + RETIRED.len();
    for (index, entry) in std::fs::read_dir(helpers)?.take(limit + 1).enumerate() {
        let entry = entry?;
        let name = entry.file_name();
        if index == limit || !entry.file_type()?.is_file() {
            return Err(unexpected_entry(&entry.path()));
        }
        let path = entry.path();
        inspect_path(&path, false)?;
        if HELPERS.iter().any(|expected| name == *expected) {
            continue;
        }
        if rebuilding
            && HELPERS
                .iter()
                .any(|expected| name == format!("{expected}.staged").as_str())
        {
            continue;
        }
        if !rebuilding || !RETIRED.iter().any(|previous| name == *previous) {
            return Err(unexpected_entry(&path));
        }
        validate_executable(&path)?;
        retired.push(Retired {
            file: std::fs::File::open(&path)?,
            path,
        });
    }
    Ok(retired)
}

fn unexpected_entry(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Unexpected bundle entry at {}", path.display()),
    )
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

/// Checks the bundle `executable` runs from, of the identity `required` names where it names
/// one, and gives its identity.
fn validate_bundle(executable: &Path, required: Option<Identity>) -> io::Result<Identity> {
    validate_name(executable)?;
    validate_executable(executable)?;
    let Some(contents) = bundle_contents(executable) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Bundle validation must run from Contents/MacOS/flightdeck",
        ));
    };

    inspect_output(contents, false)?;
    // The helpers are checked where the packaged app looks for them.
    for name in HELPERS {
        validate_executable(&helper_of(executable, name)?)?;
    }

    let info = contents.join("Info.plist");
    let Some(identity) = Identity::of_info_plist(&std::fs::read(&info)?) else {
        return Err(resource_error(&info));
    };
    if let Some(required) = required
        && required != identity
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "The bundle is {}, not {}",
                identity.identifier(),
                required.identifier()
            ),
        ));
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

    Ok(identity)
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
