use std::collections::BTreeMap;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::propertylist::{CFPropertyList, create_with_data};
use core_foundation::string::CFString;

use super::bundle::Bundle;
use super::job::{Job, PLIST_BYTES_MAX, register};
use super::{LOG_BOUND_INTERVAL, LOG_BYTES_MAX, Label, Launchd, earlier_remove, unregister};

/// launchd as a map of the jobs it holds, each with the plist text it read at its bootstrap and
/// whether it runs, answering as `launchctl` does: a bootstrap of a job it holds fails, and so do
/// a bootout and a kickstart of one it does not hold. Seeds make it fail as launchd can.
#[derive(Default)]
struct FakeLaunchd {
    jobs: BTreeMap<String, Loaded>,
    /// Bootouts still to fail, as one past its limit does.
    bootouts_failing: u32,
    /// Whether the user's graphical session is missing, as over SSH, where every call fails.
    sessionless: bool,
    /// Whether another registration loads the same plist just before this one's bootstrap.
    raced: bool,
    /// How many times each label's plist was loaded, across its bootouts.
    loads: BTreeMap<String, u32>,
}

struct Loaded {
    plist: String,
    running: bool,
}

impl FakeLaunchd {
    fn fail_next_bootout(&mut self) {
        self.bootouts_failing += 1;
    }

    /// A Quit, which leaves the job loaded and stopped.
    fn quit(&mut self, label: &str) {
        self.jobs.get_mut(label).unwrap().running = false;
    }

