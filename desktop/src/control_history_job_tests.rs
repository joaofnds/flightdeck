use super::{ends_within_its_hour, run_accept, run_reply, run_through};
use crate::launchd::{Label, Launchd};
use std::io::{self, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// An hour of the wall clock, in seconds since the epoch.
const HOUR: u64 = 1_900_000 * 3_600;

fn listener(name: &str) -> UnixListener {
    UnixListener::bind(scratch::directory().join(name)).unwrap()
}

/// launchd as a trial meets it: whether it holds a job, and what the job it loads does with the
/// trial's socket.
struct FakeLaunchd {
    root: PathBuf,
    held: bool,
    job: fn(UnixStream),
}

impl FakeLaunchd {
    fn new(name: &str, job: fn(UnixStream)) -> Self {
        let root = scratch::directory().join(name);
        std::fs::create_dir(&root).unwrap();
        Self {
            root,
            held: false,
            job,
        }
    }

    fn trial(&mut self) -> Result<String, String> {
        let root = self.root.clone();
        run_through(self, &root)
    }
}

impl Launchd for FakeLaunchd {
    fn holds(&self, _: &Label) -> io::Result<bool> {
        Ok(self.held)
    }

    fn bootstrap(&mut self, _: &Path) -> io::Result<()> {
        self.held = true;
        (self.job)(UnixStream::connect(self.root.join("reply.sock"))?);
        Ok(())
    }

    fn bootout(&mut self, _: &Label) -> io::Result<()> {
        self.held = false;
        Ok(())
    }

    fn kickstart(&mut self, _: &Label) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_trial_gives_its_job_s_reply_and_takes_the_job_out_of_launchd() {
    // Goal: nothing of a trial stays in launchd once it has answered.
    // Method: run a job that answers.
    let mut launchd = FakeLaunchd::new("answers", |mut trial| {
        writeln!(trial, r#"{{"ok":true}}"#).unwrap();
    });

    assert_eq!(launchd.trial().unwrap(), r#"{"ok":true}"#);
    assert!(!launchd.held);
}

#[test]
fn a_trial_whose_job_crashed_fails_and_takes_the_job_out_of_launchd() {
    // Goal: launchd does not start a crashed job again for nobody.
    // Method: run a job that ends without a word.
    let mut launchd = FakeLaunchd::new("crashes", drop);

    let refused = "the job ended before it had replied".to_owned();
    assert_eq!(launchd.trial(), Err(refused));
    assert!(!launchd.held);
}

#[test]
fn a_trial_started_beside_another_leaves_the_other_s_job_running() {
    // Goal: a second trial never ends the one that is measuring.
    // Method: start one where launchd holds the job of another.
    let mut launchd = FakeLaunchd::new("beside", drop);
    launchd.held = true;

    let refused = launchd.trial().unwrap_err();

    assert!(refused.starts_with("launchd holds the job of another trial"));
    assert!(launchd.held);
}

#[test]
fn a_trial_that_stops_recording_as_its_hour_s_last_second_starts_may_run() {
    // Goal: every start whose recording ends in the hour it began in is taken.
    // Method: start the latest one that does.
    assert!(ends_within_its_hour(HOUR + 3_224));
}

#[test]
fn a_trial_still_recording_as_its_hour_ends_may_not_run() {
    // Goal: no run meets the builder of an hour, whose CPU time nothing places in a window.
    // Method: start one second after the latest start that is taken.
    assert!(!ends_within_its_hour(HOUR + 3_225));
}

#[test]
fn the_job_s_reply_comes_back_once_the_job_ends() {
    // Goal: the caller gets the line the job wrote.
    // Method: write a reply on the job's end of a socket and close it.
    let (ours, mut job) = UnixStream::pair().unwrap();
    writeln!(job, r#"{{"ok":true}}"#).unwrap();
    drop(job);

    assert_eq!(run_reply(ours).unwrap(), r#"{"ok":true}"#);
}

#[test]
fn a_job_that_ends_partway_through_its_reply_is_refused() {
    // Goal: a job that crashed is never read as one that answered.
    // Method: close the job's end after half a line.
    let (ours, mut job) = UnixStream::pair().unwrap();
    write!(job, r#"{{"ok":"#).unwrap();
    drop(job);

    let refused = "the job ended before it had replied".to_owned();
    assert_eq!(run_reply(ours), Err(refused));
}

#[test]
fn a_job_that_connects_is_heard_until_it_ends() {
    // Goal: the stream of an accepted job waits for the reply rather than failing at once.
    // Method: connect, and write only after the listener took the connection.
    let listener = listener("job-connects");
    let path = scratch::directory().join("job-connects");
    let mut job = UnixStream::connect(path).unwrap();

    let ours = run_accept(&listener, Duration::from_secs(10)).unwrap();
    let late = std::thread::spawn(move || writeln!(job, "late").unwrap());

    assert_eq!(run_reply(ours).unwrap(), "late");
    late.join().unwrap();
}

#[test]
fn a_job_launchd_never_starts_is_given_up_on() {
    // Goal: the caller ends where launchd took the job and never ran it.
    // Method: listen with nothing connecting.
    let listener = listener("job-absent");

    let refused = run_accept(&listener, Duration::from_millis(50)).unwrap_err();

    assert_eq!(refused, "the job did not start within 50ms");
}
