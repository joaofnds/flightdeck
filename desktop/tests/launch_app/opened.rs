//! A test build's app as macOS runs it: opened from its bundle through Launch Services, driven
//! through its control socket, and read from outside with `flightctl --installed build`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;

/// How often, and how many times, a test looks again for what macOS does in its own time.
const POLL: Duration = Duration::from_millis(200);
const POLLS_MAX: u32 = 150;

/// macOS runs one app of the build's identity for the tests to read, so one test opens it at a
/// time.
static ALONE: Mutex<()> = Mutex::new(());

/// The app of the bundle beside the built executables, which is told to quit once the test lets go
/// of it.
pub struct Opened {
    bundle: PathBuf,
    folder: PathBuf,
    /// The log the app makes in the user's folder, where no earlier run had made it, which goes
    /// with the app.
    log_made: Option<PathBuf>,
    /// The plist of the launchd job the test loaded, which goes, with the job, once the test lets
    /// go of it.
    job_made: Option<PathBuf>,
    /// The folder of that plist, where the test made it, which goes with the plist.
    job_folder_made: Option<PathBuf>,
    _alone: MutexGuard<'static, ()>,
}

impl Opened {
    /// Opens the bundle with its window closed, recording into a folder of its own that `label`
    /// names. An app of the build's that runs already is somebody's, so the test stops rather
    /// than drive it.
    pub fn closed(label: &str) -> Self {
        let opened = Self::none(label);

        let mut open = opened.open();
        open.arg("--args");
        open.arg("--files").arg(opened.folder.join("recording"));
        open.arg("--control").arg(opened.socket());
        succeeded(&open.arg("--closed").output().unwrap());
        opened
    }

    /// Opens the bundle with no argument, as a click on its icon does, so the app opens the user's
    /// own window. The app finds the user's folder by `HOME`, which the open sets to a folder of
    /// the test's own that `label` names, so it never records into the user's recording. An app
    /// that came back after a crash would, so no test kills this one.
    pub fn bare(label: &str) -> Self {
        let opened = Self::none(label);

        let mut home = std::ffi::OsString::from("HOME=");
        home.push(&opened.folder);
        succeeded(&opened.open().arg("--env").arg(home).output().unwrap());
        opened
    }

    /// Loads the launchd job an earlier release kept its app running by, which launchd starts
    /// at once, recording into a folder of its own that `label` names. The plist is that
    /// release's, in the folder it wrote it to, so one that is there already is somebody's.
    pub fn by_earlier_job(label: &str) -> Self {
        let mut opened = Self::none(label);
        let plist = job_plist();
        assert!(!plist.exists(), "{} is somebody's", plist.display());
        let executable = opened.bundle.join("Contents/MacOS/flightdeck");
        let text = format!(
            include_str!("earlier_job.plist"),
            executable = executable.display(),
            files = opened.folder.join("recording").display(),
            control = opened.socket().display(),
            log = log().display(),
        );
        let plists = plist.parent().unwrap();
        opened.job_folder_made = (!plists.exists()).then(|| plists.to_path_buf());
        std::fs::create_dir_all(plists).unwrap();
        std::fs::write(&plist, text).unwrap();
        opened.job_made = Some(plist.clone());

        let mut bootstrap = Command::new("/bin/launchctl");
        bootstrap.arg("bootstrap").arg(job_domain()).arg(plist);
        succeeded(&bootstrap.output().unwrap());
        opened
    }

    /// Whether the plist of the job the test loaded is still where the earlier release wrote it.
    pub fn job_plist_stays(&self) -> bool {
        self.job_made.as_ref().is_some_and(|plist| plist.exists())
    }

    /// The bundle beside the built executables with no app of it running and no job of its label
    /// loaded. An app or a job of the build's that is there already is somebody's, so the test
    /// stops rather than drive it.
    fn none(label: &str) -> Self {
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let built = Path::new(env!("CARGO_BIN_EXE_flightdeck"));
        let bundle = built.with_file_name("Flightdeck.app");
        assert!(bundle.exists(), "run it with just launch-check");
        let before = seen();
        assert_eq!(before.listed(), &serde_json::json!([]), "{before:?}");
        assert!(!before.launchd_holds(), "{before:?}");
        let folder = scratch::directory().join(label);
        std::fs::create_dir_all(&folder).unwrap();
        let log = log();
        Self {
            bundle,
            folder,
            log_made: (!log.exists()).then_some(log),
            job_made: None,
            job_folder_made: None,
            _alone: alone,
        }
    }

    /// Whether the app records in the home folder of the test's own that `bare` gave it.
    pub fn records_in_own_home(&self) -> bool {
        let kept = self.folder.join("Library/Application Support/Flightdeck");
        kept.join("recording").exists()
    }

    /// Opens the bundle again, as a click on the icon of an app that runs does.
    pub fn open_again(&self) {
        succeeded(&self.open().output().unwrap());
    }

    /// The result of `command`, which the app must accept.
    pub fn ask(&self, command: &str) -> Value {
        let mut run = Command::new(env!("CARGO_BIN_EXE_flightctl"));
        run.arg("--socket").arg(self.socket());
        let output = run.args(["--command", command]).output().unwrap();
        succeeded(&output);
        let mut reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        reply["result"].take()
    }

    /// `open`, which has Launch Services start the bundle's app, or tell the one that runs. The
    /// app stays behind whatever has the screen.
    fn open(&self) -> Command {
        let mut open = Command::new("/usr/bin/open");
        open.arg("-g").arg(&self.bundle);
        open
    }