    fn job(&self, label: &str) -> &Loaded {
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
/// loads agents from at login and the logs in it, removed with the test.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path =
            scratch::directory().join(format!("flightdeck-agent-{name}-{}", std::process::id()));
        if path.exists() {
            std::fs::remove_dir_all(&path).unwrap();
        }
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn agents(&self) -> PathBuf {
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

    fn logs(&self) -> PathBuf {
        self.0.join("Logs")
    }

    fn plist(&self) -> PathBuf {
        self.agents().join(format!("{LABEL}.plist"))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        scratch::test_directory_removed(&self.0);
    }
}

const LABEL: &str = "dev.example.app";
const EXECUTABLE: &str = "/Applications/Example.app/Contents/MacOS/example";

fn label() -> Label {
    Label::parse(LABEL).unwrap()
}

fn bundle() -> Bundle {
    Bundle {
        label: label(),
        executable: PathBuf::from(EXECUTABLE),
    }
}

/// The job that runs the bundle's executable with `arguments`.
fn job(home: &Home, arguments: &[&str]) -> Job {
    let arguments = arguments.iter().map(|&argument| argument.to_owned());
    Job::running(&bundle(), arguments.collect(), Vec::new(), &home.logs()).unwrap()
}

/// The plist `text` as CoreFoundation's own parser reads it.
fn parsed(text: &str) -> CFDictionary<CFString, CFType> {
    let (reference, _format) = create_with_data(CFData::from_buffer(text.as_bytes()), 0).unwrap();
    // SAFETY: the parse created the list, which this takes over.
    let list = unsafe { CFPropertyList::wrap_under_create_rule(reference) };
    let dictionary = list.downcast_into::<CFDictionary>().unwrap();
    // SAFETY: a plist's top dictionary holds strings as keys.
    unsafe { CFDictionary::wrap_under_get_rule(dictionary.as_concrete_TypeRef()) }
}

fn parsed_text(plist: &CFDictionary<CFString, CFType>, key: &'static str) -> String {
    plist
        .find(CFString::from_static_string(key))
        .unwrap()
        .downcast::<CFString>()
        .unwrap()
        .to_string()
}

fn parsed_texts(plist: &CFDictionary<CFString, CFType>, key: &'static str) -> Vec<String> {
    let array = plist
        .find(CFString::from_static_string(key))
        .unwrap()
        .downcast::<CFArray>()
        .unwrap();
    array
        .iter()
        // SAFETY: the array holds its items while it lives, which the get rule's retain outlives.
        .map(|item| unsafe { CFType::wrap_under_get_rule(*item) })
        .map(|item| item.downcast::<CFString>().unwrap().to_string())
        .collect()
}

fn parsed_true(plist: &CFDictionary<CFString, CFType>, key: &'static str) -> bool {
    plist
        .find(CFString::from_static_string(key))
        .unwrap()
        .downcast::<CFBoolean>()
        .unwrap()
        .into()
}

#[test]
fn the_plist_runs_the_bundle_s_executable_at_its_load_and_after_a_crash() {
    // Goal: launchd starts a job when it loads it, again after a crash but not after a clean
    // exit, in the user's session, with its output in its log, and its helpers left to end
    // themselves.
    // Method: read the job's plist back through CoreFoundation's parser.
    let home = Home::new("plist");

    let plist = parsed(&job(&home, &["--work"]).plist());

    assert_eq!(parsed_text(&plist, "Label"), LABEL);
    assert_eq!(
        parsed_texts(&plist, "ProgramArguments"),
        [EXECUTABLE, "--work"]
    );
    assert!(parsed_true(&plist, "RunAtLoad"));
    assert!(parsed_true(&plist, "AbandonProcessGroup"));
    let keep_alive = plist
        .find(CFString::from_static_string("KeepAlive"))
        .unwrap()
        .downcast::<CFDictionary>()
        .unwrap();
    // SAFETY: KeepAlive's dictionary holds strings as keys.
    let keep_alive: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_get_rule(keep_alive.as_concrete_TypeRef()) };
    assert!(!parsed_true(&keep_alive, "SuccessfulExit"));
    assert_eq!(parsed_text(&plist, "LimitLoadToSessionType"), "Aqua");
    assert_eq!(parsed_text(&plist, "ProcessType"), "Interactive");
    let log = home.logs().join("dev.example.app.log");
    assert_eq!(
        parsed_text(&plist, "StandardErrorPath"),
        log.to_str().unwrap()
    );
}

#[test]
fn text_xml_gives_a_meaning_comes_back_as_it_was() {
    // Goal: launchd runs a job on exactly the arguments it was given.
    // Method: make a job of an argument that holds XML's special characters, and parse the plist
    // back.
    let home = Home::new("escaped");
    let argument = "/scratch/a & <b> \"c\".files";

    let plist = parsed(&job(&home, &[argument]).plist());

    assert_eq!(
        parsed_texts(&plist, "ProgramArguments"),
        [EXECUTABLE, argument]
    );
}

macro_rules! refused_by_the_plist {
    ($($name:ident: $executable:expr, $argument:expr, $environment:expr, $message:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a plist holds what launchd reads back unchanged, and launchd starts a job
            // in `/`, so a job that cannot be written so is refused rather than run otherwise.
            // Method: make a job of a bundle with the value.
            let home = Home::new(stringify!($name));
            let mut bundle = bundle();
            bundle.executable = PathBuf::from($executable);
            let arguments = vec![$argument.to_owned()];

            let made = Job::running(&bundle, arguments, $environment, &home.logs());

            assert_eq!(made.err(), Some($message.to_owned()));
        }
    )*};
}

