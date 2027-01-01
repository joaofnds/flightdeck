use std::collections::BTreeMap;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::propertylist::{CFPropertyList, create_with_data};
use core_foundation::string::CFString;

use super::alert::{Alerting, Choice};
use super::bundle::Bundle;
use super::handover::{Asking, Reply};
use super::{
    Act, Agent, LOG_BOUND_INTERVAL, LOG_BYTES_MAX, Label, Launch, Launchd, Observed, Reach,
    Request, Run, register, start_failed, unregister,
};

/// launchd as a map of the jobs it holds, each with the plist text it read at its bootstrap and
/// whether it runs, answering as `launchctl` does: a bootstrap of a job it holds fails, and so do
/// a bootout and a kickstart of one it does not hold. Seeds make it fail as launchd can.
#[derive(Default)]
struct FakeLaunchd {
    jobs: BTreeMap<String, Job>,
    /// Bootouts still to fail, as one past its limit does.
    bootouts_failing: u32,
    /// Whether the user's graphical session is missing, as over SSH, where every call fails.
    sessionless: bool,
    /// Whether another registration loads the same plist just before this one's bootstrap.
    raced: bool,
    /// How many times each label's plist was loaded, across its bootouts.
    loads: BTreeMap<String, u32>,
}

struct Job {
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

