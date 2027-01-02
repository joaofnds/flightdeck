use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use super::{Label, Launchd, earlier_remove, unregister};

/// launchd as a map of the jobs it holds, each with the plist text it read at its bootstrap and
/// whether it runs, answering as `launchctl` does: a bootstrap of a job it holds fails, and so do
/// a bootout and a kickstart of one it does not hold. Seeds make it fail as launchd can.
#[derive(Default)]
pub struct FakeLaunchd {
    pub jobs: BTreeMap<String, Loaded>,
    /// Bootouts still to fail, as one past its limit does.
    bootouts_failing: u32,
    /// Whether the user's graphical session is missing, as over SSH, where every call fails.
    sessionless: bool,
    /// Whether another registration loads the same plist just before this one's bootstrap.
    raced: bool,
    /// How many times each label's plist was loaded, across its bootouts.
    pub loads: BTreeMap<String, u32>,
}

pub struct Loaded {
    pub plist: String,
    pub running: bool,
}

impl FakeLaunchd {
    /// launchd holding the job of `LABEL`, loaded from a plist in `home`, as an earlier release
    /// left both.
    fn holding(home: &Home) -> Self {
        std::fs::create_dir_all(home.plists()).unwrap();
        std::fs::write(home.plist(), "<plist/>").unwrap();
        let mut launchd = Self::default();
        launchd.load(&home.plist()).unwrap();
        launchd
    }

    /// launchd with no graphical session for the user, as over SSH.
    pub fn sessionless() -> Self {
        Self {
            sessionless: true,
            ..Self::default()
        }
    }

    /// launchd where another registration loads the same plist just before the next bootstrap.
    pub fn raced() -> Self {
        Self {
            raced: true,
            ..Self::default()
        }
    }

    pub fn fail_next_bootout(&mut self) {
        self.bootouts_failing += 1;
    }

    /// A Quit, which leaves the job loaded and stopped.
    pub fn quit(&mut self, label: &str) {
        self.jobs.get_mut(label).unwrap().running = false;
    }

    pub fn job(&self, label: &str) -> &Loaded {
        &self.jobs[label]
    }

    fn session(&self) -> io::Result<()> {
        if self.sessionless {
            return Err(io::Error::other("Could not find domain for user gui: 501"));
        }
        Ok(())
    }

    fn load(&mut self, plist: &Path) -> io::Result<()> {
        let text = std::fs::read_to_string(plist)?;
        let label = plist.file_stem().unwrap().to_str().unwrap().to_owned();
        *self.loads.entry(label.clone()).or_default() += 1;
        self.jobs.insert(
            label,
            Loaded {
                plist: text,
                running: true,
            },
        );
        Ok(())
    }
}

impl Launchd for FakeLaunchd {
    fn holds(&self, label: &Label) -> io::Result<bool> {
        self.session()?;
        Ok(self.jobs.contains_key(label.as_str()))
    }

    fn bootstrap(&mut self, plist: &Path) -> io::Result<()> {
        self.session()?;
        if self.raced {
            self.raced = false;
            self.load(plist)?;
        }
        let label = plist.file_stem().unwrap().to_str().unwrap();
        if self.jobs.contains_key(label) {
            return Err(io::Error::other("Bootstrap failed: 5: Input/output error"));
        }
        self.load(plist)
    }

    fn bootout(&mut self, label: &Label) -> io::Result<()> {
        self.session()?;
        if self.bootouts_failing > 0 {
            self.bootouts_failing -= 1;
            return Err(io::Error::other(
                "launchd still holds the job 25 s after its bootout",
            ));
        }
        match self.jobs.remove(label.as_str()) {
            Some(_) => Ok(()),
            None => Err(io::Error::other("Boot-out failed: 3: No such process")),
        }
    }

    fn kickstart(&mut self, label: &Label) -> io::Result<()> {
        self.session()?;
        match self.jobs.get_mut(label.as_str()) {
            Some(job) => {
                job.running = true;
                Ok(())
            }
            None => Err(io::Error::other("Could not find service")),
        }
    }
}

/// A home folder of its own, with the directory a job's plist is kept in, the folder launchd
/// loads jobs from at login and the logs in it, removed with the test.
pub struct Home(PathBuf);

