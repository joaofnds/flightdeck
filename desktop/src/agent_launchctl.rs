//! launchd through `launchctl`, in the user's graphical session.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use super::Launchd;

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

/// The user's graphical session, `gui/<uid>`, where the agent runs.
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

    fn target(&self, label: &str) -> String {
        format!("{}/{label}", self.domain)
    }
}

impl Launchd for Launchctl {
    fn holds(&self, label: &str) -> io::Result<bool> {
        let (status, error) = run(&["print", &self.target(label)])?;
        match status.code() {
            Some(0) => Ok(true),
            Some(STATUS_NO_SERVICE) => Ok(false),
            _ => Err(failed("print", status, &error)),
        }
    }

    fn bootstrap(&mut self, plist: &Path) -> io::Result<()> {
        let plist = plist
            .to_str()
            .ok_or_else(|| io::Error::other(format!("{} is not text", plist.display())))?;
        succeeded("bootstrap", run(&["bootstrap", &self.domain, plist])?)
    }

    fn bootout(&mut self, label: &str) -> io::Result<()> {
        succeeded("bootout", run(&["bootout", &self.target(label)])?)?;
        let started = Instant::now();
        while self.holds(label)? {
            if started.elapsed() > BOOTOUT_LIMIT {
                return Err(io::Error::other(format!(
                    "launchd still holds {label} {} s after its bootout",
                    BOOTOUT_LIMIT.as_secs()
                )));
            }
            std::thread::sleep(WAIT_INTERVAL);
        }
        Ok(())
    }

    fn kickstart(&mut self, label: &str) -> io::Result<()> {
        succeeded("kickstart", run(&["kickstart", &self.target(label)])?)
    }
}

/// Runs `launchctl` with `arguments` for at most `COMMAND_LIMIT`, and gives its status and the
/// start of its standard error.
fn run(arguments: &[&str]) -> io::Result<(ExitStatus, String)> {
    let mut child = Command::new(LAUNCHCTL)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let status = run_wait(&mut child)?;
    let mut error = String::new();
    if let Some(stderr) = child.stderr.take() {
        stderr.take(ERROR_BYTES_MAX).read_to_string(&mut error)?;
    }
    Ok((status, error))
}

fn run_wait(child: &mut Child) -> io::Result<ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if started.elapsed() > COMMAND_LIMIT {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("launchctl ran past {} s", COMMAND_LIMIT.as_secs()),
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
