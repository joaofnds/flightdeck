//! A job of launchd's that the app writes and loads itself, which only a Settings trial does,
//! to measure the app where launchd runs it. No build a user installs loads one.

use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{Label, Launchd, plist_path};
use crate::app_bundle::Bundle;

#[cfg(test)]
#[path = "launchd_job_tests.rs"]
mod tests;

/// The longest plist the app reads back to compare with the one it would write. Its own is
/// under 3 KiB with every path at `PATH_MAX`, so a longer file is another's and is replaced.
pub(super) const PLIST_BYTES_MAX: u64 = 64 * 1024;

/// A job launchd keeps: its label, the program it runs, the environment it runs in and the log
/// its output goes to.
#[derive(Debug)]
pub struct Job {
    label: Label,
    program: Vec<String>,
    environment: Vec<(String, String)>,
    log: String,
}

impl Job {
    /// The job that runs the executable of `bundle` with `arguments` in `environment`, writing
    /// its output to `<label>.log` in `logs`. Launch Services sets a bundle's `LSEnvironment` for
    /// every launch it makes and launchd sets it for none, so the caller names what the job
    /// needs of it. A plist holds text that XML can carry, and launchd starts a job in `/`, so an
    /// executable whose path is not absolute, or text that holds a control character, is refused.
    pub fn running(
        bundle: &Bundle,
        arguments: Vec<String>,
        environment: Vec<(String, String)>,
        logs: &Path,
    ) -> Result<Self, String> {
        let mut program = vec![plist_text_of_path(&bundle.executable)?];
        for argument in arguments {
            plist_text(&argument)?;
            program.push(argument);
        }
        for (name, value) in &environment {
            plist_text(name)?;
            plist_text(value)?;
        }
        let log = logs.join(format!("{}.log", bundle.label.as_str()));
        Ok(Self {
            label: bundle.label.clone(),
            program,
            environment,
            log: plist_text_of_path(&log)?,
        })
    }

    /// The plist launchd runs the job from. It restarts the job after any exit but a clean one,
    /// and loads it only in the user's graphical session. A job's end makes launchd kill what is
    /// left of its process group, which would cut short a helper still sealing what it holds, so
    /// the app ends its helpers itself.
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

/// Makes `job` the one launchd keeps, from its plist in `directory`, and starts it.
///
/// launchd reads a plist only at bootstrap, so the plist on disk is what launchd runs only
/// while the file never changes under a loaded job. The file is therefore written only while
/// launchd holds no job of the label: a job whose plist differs is booted out first. A bootout
/// that fails leaves the old plist, so the next registration sees the difference again, and a
/// failure after the bootout leaves no job, which the next registration bootstraps. From any
/// interruption, the next registration ends with launchd running `job`.
pub fn register(job: &Job, directory: &Path, launchd: &mut impl Launchd) -> io::Result<()> {
    let path = plist_path(&job.label, directory);
    let wanted = job.plist();
    let held = launchd.holds(&job.label)?;
    let written = register_read(&path)?;
    let current = written.as_deref() == Some(wanted.as_str());
    if held && current {
        return launchd.kickstart(&job.label);
    }
    if held {
        launchd.bootout(&job.label)?;
    }
    if !current {
        register_write(&path, &wanted)?;
    }
    match launchd.bootstrap(&path) {
        Ok(()) => Ok(()),
        // A registration that ran beside this one loaded the same plist first.
        Err(_) if launchd.holds(&job.label)? && register_read(&path)? == Some(wanted) => Ok(()),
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
        unreachable!("a plist path is a file in the directory it was joined to");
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