    fn socket(&self) -> PathBuf {
        self.folder.join("control.sock")
    }
}

impl Drop for Opened {
    /// Tells the app to end, as macOS does, and waits until macOS lists none, looking once more a
    /// moment later, since an app that crashed may be on its way back.
    fn drop(&mut self) {
        let mut gone = 0;
        for _ in 0..POLLS_MAX {
            let seen = seen();
            if let Some(pid) = seen.pid() {
                // It may have ended since the look, so a signal that reaches nobody is no failure.
                signal("-TERM", pid);
            }
            gone = if seen.listed() == &serde_json::json!([]) {
                gone + 1
            } else {
                0
            };
            if gone == 2 {
                self.drop_job();
                if let Some(log) = &self.log_made {
                    std::fs::remove_file(log).unwrap();
                }
                return;
            }
            std::thread::sleep(POLL * 5);
        }
        // A test that fails must still say why.
        assert!(std::thread::panicking(), "the app stayed: {:?}", seen());
    }
}

impl Opened {
    /// Unloads the job the test loaded and deletes its plist, where the app left either.
    fn drop_job(&self) {
        let Some(plist) = &self.job_made else {
            return;
        };

        if seen().launchd_holds() {
            let mut bootout = Command::new("/bin/launchctl");
            bootout
                .arg("bootout")
                .arg(format!("{}/{JOB_LABEL}", job_domain()));
            succeeded(&bootout.output().unwrap());
        }
        if plist.exists() {
            std::fs::remove_file(plist).unwrap();
        }
        if let Some(folder) = &self.job_folder_made {
            // What else is in the folder by now is not the test's, so the folder then stays.
            match std::fs::remove_dir(folder) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => {}
                Err(error) => panic!("{} stays: {error}", folder.display()),
            }
        }
    }
}

/// The label of a test build's job, which is its bundle's identifier.
const JOB_LABEL: &str = "dev.flightdeck.desktop.build";

/// Where an earlier release wrote the plist of a test build's job.
fn job_plist() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let folder = home.join("Library/Application Support/Flightdeck");
    folder.join(format!("{JOB_LABEL}.plist"))
}

/// The user's graphical session, as `launchctl` names it.
fn job_domain() -> String {
    let user = Command::new("/usr/bin/id").arg("-u").output().unwrap();
    succeeded(&user);
    format!("gui/{}", String::from_utf8(user.stdout).unwrap().trim())
}

/// The file a test build's app writes what it says to, since macOS discards the output of an app
/// Launch Services starts.
fn log() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    home.join(format!("Library/Logs/{JOB_LABEL}.log"))
}

/// How many bytes the app's log holds, none where it is not there.
pub fn logged_bytes() -> u64 {
    std::fs::metadata(log()).map_or(0, |log| log.len())
}

/// What `flightctl --installed build` says of the test build's app.
#[derive(Debug)]
pub struct Seen(Value);

impl Seen {
    /// The process of the one app that runs, or none.
    pub fn pid(&self) -> Option<i64> {
        let apps = self.0["apps"].as_array().unwrap();
        assert!(apps.len() <= 1, "{self:?}");
        apps.first().map(|app| app["pid"].as_i64().unwrap())
    }

    pub fn windows(&self) -> usize {
        let windows = self.0["apps"][0]["windows"].as_array();
        windows.map_or(0, Vec::len)
    }

    /// Whether launchd holds a job of the build's label, running or not.
    pub fn launchd_holds(&self) -> bool {
        self.0["launchd_holds"].as_bool().unwrap()
    }

    /// The apps Launch Services lists, each with whether it finished launching and whether its
    /// process is gone.
    pub fn listed(&self) -> &Value {
        &self.0["listed"]
    }

    /// The newest second the app's recording holds.
    pub fn newest_second(&self) -> Option<u64> {
        self.0["recording"]["newest_second"].as_u64()
    }

    /// Whether the recording's newest second is at most three behind the clock.
    pub fn records(&self) -> bool {
        let age = self.0["recording"]["age_seconds"].as_u64();
        age.is_some_and(|age| age <= 3)
    }
}

/// What macOS says of the build's app once `reached` holds of it. A look the report could not
/// take is looked again, since it reads the recording while the recorder moves its files, and
/// one read in many finds a file gone.
pub fn seen_once(what: &str, reached: impl Fn(&Seen) -> bool) -> Seen {
    let mut last = None;
    for _ in 0..POLLS_MAX {
        match seen_now() {
            Ok(seen) if reached(&seen) => return seen,
            seen => last = Some(seen),
        }
        std::thread::sleep(POLL);
    }
    panic!("{what}: {last:?}");
}

/// What macOS says of the build's app now.
pub fn seen() -> Seen {
    seen_once("the report answers", |_| true)
}

/// One look, or what the report said in place of one.
fn seen_now() -> Result<Seen, String> {
    let mut run = Command::new(env!("CARGO_BIN_EXE_flightctl"));
    let output = run.args(["--installed", "build"]).output().unwrap();
    let mut reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    if reply["ok"] == true {
        Ok(Seen(reply["result"].take()))
    } else {
        Err(format!("{output:?}"))
    }
}

/// Sends the process `pid` the signal `name` names, as `-KILL` names the one no process outlives,
/// and gives what `kill` said, which fails where the process is gone.
pub fn signal(name: &str, pid: i64) -> Output {
    let mut kill = Command::new("/bin/kill");
    kill.args([name, &pid.to_string()]).output().unwrap()
}

pub fn succeeded(output: &Output) {
    assert!(output.status.success(), "{output:?}");
}