    fn job(&self, label: &str) -> &Job {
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
            Job {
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

/// An agent that replies to the request it hears as its `replying_at`th, or never, each wait
/// taking its whole limit.
struct FakeAgent {
    asks: u32,
    replying_at: Option<(u32, Reply)>,
}

impl Asking for FakeAgent {
    fn ask(&mut self) {
        self.asks += 1;
    }

    fn reply_within(&mut self, _limit: Duration) -> Option<Reply> {
        self.replying_at
            .and_then(|(ask, reply)| (self.asks >= ask).then_some(reply))
    }

    fn waited(&self) -> Duration {
        super::handover::ASK_INTERVAL.saturating_mul(self.asks)
    }
}

/// The alerts shown, and the choice the user makes at each that waits.
struct FakeAlerting {
    shown: Vec<String>,
    choosing: io::Result<Choice>,
}

impl FakeAlerting {
    fn choosing(choice: Choice) -> Self {
        Self {
            shown: Vec::new(),
            choosing: Ok(choice),
        }
    }
}

impl Alerting for FakeAlerting {
    fn alert(&mut self, header: &str, message: &str, _: &str, _: &str) -> io::Result<Choice> {
        self.shown.push(format!("{header}: {message}"));
        match &self.choosing {
            Ok(choice) => Ok(*choice),
            Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
        }
    }

    fn notice(&mut self, header: &str, message: &str) -> io::Result<()> {
        self.shown.push(format!("{header}: {message}"));
        Ok(())
    }
}

/// A home folder of its own, with the agents' directory, the folder launchd loads agents from at
/// login and the logs in it, removed with the test.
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

    /// Puts a plist of the agent where launchd loads it at login, as a release before this one
    /// registered it.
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

fn bundle(release: bool) -> Bundle {
    Bundle {
        label: label(),
        release,
        executable: PathBuf::from(EXECUTABLE),
        environment: vec![("THREADS".to_owned(), "6".to_owned())],
    }
}

fn agent(home: &Home, files: Option<&Path>) -> Agent {
    let observed = files.map(|files| observed(files, None));
    Agent::new(&bundle(false), observed.as_ref(), &home.logs()).unwrap()
}

fn observed(files: &Path, control: Option<&Path>) -> Observed {
    Observed {
        files: files.to_owned(),
        control: control.map(Path::to_owned),
    }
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
fn the_plist_runs_the_bundle_s_executable_as_the_agent_at_its_load_and_after_a_crash() {
    // Goal: launchd starts the agent when it loads it, again after a crash but not after a Quit,
    // in the user's session, with the bundle's environment, its output in its log, and its
    // helpers left to end themselves.
    // Method: read the agent's plist back through CoreFoundation's parser.
    let home = Home::new("plist");

    let plist = parsed(&agent(&home, None).plist());

    assert_eq!(parsed_text(&plist, "Label"), LABEL);
    assert_eq!(
        parsed_texts(&plist, "ProgramArguments"),
        [EXECUTABLE, "--agent"]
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
fn a_job_of_the_bundle_runs_its_arguments_the_way_launchd_runs_the_agent() {
    // Goal: what a trial measures as such a job is what the app takes as its agent.
    // Method: write the two plists, which may differ only in the argument.
    let home = Home::new("job");
    let agent = agent(&home, None).plist();

    let job = Agent::running(&bundle(false), vec!["--work".to_owned()], &home.logs()).unwrap();

    assert_eq!(job.plist(), agent.replace("--agent", "--work"));
}

#[test]
fn files_and_text_xml_gives_a_meaning_come_back_as_they_were() {
    // Goal: launchd runs the agent on exactly the files and paths it was given.
    // Method: register files whose path holds XML's special characters, and parse the plist
    // back.
    let home = Home::new("escaped");
    let files = Path::new("/scratch/a & <b> \"c\".files");

    let plist = parsed(&agent(&home, Some(files)).plist());

    assert_eq!(
        parsed_texts(&plist, "ProgramArguments"),
        [
            EXECUTABLE,
            "--agent",
            "--files",
            "/scratch/a & <b> \"c\".files"
        ]
    );
}

#[test]
fn an_agent_registered_with_a_socket_takes_commands_on_it() {
    // Goal: launchd starts a test build's agent on the socket its registration named, after a
    // crash as at first, so one check drives it through its life.
    // Method: register files and a socket, and parse the plist back.
    let home = Home::new("socket");
    let observed = observed(Path::new("/scratch/f"), Some(Path::new("/scratch/s")));

    let agent = Agent::new(&bundle(false), Some(&observed), &home.logs()).unwrap();

    assert_eq!(
        parsed_texts(&parsed(&agent.plist()), "ProgramArguments"),
        [
            EXECUTABLE,
            "--agent",
            "--files",
            "/scratch/f",
            "--control",
            "/scratch/s"
        ]
    );
}

macro_rules! refused_by_the_plist {
    ($($name:ident: $files:expr, $environment:expr, $message:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a plist holds what launchd reads back unchanged, an absolute path from `/`,
            // so an agent that cannot be written so is refused rather than run elsewhere.
            // Method: make an agent of a bundle with the value.
            let home = Home::new(stringify!($name));
            let mut bundle = bundle(false);
            bundle.environment = $environment;

            let observed = observed(Path::new($files), None);
            let made = Agent::new(&bundle, Some(&observed), &home.logs());

            assert_eq!(made.err(), Some($message.to_owned()));
        }
    )*};
}

refused_by_the_plist! {
    relative_files_are_refused: "scratch/r", Vec::new(),
        "scratch/r is no absolute path";
    files_with_a_carriage_return_are_refused: "/scratch/r\r", Vec::new(),
        "\"/scratch/r\\r\" holds a control character, which a plist cannot carry";
    an_environment_value_with_a_control_character_is_refused: "/scratch/r",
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
    let agent = agent(&home, None);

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
    let agent = agent(&home, None);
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
    register(&agent(&home, None), &home.agents(), &mut launchd).unwrap();
    let changed = agent(&home, Some(Path::new("/scratch/r")));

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
    let old = agent(&home, None);
    register(&old, &home.agents(), &mut launchd).unwrap();
    let changed = agent(&home, Some(Path::new("/scratch/r")));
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

    let registered = register(&agent(&home, None), &home.agents(), &mut launchd);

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
    let agent = agent(&home, None);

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
            let agent = agent(&home, None);

            register(&agent, &home.agents(), &mut launchd).unwrap();

            assert_eq!(std::fs::read_to_string(home.plist()).unwrap(), agent.plist());
        }
    )*};
}

replaced_plists! {
    a_plist_that_is_no_text_is_replaced: [0xff_u8, 0xfe, 0x00];
    a_plist_longer_than_any_the_app_writes_is_replaced:
        vec![b'x'; usize::try_from(super::PLIST_BYTES_MAX).unwrap() + 1];
}

#[test]
fn registering_leaves_no_file_but_the_plist() {
    // Goal: the file a plist is written through never stays behind.
    // Method: register, then list the agents' directory.
    let home = Home::new("tidy");
    let mut launchd = FakeLaunchd::default();

    register(&agent(&home, None), &home.agents(), &mut launchd).unwrap();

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
    register(&agent(&home, None), &home.agents(), &mut launchd).unwrap();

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

macro_rules! launches {
    ($($name:ident: $request:expr, $bare:expr, $bundled:expr => $expected:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: only a plain open of the bundle hands over to the agent, and a launch that
            // asks for anything else, such as files or a page, runs in place and leaves
            // the agent as it was.
            // Method: decide the launch.
            let bundle = $bundled.then(|| bundle(false));

            let launch = Launch::of($request, $bare, None, bundle);

            assert_eq!(launched(&launch), $expected, "{launch:?}");
        }
    )*};
}

/// What `launch` does, in words.
fn launched(launch: &Result<Launch, String>) -> &'static str {
    match launch {
        Ok(Launch::InPlace) => "in place",
        Ok(Launch::Agent(_)) => "agent",
        Ok(Launch::Act(Act::HandOver(_))) => "hand over",
        Ok(Launch::Act(Act::Register(_, None))) => "register",
        Ok(Launch::Act(Act::Register(_, Some(_)))) => "register on files",
        Ok(Launch::Act(Act::Unregister(_))) => "unregister",
        Err(_) => "refused",
    }
}

launches! {
    a_plain_open_of_the_bundle_hands_over: None, true, true => "hand over";
    an_open_that_names_an_argument_runs_in_place: None, false, true => "in place";
    a_launch_from_outside_a_bundle_runs_in_place: None, true, false => "in place";
    the_agent_runs_as_the_agent: Some(Request::Run), false, true => "agent";
    a_registration_registers: Some(Request::Register), false, true => "register";
    an_unregistration_unregisters: Some(Request::Unregister), false, true => "unregister";
    the_agent_outside_a_bundle_is_refused: Some(Request::Run), false, false => "refused";
}

/// Hands over from a plain open of `bundle` with `launchd` and an agent that replies `reply`.
fn handed_over(
    home: &Home,
    bundle: Bundle,
    launchd: &mut FakeLaunchd,
    reply: Option<(u32, Reply)>,
    alerting: &mut FakeAlerting,
) -> Result<Run, String> {
    acted(home, Act::HandOver(bundle), launchd, reply, alerting)
}

/// Carries out `act` with `launchd` and an agent that replies `reply`.
fn acted(
    home: &Home,
    act: Act,
    launchd: &mut FakeLaunchd,
    reply: Option<(u32, Reply)>,
    alerting: &mut FakeAlerting,
) -> Result<Run, String> {
    let reach = Reach {
        launchd,
        agents: &home.agents(),
        login_agents: &home.login_agents(),
        logs: &home.logs(),
        asking: |_label: &Label| FakeAgent {
            asks: 0,
            replying_at: reply,
        },
        alerting,
    };
    super::act(act, reach)
}

macro_rules! login_plists {
    ($($name:ident: $act:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: the agent never starts at login. A plist left where launchd loads agents at
            // login, as an earlier release registered it, is deleted by the next open, the next
            // registration and an unregistration, and the agent's own plist is written
            // elsewhere.
            // Method: leave a plist in the login folder, then act.
            let home = Home::new(stringify!($name));
            let left = home.login_plist_left();
            let mut launchd = FakeLaunchd::default();
            let mut alerting = FakeAlerting::choosing(Choice::Default);

            acted(&home, $act, &mut launchd, Some((1, Reply::Shown)), &mut alerting).unwrap();

            assert!(!left.exists());
            assert_eq!(std::fs::read_dir(home.login_agents()).unwrap().count(), 0);
        }
    )*};
}

