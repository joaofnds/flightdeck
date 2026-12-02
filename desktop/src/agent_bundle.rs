//! The app's bundle as the agent needs it: the label its identifier gives the agent, whether it
//! is the release's, the executable launchd runs and the environment the bundle declares for its
//! launches.

use std::path::PathBuf;

use core_foundation::base::{CFType, TCFType};
use core_foundation::bundle::CFBundle;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;

use super::Label;

/// The bundle the running app is, where it runs from one.
#[derive(Debug)]
pub struct Bundle {
    pub label: Label,
    /// Whether this is the bundle a release ships, the app users install.
    pub release: bool,
    pub executable: PathBuf,
    /// The bundle's `LSEnvironment`, which Launch Services sets for every launch it makes and
    /// launchd sets for none, so the agent's plist carries it.
    pub environment: Vec<(String, String)>,
}

impl Bundle {
    /// The bundle of the running app, or `None` where the app runs from outside a bundle, as a
    /// build does, or from a bundle with no identifier.
    pub fn main() -> Result<Option<Self>, String> {
        let executable = std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .map_err(|error| format!("Flightdeck cannot name its own executable: {error}"))?;
        if collector::helpers::bundle_contents(&executable).is_none() {
            return Ok(None);
        }
        let info = CFBundle::main_bundle().info_dictionary();
        let Some(identifier) = main_text(&info, "CFBundleIdentifier") else {
            return Ok(None);
        };
        Ok(Some(Self {
            release: identifier == crate::bundle::RELEASE_IDENTIFIER,
            label: Label::parse(&identifier)?,
            executable,
            environment: main_environment(&info)?,
        }))
    }
}

fn main_text(info: &CFDictionary<CFString, CFType>, key: &'static str) -> Option<String> {
    let value = info.find(CFString::from_static_string(key))?;
    value.downcast::<CFString>().map(|text| text.to_string())
}

/// The bundle's `LSEnvironment`, each name with its value, which Launch Services requires to be
/// text, sorted, so the plist's text depends on what the bundle declares and never on the order
/// a dictionary happens to give, and an unchanged bundle never reloads its agent.
fn main_environment(
    info: &CFDictionary<CFString, CFType>,
) -> Result<Vec<(String, String)>, String> {
    let Some(value) = info.find(CFString::from_static_string("LSEnvironment")) else {
        return Ok(Vec::new());
    };
    let environment = value
        .downcast::<CFDictionary>()
        .ok_or("The bundle's LSEnvironment is no dictionary")?;
    main_environment_pairs(&environment)
}

pub(super) fn main_environment_pairs(
    environment: &CFDictionary,
) -> Result<Vec<(String, String)>, String> {
    let (names, values) = environment.get_keys_and_values();
    let mut pairs = Vec::with_capacity(names.len());
    for (name, value) in names.into_iter().zip(values) {
        // SAFETY: the dictionary holds both, and keeps them while `environment` lives, which
        // the get rule's retain outlives.
        let (name, value) = unsafe {
            (
                CFType::wrap_under_get_rule(name),
                CFType::wrap_under_get_rule(value),
            )
        };
        let (Some(name), Some(value)) = (name.downcast::<CFString>(), value.downcast::<CFString>())
        else {
            return Err("The bundle's LSEnvironment holds a name or value that is no text".into());
        };
        pairs.push((name.to_string(), value.to_string()));
    }
    pairs.sort();
    Ok(pairs)
}