refused_by_the_plist! {
    a_relative_executable_is_refused: "scratch/r", "--work", Vec::new(),
        "scratch/r is no absolute path";
    an_argument_with_a_carriage_return_is_refused: EXECUTABLE, "/scratch/r\r", Vec::new(),
        "\"/scratch/r\\r\" holds a control character, which a plist cannot carry";
    an_environment_value_with_a_control_character_is_refused: EXECUTABLE, "--work",
        vec![("THREADS".to_owned(), "6\u{1b}".to_owned())],
        "\"6\\u{1b}\" holds a control character, which a plist cannot carry";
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
fn registering_with_nothing_held_writes_the_plist_and_loads_it() {
    // Goal: a first registration makes the app an agent launchd starts.
    // Method: register into an empty agents' directory.
    let home = Home::new("first");
    let mut launchd = FakeLaunchd::default();
    let agent = job(&home, &["--work"]);

    register(&agent, &home.agents(), &mut launchd).unwrap();

    assert_eq!(
        std::fs::read_to_string(home.plist()).unwrap(),
        agent.plist()
    );
    assert_eq!(launchd.job(LABEL).plist, agent.plist());
    assert!(launchd.job(LABEL).running);
}

#[test]
fn registering_the_same_agent_after_a_quit_starts_it_without_reloading_it() {
    // Goal: an open after a Quit starts the agent again, and an unchanged plist is never
    // reloaded.
    // Method: register, quit the job, register again.
    let home = Home::new("again");
    let mut launchd = FakeLaunchd::default();
    let agent = job(&home, &["--work"]);
    register(&agent, &home.agents(), &mut launchd).unwrap();
    launchd.quit(LABEL);

    register(&agent, &home.agents(), &mut launchd).unwrap();

    assert!(launchd.job(LABEL).running);
    assert_eq!(launchd.loads[LABEL], 1);
}

#[test]
fn registering_a_changed_agent_reloads_it() {
    // Goal: launchd reads a plist only at bootstrap, so a changed agent, such as one of a moved
    // app, is reloaded.
    // Method: register, then register on other files.
    let home = Home::new("changed");
    let mut launchd = FakeLaunchd::default();
    register(&job(&home, &["--work"]), &home.agents(), &mut launchd).unwrap();
    let changed = job(&home, &["--other"]);

    register(&changed, &home.agents(), &mut launchd).unwrap();

    assert_eq!(launchd.job(LABEL).plist, changed.plist());
    assert_eq!(launchd.loads[LABEL], 2);
}

#[test]
fn a_registration_after_a_failed_bootout_ends_with_launchd_running_the_changed_agent() {
    // Goal: a registration interrupted between the bootout and the bootstrap never leaves the
    // plist on disk and the job launchd runs apart for good.
    // Method: fail the bootout of a changed agent's registration, then register it again.
    let home = Home::new("converges");
    let mut launchd = FakeLaunchd::default();
    let old = job(&home, &["--work"]);
    register(&old, &home.agents(), &mut launchd).unwrap();
    let changed = job(&home, &["--other"]);
    launchd.fail_next_bootout();
    let failed = register(&changed, &home.agents(), &mut launchd);

    register(&changed, &home.agents(), &mut launchd).unwrap();

    assert!(failed.is_err());
    assert_eq!(launchd.job(LABEL).plist, changed.plist());
    assert_eq!(
        std::fs::read_to_string(home.plist()).unwrap(),
        changed.plist()
    );
}

#[test]
fn a_registration_with_no_graphical_session_fails_and_writes_nothing() {
    // Goal: where launchd has no session to load the agent in, as over SSH, no plist is left
    // that no session loaded.
    // Method: register with launchd's session missing.
    let home = Home::new("sessionless");
    let mut launchd = FakeLaunchd {
        sessionless: true,
        ..FakeLaunchd::default()
    };

    let registered = register(&job(&home, &["--work"]), &home.agents(), &mut launchd);

    assert_eq!(
        registered.unwrap_err().to_string(),
        "Could not find domain for user gui: 501"
    );
    assert!(!home.plist().exists());
}

#[test]
fn a_registration_beside_another_that_loaded_the_same_agent_succeeds() {
    // Goal: two registrations at once, as an open during the cask's, both end with the agent.
    // Method: let another registration load the same plist just before this one's bootstrap.
    let home = Home::new("raced");
    let mut launchd = FakeLaunchd {
        raced: true,
        ..FakeLaunchd::default()
    };
    let agent = job(&home, &["--work"]);

    register(&agent, &home.agents(), &mut launchd).unwrap();

    assert_eq!(launchd.job(LABEL).plist, agent.plist());
}

macro_rules! replaced_plists {
    ($($name:ident: $bytes:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a file at the plist's path that is no plist of the app's never stops the
            // registration.
            // Method: put the bytes there, then register.
            let home = Home::new(stringify!($name));
            std::fs::create_dir_all(home.agents()).unwrap();
            std::fs::write(home.plist(), $bytes).unwrap();
            let mut launchd = FakeLaunchd::default();
            let agent = job(&home, &["--work"]);

            register(&agent, &home.agents(), &mut launchd).unwrap();

            assert_eq!(std::fs::read_to_string(home.plist()).unwrap(), agent.plist());
        }
    )*};
}

