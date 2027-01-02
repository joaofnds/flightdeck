//! What the app does with launchd. The app is the process macOS starts, and no launchd job keeps
//! it running. An earlier release kept its app running as one, so a start removes what that
//! release left, and a Settings trial still measures the app as a job of its own. See "Running as
//! the app macOS opens" in docs/architecture.md.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(any(test, feature = "automation"))]
#[path = "launchd_job.rs"]
pub mod job;
#[path = "launchd_launchctl.rs"]
pub mod launchctl;

#[cfg(test)]
#[path = "launchd_tests.rs"]
pub mod tests;

/// A label launchd knows a job by, which is a bundle's identifier: letters, digits, dots and
/// hyphens, in parts no dot leaves empty, so it is also a file name and part of a launchd
/// target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label(String);

impl Label {
    pub fn parse(text: &str) -> Result<Self, String> {
        let valid = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        let parts_valid = text
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(valid));
        if !parts_valid {
            return Err(format!(
                "{text:?} is no bundle identifier to label a job with"
            ));
        }
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// launchd's jobs in the user's graphical session, as `launchctl` reaches them.
pub trait Launchd {
    /// Whether launchd holds a job of `label`, running or not.
    fn holds(&self, label: &Label) -> io::Result<bool>;
    /// Loads the plist at `plist`, whose `RunAtLoad` starts it. Fails where launchd holds a job
    /// of its label already.
    #[cfg(any(test, feature = "automation"))]
    fn bootstrap(&mut self, plist: &Path) -> io::Result<()>;
    /// Stops the job of `label` and unloads it, returning once launchd no longer holds it.
    fn bootout(&mut self, label: &Label) -> io::Result<()>;
    /// Starts the job of `label` where it is not running, and leaves a running one alone.
    #[cfg(any(test, feature = "automation"))]
    fn kickstart(&mut self, label: &Label) -> io::Result<()>;
}

/// Where the plist of the job `label` names is kept in `directory`.
fn plist_path(label: &Label, directory: &Path) -> PathBuf {
    directory.join(format!("{}.plist", label.as_str()))
}

/// Stops and unloads the job labeled `label` and deletes its plist from `directory`, where
/// either is there, so nothing is left for launchd to start.
pub fn unregister(label: &Label, directory: &Path, launchd: &mut impl Launchd) -> io::Result<()> {
    if launchd.holds(label)? {
        launchd.bootout(label)?;
    }
    plist_remove(label, directory)?;
    Ok(())
}

/// Removes what an earlier release left for launchd, which kept its app running as a job of
/// `label`: the job, its plist in `plists`, and the plist a release before that left in
/// `login_agents`, where launchd loads one at every login. The login plist goes first, so a job
/// launchd will not unload fails the removal and still never starts the app at a login. Where
/// both stay, the error says both.
pub fn earlier_remove(
    label: &Label,
    plists: &Path,
    login_agents: &Path,
    launchd: &mut impl Launchd,
) -> io::Result<()> {
    let login_removed = login_plist_remove(label, login_agents);
    let unloaded = unregister(label, plists, launchd);
    match (login_removed, unloaded) {
        (Ok(_), unloaded) => unloaded,
        (Err(login), Ok(())) => Err(io::Error::other(format!(
            "the plist that starts the app at every login stays: {login}"
        ))),
        (Err(login), Err(job)) => Err(io::Error::other(format!(
            "{job}, and the plist that starts the app at every login stays: {login}"
        ))),
    }
}

/// Deletes the plist an early release left for `label` in `login_agents`, where launchd loads it
/// at every login, and says whether one was there.
pub fn login_plist_remove(label: &Label, login_agents: &Path) -> io::Result<bool> {
    plist_remove(label, login_agents)
}

/// Deletes the plist of `label` from `directory`, and says whether it was there.
fn plist_remove(label: &Label, directory: &Path) -> io::Result<bool> {
    match std::fs::remove_file(plist_path(label, directory)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