login_plists! {
    an_open_deletes_a_plist_left_at_login: Act::HandOver(bundle(true));
    a_registration_deletes_a_plist_left_at_login: Act::Register(bundle(true), None);
    an_unregistration_deletes_a_plist_left_at_login: Act::Unregister(bundle(true));
}

#[test]
fn a_plain_open_of_the_release_registers_its_agent_and_hands_over() {
    // Goal: a first open after a drag install makes the app an agent with no installer, and
    // the opened app exits once the agent's window is up.
    // Method: hand over from the release's bundle with nothing registered.
    let home = Home::new("release-open");
    let mut launchd = FakeLaunchd::default();
    let mut alerting = FakeAlerting::choosing(Choice::Default);

    let run = handed_over(
        &home,
        bundle(true),
        &mut launchd,
        Some((1, Reply::Shown)),
        &mut alerting,
    );

    assert_eq!(run, Ok(Run::Nothing));
    let plist = parsed(&launchd.job(LABEL).plist);
    assert_eq!(
        parsed_texts(&plist, "ProgramArguments"),
        [EXECUTABLE, "--agent"]
    );
}

#[test]
fn a_plain_open_of_a_build_with_no_agent_runs_in_place_and_registers_nothing() {
    // Goal: opening a build never leaves a job nobody asked for.
    // Method: hand over from a build's bundle with nothing registered.
    let home = Home::new("build-open");
    let mut launchd = FakeLaunchd::default();
    let mut alerting = FakeAlerting::choosing(Choice::Default);

    let run = handed_over(&home, bundle(false), &mut launchd, None, &mut alerting);

    assert_eq!(run, Ok(Run::InPlace));
    assert!(launchd.jobs.is_empty());
    assert!(!home.plist().exists());
}