replaced_plists! {
    a_plist_that_is_no_text_is_replaced: [0xff_u8, 0xfe, 0x00];
    a_plist_longer_than_any_the_app_writes_is_replaced:
        vec![b'x'; usize::try_from(PLIST_BYTES_MAX).unwrap() + 1];
}

#[test]
fn registering_leaves_no_file_but_the_plist() {
    // Goal: the file a plist is written through never stays behind.
    // Method: register, then list the agents' directory.
    let home = Home::new("tidy");
    let mut launchd = FakeLaunchd::default();

    register(&job(&home, &["--work"]), &home.agents(), &mut launchd).unwrap();

    let names: Vec<_> = std::fs::read_dir(home.agents())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["dev.example.app.plist"]);
}

#[test]
fn unregistering_unloads_the_agent_and_deletes_its_plist() {
    // Goal: an uninstall leaves nothing for launchd to start.
    // Method: register, then unregister.
    let home = Home::new("unregister");
    let mut launchd = FakeLaunchd::default();
    register(&job(&home, &["--work"]), &home.agents(), &mut launchd).unwrap();

    unregister(&label(), &home.agents(), &mut launchd).unwrap();

    assert!(launchd.jobs.is_empty());
    assert!(!home.plist().exists());
}

#[test]
fn unregistering_an_agent_that_is_not_there_succeeds() {
    // Goal: an uninstall of an app that never became an agent succeeds.
    // Method: unregister into an empty directory.
    let home = Home::new("unregister-nothing");
    let mut launchd = FakeLaunchd::default();

    let unregistered = unregister(&label(), &home.agents(), &mut launchd);

    assert!(unregistered.is_ok());
}

#[test]
fn a_start_removes_the_job_and_the_plists_an_earlier_release_left() {
    // Goal: an update from a release that ran the app as a launchd job leaves nothing for
    // launchd to start, now or at a login.
    // Method: load a job, leave a plist in the login folder, then remove what was left.
    let home = Home::new("earlier");
    let left = home.login_plist_left();
    let mut launchd = FakeLaunchd::default();
    register(&job(&home, &["--work"]), &home.agents(), &mut launchd).unwrap();

    earlier_remove(&label(), &home.agents(), &home.login_agents(), &mut launchd).unwrap();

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

    let removed = earlier_remove(&label(), &home.agents(), &home.login_agents(), &mut launchd);

    assert!(removed.is_ok());
}

#[test]
fn a_job_launchd_keeps_still_loses_the_plist_that_starts_it_at_login() {
    // Goal: a job launchd would not unload is said, and is no reason to leave the app starting
    // at every login.
    // Method: fail the bootout of a loaded job with a plist left in the login folder.
    let home = Home::new("earlier-kept");
    let left = home.login_plist_left();
    let mut launchd = FakeLaunchd::default();
    register(&job(&home, &["--work"]), &home.agents(), &mut launchd).unwrap();
    launchd.fail_next_bootout();

    let removed = earlier_remove(&label(), &home.agents(), &home.login_agents(), &mut launchd);

    assert!(removed.is_err());
    assert!(!left.exists());
}

#[test]
fn the_account_s_home_is_the_one_the_user_logs_in_to() {
    // Goal: the agents' directory is found where launchd reads it.
    // Method: compare the account's home with the HOME this test runs under, which is the
    // account's own.
    let home = super::account_home().unwrap();

    assert_eq!(home, PathBuf::from(std::env::var_os("HOME").unwrap()));
}