impl Home {
    pub fn new(name: &str) -> Self {
        let path =
            scratch::directory().join(format!("flightdeck-launchd-{name}-{}", std::process::id()));
        if path.exists() {
            std::fs::remove_dir_all(&path).unwrap();
        }
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn plists(&self) -> PathBuf {
        self.0.join("Flightdeck")
    }

    fn login_agents(&self) -> PathBuf {
        self.0.join("LaunchAgents")
    }

    /// Puts a plist of the job where launchd loads it at login, as an early release registered
    /// it.
    fn login_plist_left(&self) -> PathBuf {
        let path = self.login_agents().join(format!("{LABEL}.plist"));
        std::fs::create_dir_all(self.login_agents()).unwrap();
        std::fs::write(&path, "<plist/>").unwrap();
        path
    }

    pub fn logs(&self) -> PathBuf {
        self.0.join("Logs")
    }

    pub fn plist(&self) -> PathBuf {
        self.plists().join(format!("{LABEL}.plist"))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        scratch::test_directory_removed(&self.0);
    }
}

pub const LABEL: &str = "dev.example.app";
pub fn label() -> Label {
    Label::parse(LABEL).unwrap()
}

macro_rules! labels {
    ($($name:ident: $text:expr, $valid:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a label is a bundle identifier, which is also a file name and part of a
            // launchd target, so one that could name another path or target is refused.
            // Method: parse the text as a label.
            let parsed = Label::parse($text);

            assert_eq!(parsed.is_ok(), $valid, "{parsed:?}");
        }
    )*};
}

labels! {
    a_bundle_identifier_is_a_label: "dev.example-app.build", true;
    an_empty_label_is_refused: "", false;
    a_label_with_an_empty_part_is_refused: "dev..example", false;
    a_label_starting_with_a_dot_is_refused: ".dev", false;
    a_label_with_a_slash_is_refused: "dev/example", false;
    a_label_with_a_space_is_refused: "dev example", false;
}

#[test]
fn unregistering_unloads_the_job_and_deletes_its_plist() {
    // Goal: a job that is done leaves nothing for launchd to start.
    // Method: unregister a job launchd holds, whose plist is there.
    let home = Home::new("unregister");
    let mut launchd = FakeLaunchd::holding(&home);

    unregister(&label(), &home.plists(), &mut launchd).unwrap();

    assert!(launchd.jobs.is_empty());
    assert!(!home.plist().exists());
}

#[test]
fn unregistering_a_job_that_is_not_there_succeeds() {
    // Goal: a removal that was interrupted can be made again.
    // Method: unregister into an empty directory.
    let home = Home::new("unregister-nothing");
    let mut launchd = FakeLaunchd::default();

    let unregistered = unregister(&label(), &home.plists(), &mut launchd);

    assert!(unregistered.is_ok());
}

#[test]
fn a_start_removes_the_job_and_the_plists_an_earlier_release_left() {
    // Goal: an update from a release that ran the app as a launchd job leaves nothing for
    // launchd to start, now or at a login.
    // Method: load a job, leave a plist in the login folder, then remove what was left.
    let home = Home::new("earlier");
    let left = home.login_plist_left();
    let mut launchd = FakeLaunchd::holding(&home);

    earlier_remove(&label(), &home.plists(), &home.login_agents(), &mut launchd).unwrap();

    assert!(launchd.jobs.is_empty());
    assert!(!home.plist().exists());
    assert!(!left.exists());
}

#[test]
fn a_start_with_nothing_left_by_an_earlier_release_removes_nothing() {
    // Goal: an app no earlier release ran on this Mac starts as any other.
    // Method: remove from a home with neither folder.
    let home = Home::new("earlier-nothing");
    let mut launchd = FakeLaunchd::default();

    let removed = earlier_remove(&label(), &home.plists(), &home.login_agents(), &mut launchd);

    assert!(removed.is_ok());
}

#[test]
fn a_job_launchd_keeps_still_loses_the_plist_that_starts_it_at_login() {
    // Goal: a job launchd would not unload is said, and is no reason to leave the app starting
    // at every login.
    // Method: fail the bootout of a loaded job with a plist left in the login folder.
    let home = Home::new("earlier-kept");
    let left = home.login_plist_left();
    let mut launchd = FakeLaunchd::holding(&home);
    launchd.fail_next_bootout();

    let removed = earlier_remove(&label(), &home.plists(), &home.login_agents(), &mut launchd);

    assert!(removed.is_err());
    assert!(!left.exists());
}

macro_rules! held_statuses {
    ($($name:ident: $status:expr, $held:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: launchctl's answer about a job is read as it means it, and any other status,
            // such as a session that is missing, is an error rather than a guess.
            // Method: read the status.
            assert_eq!(super::launchctl::holds_of($status), $held);
        }
    )*};
}

held_statuses! {
    a_found_service_is_held: Some(0), Some(true);
    a_missing_service_is_not_held: Some(113), Some(false);
    a_missing_session_answers_neither: Some(112), None;
    a_launchctl_ended_by_a_signal_answers_neither: None, None;
}
