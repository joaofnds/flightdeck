//! launchd through `launchctl`, in the user's graphical session.

use std::io::{self, Read};
#[cfg(any(test, feature = "automation"))]
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use super::{Label, Launchd};

const LAUNCHCTL: &str = "/bin/launchctl";
/// How long one `launchctl` may take. Each answers in milliseconds, so one still running past
/// this is stuck and is killed.
const COMMAND_LIMIT: Duration = Duration::from_secs(10);
/// How long a bootout may take to leave launchd without the job: launchd stops it with
/// SIGTERM and kills it once its `ExitTimeOut`, 20 s by default, has passed.
const BOOTOUT_LIMIT: Duration = Duration::from_secs(25);
const WAIT_INTERVAL: Duration = Duration::from_millis(20);
/// The most of a `launchctl`'s standard error an error carries.
const ERROR_BYTES_MAX: u64 = 1024;
/// `launchctl print` and `kickstart`'s status for a service the domain does not hold.
const STATUS_NO_SERVICE: i32 = 113;

/// Whether launchd holds the service `launchctl print` asked about, from its exit `status`, or
/// `None` where the status answers neither, as 112 does for a domain with no graphical session.
pub(super) fn holds_of(status: Option<i32>) -> Option<bool> {
    match status {
        Some(0) => Some(true),
        Some(STATUS_NO_SERVICE) => Some(false),
        _ => None,
    }
}

/// The user's graphical session, `gui/<uid>`, where launchd keeps the user's jobs.
pub struct Launchctl {
    domain: String,
}

impl Launchctl {
    pub fn new() -> Self {
        // SAFETY: getuid cannot fail and touches no memory of the caller.
        let user = unsafe { libc::getuid() };
        Self {
            domain: format!("gui/{user}"),
        }
    }

    fn target(&self, label: &Label) -> String {
        format!("{}/{}", self.domain, label.as_str())
    }
}

impl Launchd for Launchctl {
    fn holds(&self, label: &Label) -> io::Result<bool> {
        let (status, error) = run(&["print", &self.target(label)], COMMAND_LIMIT)?;
        holds_of(status.code()).ok_or_else(|| failed("print", status, &error))
    }

    #[cfg(any(test, feature = "automation"))]
    fn bootstrap(&mut self, plist: &Path) -> io::Result<()> {
        let plist = plist
            .to_str()
            .ok_or_else(|| io::Error::other(format!("{} is not text", plist.display())))?;
        succeeded(
            "bootstrap",
            run(&["bootstrap", &self.domain, plist], COMMAND_LIMIT)?,
        )
    }

    fn bootout(&mut self, label: &Label) -> io::Result<()> {
        succeeded(
            "bootout",
            run(&["bootout", &self.target(label)], BOOTOUT_LIMIT)?,
        )?;
        let started = Instant::now();
        while self.holds(label)? {
            if started.elapsed() > BOOTOUT_LIMIT {
                return Err(io::Error::other(format!(
                    "launchd still holds {} {} s after its bootout",
                    label.as_str(),
                    BOOTOUT_LIMIT.as_secs()
                )));
            }
            std::thread::sleep(WAIT_INTERVAL);
        }
        Ok(())
    }

    #[cfg(any(test, feature = "automation"))]
    fn kickstart(&mut self, label: &Label) -> io::Result<()> {
        succeeded(
            "kickstart",
            run(&["kickstart", &self.target(label)], COMMAND_LIMIT)?,
        )
    }
}

/// Runs `launchctl` with `arguments` for at most `limit`, and gives its status and the
/// start of its standard error, whose bytes that are not text read as replacement characters, so
/// an unreadable message never hides the status.
fn run(arguments: &[&str], limit: Duration) -> io::Result<(ExitStatus, String)> {
    let mut child = Command::new(LAUNCHCTL)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let status = run_wait(&mut child, limit)?;
    let mut error = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        stderr.take(ERROR_BYTES_MAX).read_to_end(&mut error)?;
    }
    Ok((status, String::from_utf8_lossy(&error).into_owned()))
}

fn run_wait(child: &mut Child, limit: Duration) -> io::Result<ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if started.elapsed() > limit {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("launchctl ran past {} s", limit.as_secs()),
            ));
        }
        std::thread::sleep(WAIT_INTERVAL);
    }
}

fn succeeded(command: &str, (status, error): (ExitStatus, String)) -> io::Result<()> {
    if status.success() {
        return Ok(());
    }
    Err(failed(command, status, &error))
}

fn failed(command: &str, status: ExitStatus, error: &str) -> io::Error {
    io::Error::other(format!("launchctl {command} {status}: {}", error.trim()))
}