#[test]
fn a_log_past_its_bound_is_emptied_and_one_within_it_is_kept() {
    // Goal: the agent's log never grows without bound across its starts.
    // Method: bound a file one byte past the limit and one at it.
    let home = Home::new("log");
    let long = home.0.join("long.log");
    let short = home.0.join("short.log");
    let bound = usize::try_from(LOG_BYTES_MAX).unwrap();
    std::fs::write(&long, vec![b'x'; bound + 1]).unwrap();
    std::fs::write(&short, vec![b'x'; bound]).unwrap();

    for path in [&long, &short] {
        let file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        super::log_bound_descriptor(std::os::fd::AsRawFd::as_raw_fd(&file)).unwrap();
    }

    assert_eq!(std::fs::metadata(long).unwrap().len(), 0);
    assert_eq!(std::fs::metadata(short).unwrap().len(), LOG_BYTES_MAX);
}

#[test]
fn a_log_opened_without_append_takes_its_next_line_at_its_start_once_emptied() {
    // Goal: a writer of the log goes on at the start of the emptied file rather than past the
    // end it had, which would leave the file as long as before.
    // Method: bound a log opened to write at its offset, then write one more byte.
    let home = Home::new("offset-log");
    let path = home.0.join("offset.log");
    let mut log = std::fs::File::create(&path).unwrap();
    log_past_bound(&mut log);

    super::log_bound_descriptor(log.as_raw_fd()).unwrap();
    io::Write::write_all(&mut log, b"y").unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), b"y");
}

#[gpui::test]
fn a_log_that_passes_its_bound_while_the_agent_runs_is_emptied_at_each_interval(
    cx: &mut gpui::TestAppContext,
) {
    // Goal: the agent's log stays bounded however long the agent runs, since each window the
    // user opens writes to it.
    // Method: keep a log bounded, and grow it one byte past the bound in each of two intervals.
    let home = Home::new("running-log");
    let path = home.0.join("running.log");
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    cx.update(|cx| super::log_bound_keep_descriptors(cx, [log.as_raw_fd()]));
    cx.run_until_parked();

    log_past_bound(&mut log);
    cx.executor().advance_clock(LOG_BOUND_INTERVAL);
    cx.run_until_parked();
    let first = std::fs::metadata(&path).unwrap().len();
    log_past_bound(&mut log);
    cx.executor().advance_clock(LOG_BOUND_INTERVAL);
    cx.run_until_parked();

    assert_eq!(first, 0);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
}

#[test]
fn output_macos_gave_nowhere_to_go_is_written_to_the_log() {
    // Goal: what an app Launch Services started says of itself can be read afterwards, since
    // macOS discards its standard output and error.
    // Method: open the log over two descriptors that discard, and write through each.
    let home = Home::new("opened-log");
    let path = home.0.join("app.log");
    let discard = || std::fs::File::options().write(true).open("/dev/null");
    let mut discarded = [discard().unwrap(), discard().unwrap()];
    let descriptors = [discarded[0].as_raw_fd(), discarded[1].as_raw_fd()];

    let opened = super::log_open_descriptors(&path, descriptors).unwrap();
    io::Write::write_all(&mut discarded[0], b"a").unwrap();
    io::Write::write_all(&mut discarded[1], b"b").unwrap();

    assert!(opened);
    assert_eq!(std::fs::read(&path).unwrap(), b"ab");
}

#[test]
fn output_that_goes_somewhere_is_left_where_it_goes() {
    // Goal: a start from a terminal, or with its output sent to a file, keeps its output there.
    // Method: open the log over a descriptor on a file, and write through it.
    let home = Home::new("kept-output");
    let path = home.0.join("app.log");
    let kept_path = home.0.join("kept.txt");
    let mut kept = std::fs::File::create(&kept_path).unwrap();

    let opened = super::log_open_descriptors(&path, [kept.as_raw_fd()]).unwrap();
    io::Write::write_all(&mut kept, b"a").unwrap();

    assert!(!opened);
    assert_eq!(std::fs::read(&kept_path).unwrap(), b"a");
    assert!(!path.exists());
}

/// Writes one byte more than the log keeps to `log`.
fn log_past_bound(log: &mut std::fs::File) {
    let bytes = vec![b'x'; usize::try_from(LOG_BYTES_MAX).unwrap() + 1];
    io::Write::write_all(log, &bytes).unwrap();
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
