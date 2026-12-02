//! The app as a launch agent: launchd starts it at login and again after a crash, and the app
//! keeps collection running. Any launch of the user's own window from the bundle registers the
//! agent and hands over to it, so every running app is launchd's. See "Running from login as a
//! launch agent" in docs/architecture.md.

use std::ffi::CStr;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[path = "agent_bundle.rs"]
pub mod bundle;
#[path = "agent_handover.rs"]
pub mod handover;
#[path = "agent_launchctl.rs"]
pub mod launchctl;
#[path = "agent_termination.rs"]
pub mod termination;

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;

/// The longest plist the app reads back to compare with the one it would write. Its own is
/// under 2 KiB with a recording path at `PATH_MAX`, so a longer file is another's and is
/// replaced.
const PLIST_BYTES_MAX: u64 = 64 * 1024;

/// The most bytes the user's account record takes, past which it is refused. macOS's own
/// `sysconf(_SC_GETPW_R_SIZE_MAX)` answers 4,096.
const ACCOUNT_BYTES_MAX: usize = 16 * 1024;

/// What a launch asks of the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `--agent`: run as the agent launchd started.
    Run,
    /// `--agent-register`: make the app an agent and exit.
    Register,
    /// `--agent-unregister`: undo the agent and exit.
    Unregister,
}

/// How a launch runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// As before there was an agent: a launch from outside a bundle, or of a window that is not
    /// the user's own, such as one under the control socket or a timed one.
    InPlace,
    /// As the agent, with no window until the user asks for it.
    Agent,
    Register,
    Unregister,
    /// Register the agent, ask it to show its window and exit.
    HandOver,
}

impl Launch {
    /// The launch `mode` asks for, of a window that is the user's own where `personal`, from the
    /// app's bundle where `bundled`.
    pub fn of(mode: Option<Mode>, personal: bool, bundled: bool) -> Self {
        match mode {
            Some(Mode::Run) => Self::Agent,
            Some(Mode::Register) => Self::Register,
            Some(Mode::Unregister) => Self::Unregister,
            None => {
                if personal && bundled {
                    Self::HandOver
                } else {
                    Self::InPlace
                }
            }
        }
    }
}

/// launchd's jobs in the user's graphical session, as `launchctl` reaches them.
pub trait Launchd {
    /// Whether launchd holds a job of `label`, running or not.
    fn holds(&self, label: &str) -> io::Result<bool>;
    /// Loads the plist at `plist`, whose `RunAtLoad` starts it.
    fn bootstrap(&mut self, plist: &Path) -> io::Result<()>;
    /// Stops the job of `label` and unloads it, returning once launchd no longer holds it.
    fn bootout(&mut self, label: &str) -> io::Result<()>;
    /// Starts the job of `label` where it is not running, and leaves a running one alone.
    fn kickstart(&mut self, label: &str) -> io::Result<()>;
}

/// The agent launchd keeps: its label, the program it runs and the environment it runs in.
#[derive(Debug)]
pub struct Agent {
    label: String,
    program: Vec<String>,
    environment: Vec<(String, String)>,
}

impl Agent {
    /// The agent labeled `label`, the bundle's identifier, that runs `executable` with
    /// `--agent` on the recording `recording` names, if any, and with `environment`, the bundle's
    /// `LSEnvironment`. A plist holds text, so a path that is not UTF-8 is refused.
    pub fn new(
        label: &str,
        executable: &Path,
        recording: Option<&Path>,
        environment: Vec<(String, String)>,
    ) -> Result<Self, String> {
        let valid = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-';
        if label.is_empty() || !label.bytes().all(valid) {
            return Err(format!(
                "{label:?} is no bundle identifier to label an agent with"
            ));
        }
        let text = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{} is not UTF-8 text", path.display()))
        };
        let mut program = vec![text(executable)?, "--agent".to_owned()];
        if let Some(recording) = recording {
            program.extend([
                "--recording".to_owned(),
                text(recording)?,
                "--start-collector".to_owned(),
            ]);
        }
        Ok(Self {
            label: label.to_owned(),
            program,
            environment,
        })
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// The agent's plist in `directory`, which launchd reads at login from the user's
    /// `~/Library/LaunchAgents`.
    pub fn plist_path(&self, directory: &Path) -> PathBuf {
        plist_path(&self.label, directory)
    }

