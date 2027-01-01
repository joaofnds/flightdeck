//! The app as a launch agent: launchd starts it when the user opens the app and again after a
//! crash, never at login, and the app keeps collection running. See "Running as a launch agent"
//! in docs/architecture.md.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[path = "agent_alert.rs"]
pub mod alert;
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

use alert::Alerting;
use bundle::Bundle;
use handover::{Asking, Reply};

/// The longest plist the app reads back to compare with the one it would write. Its own is
/// under 3 KiB with every path at `PATH_MAX`, so a longer file is another's and is replaced.
const PLIST_BYTES_MAX: u64 = 64 * 1024;

/// What a launch asks of the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// `--agent`: run as the agent launchd started.
    Run,
    /// `--agent-register`: make the app an agent and exit.
    Register,
    /// `--agent-unregister`: undo the agent and exit.
    Unregister,
}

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
                "{text:?} is no bundle identifier to label an agent with"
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
    fn bootstrap(&mut self, plist: &Path) -> io::Result<()>;
    /// Stops the job of `label` and unloads it, returning once launchd no longer holds it.
    fn bootout(&mut self, label: &Label) -> io::Result<()>;
    /// Starts the job of `label` where it is not running, and leaves a running one alone.
    fn kickstart(&mut self, label: &Label) -> io::Result<()>;
}

/// What an agent registered on request runs on in place of the user's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    /// The files it records into.
    pub files: PathBuf,
    /// The socket an automation build's agent takes commands on.
    pub control: Option<PathBuf>,
}

/// The agent launchd keeps: its label, the program it runs, the environment it runs in and the
/// log its output goes to.
#[derive(Debug)]
pub struct Agent {
    label: Label,
    program: Vec<String>,
    environment: Vec<(String, String)>,
    log: String,
}

impl Agent {
    /// The agent of `bundle`, which runs its executable with `--agent` on what `observed` names,
    /// if anything, and with the bundle's `LSEnvironment`, writing its output to
    /// `<label>.log` in `logs`. A plist holds text that XML can carry, and launchd starts the
    /// agent in `/`, so a path that is not absolute, or holds what is not text or is a control
    /// character, is refused.
    pub fn new(bundle: &Bundle, observed: Option<&Observed>, logs: &Path) -> Result<Self, String> {
        let mut arguments = vec!["--agent".to_owned()];
        if let Some(Observed { files, control }) = observed {
            arguments.extend(["--files".to_owned(), plist_text_of_path(files)?]);
            if let Some(control) = control {
                arguments.extend(["--control".to_owned(), plist_text_of_path(control)?]);
            }
        }
        Self::running(bundle, arguments, logs)
    }

    /// The job that runs the executable of `bundle` with `arguments`, and in all else as `new`'s
    /// agent runs.
    pub fn running(bundle: &Bundle, arguments: Vec<String>, logs: &Path) -> Result<Self, String> {
        let mut program = vec![plist_text_of_path(&bundle.executable)?];
        for argument in arguments {
            plist_text(&argument)?;
            program.push(argument);
        }
        for (name, value) in &bundle.environment {
            plist_text(name)?;
            plist_text(value)?;
        }
        let log = logs.join(format!("{}.log", bundle.label.as_str()));
        Ok(Self {
            label: bundle.label.clone(),
            program,
            environment: bundle.environment.clone(),
            log: plist_text_of_path(&log)?,
        })
    }

    /// The plist launchd runs the agent from. It restarts the agent after any exit but a clean
    /// one, so a Quit stays a Quit, and loads it only in the user's graphical session. A job's
    /// end makes launchd kill what is left of its process group, which would cut short a helper
    /// still sealing what it holds, so the agent ends its helpers itself.
    pub fn plist(&self) -> String {
        let mut plist = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n\t<key>Label</key>\n",
        );
        plist_string(&mut plist, 1, self.label.as_str());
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
        for key in ["StandardOutPath", "StandardErrorPath"] {
            plist.push_str("\t<key>");
            plist.push_str(key);
            plist.push_str("</key>\n");
            plist_string(&mut plist, 1, &self.log);
        }
        plist.push_str(
            "\t<key>RunAtLoad</key>\n\t<true/>\n\
             \t<key>KeepAlive</key>\n\t<dict>\n\
             \t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>\n\
             \t<key>AbandonProcessGroup</key>\n\t<true/>\n\
             \t<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>\n\
             \t<key>ProcessType</key>\n\t<string>Interactive</string>\n\
             </dict>\n</plist>\n",
        );
        plist
    }
}

