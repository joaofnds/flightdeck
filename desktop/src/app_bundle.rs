//! The app's bundle: the label its identifier gives the app's log and gave an earlier release's
//! launchd job, and the executable it runs.

use std::path::{Path, PathBuf};

use core_foundation::base::CFType;
use core_foundation::bundle::CFBundle;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;

use crate::launchd::Label;

/// The bundle the running app is, where it runs from one.
#[derive(Debug)]
pub struct Bundle {
    pub label: Label,
    pub executable: PathBuf,
}

impl Bundle {
    /// The bundle's folder, which Launch Services opens, or `None` where the executable lies in
    /// none, as one a test names may.
    pub fn folder(&self) -> Option<&Path> {
        collector::helpers::bundle_contents(&self.executable).and_then(Path::parent)
    }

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
            label: Label::parse(&identifier)?,
            executable,
        }))
    }
}

fn main_text(info: &CFDictionary<CFString, CFType>, key: &'static str) -> Option<String> {
    let value = info.find(CFString::from_static_string(key))?;
    value.downcast::<CFString>().map(|text| text.to_string())
}
