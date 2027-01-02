//! The app's return after a crash. macOS starts an app again only at a login, and a launchd job
//! that restarts it is a second thing macOS lists beside the app the user opened. So the app
//! starts a watcher, its own executable run to do one thing: wait on a pipe only the app holds,
//! which ends when the app does however it ends, and then have Launch Services open the bundle
//! again, with its window closed. At a Quit the app ends the watcher first. Chromium's relauncher
//! and Sparkle's Autoupdate wait on their app's end from a helper in the same way.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gpui::App;

use crate::app_bundle::Bundle;

#[cfg(test)]
#[path = "relaunch_tests.rs"]
mod tests;

/// The first argument of the watcher's run, which the bundle's path and the arguments of the app
/// that comes back follow.
pub const FLAG: &str = "--relaunch";

/// The first argument of the start a launchd job makes that an earlier release left, which kept
/// its app running as that job. The words its plist named follow it.
pub const EARLIER_FLAG: &str = "--agent";

/// How long an app must have run for its end to bring it back. One that ends sooner crashed as
/// it started and would again, so it stays down. launchd holds back a job's restart by the same
/// ten seconds.
const LIVED_MIN: Duration = Duration::from_secs(10);

/// What brings an app back: the bundle Launch Services opens and the arguments of that start.
pub struct Relaunch {
    pub bundle: PathBuf,
    pub arguments: Vec<OsString>,
}

/// Has the app come back after a crash, from now until it quits. SIGTERM becomes a Quit, since
/// the watcher would take the signal's own ending of the app for a crash.
pub fn install(relaunch: &Relaunch, cx: &mut App) {
    let mut watcher = match Watcher::start(relaunch) {
        Ok(watcher) => Some(watcher),
        Err(error) => {
            eprintln!("Flightdeck will not come back after a crash: {error}");
            return;
        }
    };
    if let Err(error) = crate::termination::quit_on_terminate(cx) {
        eprintln!("Flightdeck comes back after a SIGTERM as after a crash: {error}");
    }
    cx.on_app_quit(move |_| {
        if let Some(watcher) = watcher.take()
            && let Err(error) = watcher.end()
        {
            eprintln!("Flightdeck could not end its watcher, so it may come back: {error}");
        }
        std::future::ready(())
    })
    .detach();
}

/// The watcher's process, whose standard input is the pipe this process alone holds the other
/// end of.
struct Watcher {
    child: Child,
}

impl Watcher {
    fn start(relaunch: &Relaunch) -> io::Result<Self> {
        let mut watcher = Command::new(std::env::current_exe()?);
        watcher.arg(FLAG).arg(&relaunch.bundle);
        watcher.args(&relaunch.arguments).stdin(Stdio::piped());
        Ok(Self {
            child: watcher.spawn()?,
        })
    }

    /// Ends the watcher before the app ends, so it opens nothing.
    fn end(mut self) -> io::Result<()> {
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }
}

/// Runs this process as a watcher, which the words after `FLAG` tell what to open, and opens it
/// in this process's place once the app that started it is gone.
pub fn run() -> io::Result<()> {
    let words = std::env::args_os().skip(2);
    match run_watch(words, &mut io::stdin().lock(), Instant::now)? {
        Some(mut open) => Err(open.exec()),
        None => Ok(()),
    }
}

/// Runs this process as the launchd job an earlier release left. launchd starts it after a crash
/// of the app that release ran, and at a login where an early release left its plist for
/// logins. It ends cleanly whatever it met, since launchd starts the job again after any other
/// end, every ten seconds with no end.
pub fn run_earlier() {
    if let Err(error) = run_earlier_start() {
        eprintln!("Flightdeck's earlier launchd job started no app: {error}");
    }
}

/// Has Launch Services open the bundle's app, closed, unless the start is one launchd made at a
/// login. The app that opens is the one macOS lists, and it removes the job.
fn run_earlier_start() -> Result<(), Box<dyn std::error::Error>> {
    let bundle = Bundle::main()?.ok_or("--agent starts only the app of a bundle")?;
    let login_agents = crate::account::home()?.join("Library/LaunchAgents");
    let words = std::env::args_os().skip(2);
    let Some(mut open) = run_earlier_open(&bundle, &login_agents, words)? else {
        return Ok(());
    };

    let opened = open.status()?;
    if !opened.success() {
        return Err(format!("open ended with {opened}").into());
    }
    Ok(())
}

/// What opens the app of `bundle` closed, on the `words` the job's plist named. It is nothing
/// where an early release left its plist in `login_agents`, which this deletes: launchd loads
/// that plist at every login, and the app never starts at one.
fn run_earlier_open(
    bundle: &Bundle,
    login_agents: &Path,
    words: impl Iterator<Item = OsString>,
) -> Result<Option<Command>, Box<dyn std::error::Error>> {
    let folder = bundle.folder().ok_or("Flightdeck's bundle has no folder")?;
    if crate::launchd::login_plist_remove(&bundle.label, login_agents)? {
        return Ok(None);
    }

    let words = words.chain([OsString::from("--closed")]);
    Ok(Some(open(folder.as_os_str(), words)))
}

/// Waits for `input` to end, which is the app's end, and gives what opens the bundle `words`
/// starts with, on the arguments that follow it: nothing where the app ran less than
/// `LIVED_MIN` by `now`.
fn run_watch(
    mut words: impl Iterator<Item = OsString>,
    input: &mut impl Read,
    now: impl Fn() -> Instant,
) -> io::Result<Option<Command>> {
    let bundle = words.next().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{FLAG} takes a bundle's path"),
        )
    })?;
    let started = now();

    // The app writes nothing, so the copy returns at the pipe's end and not before.
    io::copy(input, &mut io::sink())?;

    if now().duration_since(started) < LIVED_MIN {
        return Ok(None);
    }
    Ok(Some(open(&bundle, words)))
}

/// What has Launch Services start the app of `bundle` on `arguments`. It is a new app, since
/// Launch Services may still list one that ended and would otherwise hand the open to it, and it
/// stays behind whatever has the screen.
fn open(bundle: &OsStr, arguments: impl Iterator<Item = OsString>) -> Command {
    let mut open = Command::new("/usr/bin/open");
    open.args(["-n", "-g"])
        .arg(bundle)
        .arg("--args")
        .args(arguments);
    open
}