/// `path` as plist text, where it is absolute and its text is.
fn plist_text_of_path(path: &Path) -> Result<String, String> {
    if !path.is_absolute() {
        return Err(format!("{} is no absolute path", path.display()));
    }
    let text = path
        .to_str()
        .ok_or_else(|| format!("{} is not UTF-8 text", path.display()))?;
    plist_text(text)?;
    Ok(text.to_owned())
}

/// Refuses `text` where it holds a control character, which XML 1.0 forbids or rewrites, as it
/// turns a carriage return into a line feed.
fn plist_text(text: &str) -> Result<(), String> {
    if text.chars().any(char::is_control) {
        return Err(format!(
            "{text:?} holds a control character, which a plist cannot carry"
        ));
    }
    Ok(())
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

fn plist_path(label: &Label, directory: &Path) -> PathBuf {
    directory.join(format!("{}.plist", label.as_str()))
}

/// Makes `agent` the one launchd keeps, from its plist in `directory`, and starts it.
///
/// launchd reads a plist only at bootstrap, so the plist on disk is what launchd runs only
/// while the file never changes under a loaded job. The file is therefore written only while
/// launchd holds no job of the label: a job whose plist differs is booted out first. A bootout
/// that fails leaves the old plist, so the next registration sees the difference again, and a
/// failure after the bootout leaves no job, which the next registration bootstraps. From any
/// interruption, the next registration ends with launchd running `agent`.
pub fn register(agent: &Agent, directory: &Path, launchd: &mut impl Launchd) -> io::Result<()> {
    let path = plist_path(&agent.label, directory);
    let wanted = agent.plist();
    let held = launchd.holds(&agent.label)?;
    let written = register_read(&path)?;
    let current = written.as_deref() == Some(wanted.as_str());
    if held && current {
        return launchd.kickstart(&agent.label);
    }
    if held {
        launchd.bootout(&agent.label)?;
    }
    if !current {
        register_write(&path, &wanted)?;
    }
    match launchd.bootstrap(&path) {
        Ok(()) => Ok(()),
        // A registration that ran beside this one loaded the same plist first.
        Err(_) if launchd.holds(&agent.label)? && register_read(&path)? == Some(wanted) => Ok(()),
        Err(error) => Err(error),
    }
}

/// The text of the plist at `path`, or `None` where there is none, or what is there is no plist
/// of the app's: no text, or longer than any it writes.
fn register_read(path: &Path) -> io::Result<Option<String>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(PLIST_BYTES_MAX + 1).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).map_err(io::Error::other)? > PLIST_BYTES_MAX {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}

/// Writes `text` at `path` through a file of this process's own beside it, created anew and
/// never through a link, renamed over it and kept with a sync of the directory, so launchd never
/// reads half a plist and a registration beside this one never writes into this one's file.
fn register_write(path: &Path, text: &str) -> io::Result<()> {
    let Some(directory) = path.parent() else {
        unreachable!("a plist path is a file in the agents' directory");
    };
    std::fs::create_dir_all(directory)?;
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.new", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let written =
        register_write_file(&temporary, text).and_then(|()| std::fs::rename(&temporary, path));
    if let Err(error) = written {
        if let Err(removal) = std::fs::remove_file(&temporary)
            && removal.kind() != io::ErrorKind::NotFound
        {
            eprintln!(
                "Flightdeck could not remove {}: {removal}",
                temporary.display()
            );
        }
        return Err(error);
    }
    std::fs::File::open(directory)?.sync_all()
}

fn register_write_file(path: &Path, text: &str) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .mode(0o644)
        .open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Stops and unloads the agent labeled `label` and deletes its plist from `directory`, where
/// either is there, so an uninstall leaves nothing for launchd to start.
pub fn unregister(label: &Label, directory: &Path, launchd: &mut impl Launchd) -> io::Result<()> {
    if launchd.holds(label)? {
        launchd.bootout(label)?;
    }
    plist_remove(label, directory)
}