    /// The plist launchd runs the agent from. It restarts the agent after any exit but a clean
    /// one, so a Quit stays a Quit, and loads it only in the user's graphical session.
    pub fn plist(&self) -> String {
        let mut plist = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n\t<key>Label</key>\n",
        );
        plist_string(&mut plist, 1, &self.label);
        plist.push_str("\t<key>ProgramArguments</key>\n\t<array>\n");
        for argument in &self.program {
            plist_string(&mut plist, 2, argument);
        }
        plist.push_str("\t</array>\n");
        if !self.environment.is_empty() {
            plist.push_str("\t<key>EnvironmentVariables</key>\n\t<dict>\n");
            for (name, value) in &self.environment {
                plist.push_str("\t\t<key>");
                plist_escaped(&mut plist, name);
                plist.push_str("</key>\n");
                plist_string(&mut plist, 2, value);
            }
            plist.push_str("\t</dict>\n");
        }
        plist.push_str(
            "\t<key>RunAtLoad</key>\n\t<true/>\n\
             \t<key>KeepAlive</key>\n\t<dict>\n\
             \t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>\n\
             \t<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>\n\
             \t<key>ProcessType</key>\n\t<string>Interactive</string>\n\
             </dict>\n</plist>\n",
        );
        plist
    }
}

fn plist_path(label: &str, directory: &Path) -> PathBuf {
    directory.join(format!("{label}.plist"))
}

/// Appends `text` as a plist string indented by `depth` tabs.
fn plist_string(plist: &mut String, depth: usize, text: &str) {
    for _tab in 0..depth {
        plist.push('\t');
    }
    plist.push_str("<string>");
    plist_escaped(plist, text);
    plist.push_str("</string>\n");
}

/// Appends `text` with the characters XML gives a meaning written as entities.
fn plist_escaped(plist: &mut String, text: &str) {
    for character in text.chars() {
        match character {
            '&' => plist.push_str("&amp;"),
            '<' => plist.push_str("&lt;"),
            '>' => plist.push_str("&gt;"),
            '"' => plist.push_str("&quot;"),
            _ => plist.push(character),
        }
    }
}

/// Makes `agent` the one launchd keeps, from its plist in `directory`, and starts it. The
/// plist is written only where its text differs, and launchd reads a plist only at bootstrap,
/// so a changed plist reloads the job, and an unchanged one is started where it is not running.
pub fn register(agent: &Agent, directory: &Path, launchd: &mut impl Launchd) -> io::Result<()> {
    let path = agent.plist_path(directory);
    let changed = register_write(&path, &agent.plist())?;
    if !launchd.holds(&agent.label)? {
        return launchd.bootstrap(&path);
    }
    if changed {
        launchd.bootout(&agent.label)?;
        return launchd.bootstrap(&path);
    }
    launchd.kickstart(&agent.label)
}

/// Writes `text` at `path` where the file there holds other text, through a file beside it
/// renamed over it, so launchd never reads half a plist. Returns whether it wrote.
fn register_write(path: &Path, text: &str) -> io::Result<bool> {
    match std::fs::File::open(path) {
        Ok(file) => {
            let mut held = String::new();
            match file.take(PLIST_BYTES_MAX).read_to_string(&mut held) {
                Ok(_length) => {
                    if held == text {
                        return Ok(false);
                    }
                }
                // Bytes that are no text are no plist of the app's, so it writes its own.
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
                Err(error) => return Err(error),
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let Some(directory) = path.parent() else {
        unreachable!("a plist path is a file in the agents' directory");
    };
    std::fs::create_dir_all(directory)?;
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".new");
    let temporary = PathBuf::from(temporary);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&temporary)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)?;
    Ok(true)
}

/// Stops and unloads the agent labeled `label` and deletes its plist from `directory`, where
/// either is there, so an uninstall leaves nothing to start at login.
pub fn unregister(label: &str, directory: &Path, launchd: &mut impl Launchd) -> io::Result<()> {
    if launchd.holds(label)? {
        launchd.bootout(label)?;
    }
    match std::fs::remove_file(plist_path(label, directory)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The home folder of the user this process runs as, from the account record, which is where
/// launchd reads the user's agents whatever `HOME` says.
pub fn account_home() -> Result<PathBuf, String> {
    let mut buffer = vec![0_u8; ACCOUNT_BYTES_MAX];
    // SAFETY: getpwuid_r writes the record into `entry` and its strings into `buffer`, both
    // whole, and `found` points at `entry` or is null.
    let (status, found, entry) = unsafe {
        let mut entry: libc::passwd = std::mem::zeroed();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        let status = libc::getpwuid_r(
            libc::getuid(),
            &raw mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &raw mut found,
        );
        (status, found, entry)
    };
    if status != 0 {
        return Err(format!(
            "Flightdeck cannot read the user's account: {}",
            io::Error::from_raw_os_error(status)
        ));
    }
    if found.is_null() || entry.pw_dir.is_null() {
        return Err("Flightdeck finds no account for the user it runs as".to_owned());
    }
    // SAFETY: a found record's home is a C string in `buffer`, which lives across the copy.
    let home = unsafe { CStr::from_ptr(entry.pw_dir) };
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(home.to_bytes())))
}
