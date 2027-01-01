//! What Launch Services lists of an app, as `lsappinfo list` writes it. macOS keeps the entry of
//! an app that exited for as long as a launchd job it loaded runs, and the Dock keeps its icon
//! with it, which no list of running apps shows.

use std::process::Command;

const LSAPPINFO: &str = "/usr/bin/lsappinfo";

/// One entry Launch Services keeps under an app's identifier.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Listed {
    pub pid: i32,
    /// Whether the app told macOS that its launch is over, until which its Dock icon bounces.
    pub ready: bool,
    /// Whether the process is gone and macOS keeps the entry for what it left running.
    pub exited: bool,
}

/// Every entry Launch Services keeps under `identifier`.
pub(super) fn listed(identifier: &str) -> Result<Vec<Listed>, String> {
    let output = Command::new(LSAPPINFO)
        .arg("list")
        .output()
        .map_err(|error| format!("{LSAPPINFO}: {error}"))?;
    if !output.status.success() {
        return Err(format!("{LSAPPINFO} list {}", output.status));
    }
    listed_of(&String::from_utf8_lossy(&output.stdout), identifier)
}

/// The entries of `identifier` in `listing`. An entry begins at a line with no indent, names
/// its identifier on one indented line and its process on a later one.
fn listed_of(listing: &str, identifier: &str) -> Result<Vec<Listed>, String> {
    let named = format!("bundleID=\"{identifier}\"");
    let mut listed = Vec::new();
    let mut wanted = false;
    for line in listing.lines() {
        let field = line.trim();
        if !line.starts_with(char::is_whitespace) {
            wanted = false;
        } else if field == named {
            wanted = true;
        } else if wanted && field.starts_with("pid = ") {
            listed.push(listed_of_process(field)?);
            wanted = false;
        }
    }
    Ok(listed)
}

/// The entry whose process the line `field` names, with the marks macOS puts on that line.
fn listed_of_process(field: &str) -> Result<Listed, String> {
    let mut words = field.split_whitespace().skip(2);
    let pid = words.next().and_then(|pid| pid.parse().ok());
    let pid = pid.ok_or_else(|| format!("lsappinfo names no process in {field:?}"))?;
    Ok(Listed {
        pid,
        ready: !field.contains("!signalled"),
        exited: field.contains("(exited-with-subordinates)"),
    })
}

#[cfg(test)]
#[path = "control_installed_listed_tests.rs"]
mod tests;