/// Deletes the plist of `label` from `directory`, where it is there.
fn plist_remove(label: &Label, directory: &Path) -> io::Result<()> {
    match std::fs::remove_file(plist_path(label, directory)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// How a launch runs, decided from what it asks of the agent, whether it asked for anything
/// else at all, and the bundle it runs from.
#[derive(Debug)]
pub enum Launch {
    /// As before there was an agent: a launch from outside a bundle, or one that asked for
    /// something other than the user's own window, such as files, a page or a timed run.
    InPlace,
    /// As the agent launchd started, with no window until the user asks for it.
    Agent(Label),
    /// What a launch does with the agent before it exits or runs in place.
    Act(Act),
}

/// What a launch does with the agent of its bundle.
#[derive(Debug)]
pub enum Act {
    /// Registers the agent, on what the launch named in place of the user's own, if anything.
    Register(Bundle, Option<Observed>),
    /// Undoes the agent.
    Unregister(Bundle),
    /// Brings up the agent and asks it to show its window.
    HandOver(Bundle),
}

impl Launch {
    /// The launch `request` asks for, of a launch that named no argument where `bare`, with
    /// `observed` what it named in place of the user's own, from `bundle` where the app runs from
    /// one.
    pub fn of(
        request: Option<Request>,
        bare: bool,
        observed: Option<Observed>,
        bundle: Option<Bundle>,
    ) -> Result<Self, String> {
        let Some(request) = request else {
            return Ok(match bundle {
                Some(bundle) if bare => Self::Act(Act::HandOver(bundle)),
                _ => Self::InPlace,
            });
        };
        let Some(bundle) = bundle else {
            return Err("Flightdeck's agent runs only from the app's bundle".to_owned());
        };
        Ok(match request {
            Request::Run => Self::Agent(bundle.label),
            Request::Register => Self::Act(Act::Register(bundle, observed)),
            Request::Unregister => Self::Act(Act::Unregister(bundle)),
        })
    }
}

/// What this process runs once a launch acted on the agent.
#[derive(Debug, PartialEq, Eq)]
pub enum Run {
    /// Nothing more: the launch registered, undid or handed over to the agent.
    Nothing,
    /// The window, in this process.
    InPlace,
}

/// Where a launch reaches the agent: launchd, the directory the agent's plist is kept in, the
/// one launchd loads the user's agents from at login, the logs, the handover and the alerts.
pub struct Reach<'reach, L, A, F> {
    pub launchd: &'reach mut L,
    pub agents: &'reach Path,
    pub login_agents: &'reach Path,
    pub logs: &'reach Path,
    /// Starts asking the agent of a label to show its window.
    pub asking: F,
    pub alerting: &'reach mut A,
}

/// Carries out `act` through `reach`. launchd loads every plist in the login folder at each
/// login, so each act first deletes the one an earlier release left there, and a Quit or a
/// restart leaves the agent stopped until the user opens the app. An open that cannot delete it
/// says why and goes on, so the user still gets a window.
pub fn act<L, A, K, F>(act: Act, reach: Reach<'_, L, A, F>) -> Result<Run, String>
where
    L: Launchd,
    A: Alerting,
    K: Asking,
    F: FnOnce(&Label) -> K,
{
    match act {
        Act::Register(bundle, observed) => {
            plist_remove(&bundle.label, reach.login_agents).map_err(|error| error.to_string())?;
            let agent = Agent::new(&bundle, observed.as_ref(), reach.logs)?;
            register(&agent, reach.agents, reach.launchd).map_err(|error| error.to_string())?;
            Ok(Run::Nothing)
        }
        Act::Unregister(bundle) => {
            plist_remove(&bundle.label, reach.login_agents).map_err(|error| error.to_string())?;
            unregister(&bundle.label, reach.agents, reach.launchd)
                .map_err(|error| error.to_string())?;
            Ok(Run::Nothing)
        }
        Act::HandOver(bundle) => {
            if let Err(error) = plist_remove(&bundle.label, reach.login_agents) {
                eprintln!(
                    "Flightdeck could not delete its plist from {}, so launchd starts it at \
                     login: {error}",
                    reach.login_agents.display()
                );
            }
            act_hand_over(&bundle, reach)
        }
    }
}

/// Brings up the agent of `bundle` and asks it to show its window. The release's agent is
/// registered at any open, so a first open after a drag install makes the app an agent with no
/// installer. Another bundle's is only started where it was registered on request, so opening a
/// build never leaves a job nobody asked for. Where the agent cannot be brought up, the
/// launch runs in place with the reason on standard error, so the user still gets a window.
fn act_hand_over<L, A, K, F>(bundle: &Bundle, reach: Reach<'_, L, A, F>) -> Result<Run, String>
where
    L: Launchd,
    A: Alerting,
    K: Asking,
    F: FnOnce(&Label) -> K,
{
    let label = &bundle.label;
    let mut asking = (reach.asking)(label);
    let brought_up = if bundle.release {
        Agent::new(bundle, None, reach.logs).and_then(|agent| {
            register(&agent, reach.agents, reach.launchd)
                .map(|()| true)
                .map_err(|error| error.to_string())
        })
    } else {
        match reach.launchd.holds(label) {
            Ok(true) => reach.launchd.kickstart(label).map(|()| true),
            Ok(false) => Ok(false),
            Err(error) => Err(error),
        }
        .map_err(|error| error.to_string())
    };
    match brought_up {
        Ok(true) => {}
        Ok(false) => return Ok(Run::InPlace),
        Err(error) => {
            eprintln!(
                "Flightdeck runs without its agent {}: {error}",
                label.as_str()
            );
            return Ok(Run::InPlace);
        }
    }
    match handover::hand_over(&mut asking) {
        Some(Reply::Shown) => Ok(Run::Nothing),
        // The agent showed the user why itself.
        Some(Reply::Failed) => Err(format!(
            "Flightdeck's agent {} could not show its window",
            label.as_str()
        )),
        None => {
            let message = format!(
                "Its agent did not answer within {} s. What the agent wrote is in {}.",
                handover::HANDOVER_LIMIT.as_secs(),
                reach.logs.join(format!("{}.log", label.as_str())).display()
            );
            if let Err(error) = reach.alerting.notice("Flightdeck could not open", &message) {
                eprintln!("Flightdeck could not show its alert: {error}");
            }
            Err(message)
        }
    }
}

/// What the agent does when it cannot start: it shows the user why, and quits, which launchd
/// leaves stopped, or, where the user asks to try again, fails, which launchd follows with a
/// start once its throttle has passed. So a failing start never loops unseen.
pub fn start_failed(error: &str, alerting: &mut impl Alerting) -> Result<(), String> {
    let tried = alerting.alert("Flightdeck could not start", error, "Quit", "Try Again");
    match tried {
        Ok(alert::Choice::Default) => Ok(()),
        Ok(alert::Choice::Alternate) => Err(error.to_owned()),
        Err(alerted) => Err(format!("{error}, and its alert failed: {alerted}")),
    }
}

/// The most of its log the agent keeps. The log lasts across the agent's starts, so the agent
/// empties it once it has grown past this, at its start and while it runs, which bounds it
/// whatever the number of starts and however long each runs.
pub const LOG_BYTES_MAX: u64 = 1024 * 1024;

/// How often the running agent bounds its log, so the log holds at most `LOG_BYTES_MAX` and what
/// the agent writes in one interval.
pub const LOG_BOUND_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// The descriptors launchd opens on the agent's log: its standard output and error.
const LOG_DESCRIPTORS: [std::ffi::c_int; 2] = [libc::STDOUT_FILENO, libc::STDERR_FILENO];

/// Sends this process's standard output and error to `<label>.log` in `logs`, each only where
/// macOS discards it, as it does for an app Launch Services starts, so a start from a terminal
/// keeps its output there. Says whether either goes to the log now, which is bounded as at every
/// start, so the caller keeps bounding only a log and never a file the user sent the output to.
pub fn log_open(label: &Label, logs: &Path) -> io::Result<bool> {
    let log = logs.join(format!("{}.log", label.as_str()));
    if !log_open_descriptors(&log, LOG_DESCRIPTORS)? {
        return Ok(false);
    }

    log_bound()?;
    Ok(true)
}

/// Points each of `descriptors` that discards what is written to it at the file `log`, made where
/// it is not there, and says whether any writes to it now.
fn log_open_descriptors<const COUNT: usize>(
    log: &Path,
    descriptors: [std::ffi::c_int; COUNT],
) -> io::Result<bool> {
    let discard = std::fs::File::open("/dev/null")?;
    let discard = log_status(discard.as_raw_fd())?;
    let mut opened = false;
    for descriptor in descriptors {
        let status = log_status(descriptor)?;
        let device = status.st_mode & libc::S_IFMT == libc::S_IFCHR;
        if device && status.st_rdev == discard.st_rdev {
            log_open_descriptor(log, descriptor)?;
            opened = true;
        }
    }
    Ok(opened)
}

/// Points `descriptor` at the file `log`, whose every write lands at its end.
fn log_open_descriptor(log: &Path, descriptor: std::ffi::c_int) -> io::Result<()> {
    let log = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(log)?;
    // SAFETY: dup2 makes `descriptor` open the log's file and touches no memory.
    if unsafe { libc::dup2(log.as_raw_fd(), descriptor) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What the kernel says of the file `descriptor` opens.
fn log_status(descriptor: std::ffi::c_int) -> io::Result<libc::stat> {
    // SAFETY: fstat writes the whole record for a descriptor this process holds.
    unsafe {
        let mut status: libc::stat = std::mem::zeroed();
        if libc::fstat(descriptor, &raw mut status) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status)
    }
}

/// Empties the agent's standard output and error where launchd opened them on a log file longer
/// than `LOG_BYTES_MAX`.
pub fn log_bound() -> io::Result<()> {
    for descriptor in LOG_DESCRIPTORS {
        log_bound_descriptor(descriptor)?;
    }
    Ok(())
}

/// Bounds the agent's log every `LOG_BOUND_INTERVAL` while the app runs, since each window the
/// user opens writes to it.
pub fn log_bound_keep(cx: &gpui::App) {
    log_bound_keep_descriptors(cx, LOG_DESCRIPTORS);
}

/// Bounds the files `descriptors` open every `LOG_BOUND_INTERVAL` until one cannot be bounded,
/// which it reports once rather than at every interval.
fn log_bound_keep_descriptors<const COUNT: usize>(
    cx: &gpui::App,
    descriptors: [std::ffi::c_int; COUNT],
) {
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            loop {
                executor.timer(LOG_BOUND_INTERVAL).await;
                for descriptor in descriptors {
                    if let Err(error) = log_bound_descriptor(descriptor) {
                        eprintln!("Flightdeck's agent stopped bounding its log: {error}");
                        return;
                    }
                }
            }
        })
        .detach();
}

/// Empties the file `descriptor` opens where it is a regular file longer than `LOG_BYTES_MAX`.
fn log_bound_descriptor(descriptor: std::ffi::c_int) -> io::Result<()> {
    let status = log_status(descriptor)?;
    let regular = status.st_mode & libc::S_IFMT == libc::S_IFREG;
    let length = u64::try_from(status.st_size).map_err(io::Error::other)?;
    if regular && length > LOG_BYTES_MAX {
        log_bound_descriptor_append(descriptor)?;
        // SAFETY: ftruncate changes only the length of the file the descriptor opens.
        if unsafe { libc::ftruncate(descriptor, 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Makes every write through `descriptor` land at the end of its file, so a writer goes on at
/// the start of a file emptied under it rather than at the offset it had reached.
fn log_bound_descriptor_append(descriptor: std::ffi::c_int) -> io::Result<()> {
    // SAFETY: F_GETFL only reads the status flags of the file the descriptor opens.
    let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: F_SETFL changes only the status flags of the file the descriptor opens.
    if unsafe { libc::fcntl(descriptor, libc::F_SETFL, flags | libc::O_APPEND) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The most bytes the user's account record takes, past which it is refused. macOS's own
/// `sysconf(_SC_GETPW_R_SIZE_MAX)` answers 4,096.
const ACCOUNT_BYTES_MAX: usize = 16 * 1024;

/// The home folder of the user this process runs as, from the account record, which is where
/// launchd reads the user's agents whatever `HOME` says, as in the sandbox Homebrew runs a
/// cask's steps in.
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
    let home = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(home.to_bytes())))
}