#[test]
fn a_plain_open_of_a_build_whose_agent_was_quit_starts_it_and_hands_over() {
    // Goal: an open after a Quit brings a registered agent back with its window.
    // Method: register a build's agent, quit it, then hand over from a plain open.
    let home = Home::new("build-quit");
    let mut launchd = FakeLaunchd::default();
    let registered = agent(&home, Some(Path::new("/scratch/r")));
    register(&registered, &home.agents(), &mut launchd).unwrap();
    launchd.quit(LABEL);
    let mut alerting = FakeAlerting::choosing(Choice::Default);

    let run = handed_over(
        &home,
        bundle(false),
        &mut launchd,
        Some((2, Reply::Shown)),
        &mut alerting,
    );

    assert_eq!(run, Ok(Run::Nothing));
    assert!(launchd.job(LABEL).running);
    assert_eq!(launchd.job(LABEL).plist, registered.plist());
}

#[test]
fn a_failed_registration_of_the_release_leaves_the_window_to_open_in_place() {
    // Goal: the user gets a window even where the agent cannot be brought up.
    // Method: hand over from the release's bundle with launchd's session missing.
    let home = Home::new("release-sessionless");
    let mut launchd = FakeLaunchd {
        sessionless: true,
        ..FakeLaunchd::default()
    };
    let mut alerting = FakeAlerting::choosing(Choice::Default);

    let run = handed_over(&home, bundle(true), &mut launchd, None, &mut alerting);

    assert_eq!(run, Ok(Run::InPlace));
}

#[test]
fn an_agent_that_never_replies_ends_the_open_with_an_alert_naming_its_log() {
    // Goal: an open whose agent never answers tells the user where to look, rather than ending
    // with nothing on screen.
    // Method: hand over to an agent that never replies.
    let home = Home::new("silent");
    let mut launchd = FakeLaunchd::default();
    let mut alerting = FakeAlerting::choosing(Choice::Default);

    let run = handed_over(&home, bundle(true), &mut launchd, None, &mut alerting);

    let message = format!(
        "Its agent did not answer within 30 s. What the agent wrote is in {}.",
        home.logs().join("dev.example.app.log").display()
    );
    assert_eq!(run, Err(message.clone()));
    assert_eq!(
        alerting.shown,
        [format!("Flightdeck could not open: {message}")]
    );
}

#[test]
fn an_agent_that_could_not_show_its_window_ends_the_open_without_a_second_alert() {
    // Goal: the agent shows the user why its window failed, so the opened app adds no alert.
    // Method: hand over to an agent that replies failed.
    let home = Home::new("failed");
    let mut launchd = FakeLaunchd::default();
    let mut alerting = FakeAlerting::choosing(Choice::Default);

    let run = handed_over(
        &home,
        bundle(true),
        &mut launchd,
        Some((1, Reply::Failed)),
        &mut alerting,
    );

    assert_eq!(
        run,
        Err("Flightdeck's agent dev.example.app could not show its window".to_owned())
    );
    assert!(alerting.shown.is_empty());
}

#[test]
fn an_agent_that_cannot_start_shows_why_and_quits_where_the_user_quits() {
    // Goal: a failing start is seen, and a Quit exits cleanly, which launchd leaves stopped.
    // Method: fail a start and choose Quit.
    let mut alerting = FakeAlerting::choosing(Choice::Default);

    let ended = start_failed("the recording is refused", &mut alerting);

    assert_eq!(ended, Ok(()));
    assert_eq!(
        alerting.shown,
        ["Flightdeck could not start: the recording is refused"]
    );
}

#[test]
fn an_agent_that_cannot_start_fails_where_the_user_tries_again() {
    // Goal: Try Again fails the start, which launchd follows with another once its throttle
    // has passed.
    // Method: fail a start and choose Try Again.
    let mut alerting = FakeAlerting::choosing(Choice::Alternate);

    let ended = start_failed("the recording is refused", &mut alerting);

    assert_eq!(ended, Err("the recording is refused".to_owned()));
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

#[test]
fn the_bundle_s_environment_comes_sorted_whatever_the_dictionary_s_order() {
    // Goal: an unchanged bundle writes the same plist, so its agent is never reloaded.
    // Method: read an environment dictionary of several names.
    let pairs = [("ZED", "1"), ("ALPHA", "2"), ("MIDDLE", "3")]
        .map(|(name, value)| (CFString::new(name), CFString::new(value)));
    let dictionary = CFDictionary::from_CFType_pairs(&pairs);

    let environment = super::bundle::main_environment_pairs(&dictionary.to_untyped()).unwrap();

    assert_eq!(
        environment,
        [("ALPHA", "2"), ("MIDDLE", "3"), ("ZED", "1")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
    );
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
