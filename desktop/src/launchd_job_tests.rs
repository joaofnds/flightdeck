use std::path::PathBuf;

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::propertylist::{CFPropertyList, create_with_data};
use core_foundation::string::CFString;

use super::super::tests::{FakeLaunchd, Home, LABEL, label};
use super::{Job, PLIST_BYTES_MAX, register};
use crate::app_bundle::Bundle;

const EXECUTABLE: &str = "/Applications/Example.app/Contents/MacOS/example";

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

#[test]
fn registering_with_nothing_held_writes_the_plist_and_loads_it() {
    // Goal: a first registration has launchd run the job.
    // Method: register into an empty directory.
    let home = Home::new("first");
    let mut launchd = FakeLaunchd::default();
    let job = job(&home, &["--work"]);

    register(&job, &home.plists(), &mut launchd).unwrap();

    assert_eq!(std::fs::read_to_string(home.plist()).unwrap(), job.plist());
    assert_eq!(launchd.job(LABEL).plist, job.plist());
    assert!(launchd.job(LABEL).running);
}

#[test]
fn registering_the_same_job_after_it_ended_starts_it_without_reloading_it() {
    // Goal: a registration of a job that ended cleanly starts it again, and an unchanged plist
    // is never reloaded.
    // Method: register, end the job cleanly, register again.
    let home = Home::new("again");
    let mut launchd = FakeLaunchd::default();
    let job = job(&home, &["--work"]);
    register(&job, &home.plists(), &mut launchd).unwrap();
    launchd.quit(LABEL);

    register(&job, &home.plists(), &mut launchd).unwrap();

    assert!(launchd.job(LABEL).running);
    assert_eq!(launchd.loads[LABEL], 1);
}

#[test]
fn registering_a_changed_job_reloads_it() {
    // Goal: launchd reads a plist only at bootstrap, so a changed job, such as one of a moved
    // executable, is reloaded.
    // Method: register, then register on other arguments.
    let home = Home::new("changed");
    let mut launchd = FakeLaunchd::default();
    register(&job(&home, &["--work"]), &home.plists(), &mut launchd).unwrap();
    let changed = job(&home, &["--other"]);

    register(&changed, &home.plists(), &mut launchd).unwrap();

    assert_eq!(launchd.job(LABEL).plist, changed.plist());
    assert_eq!(launchd.loads[LABEL], 2);
}

#[test]
fn a_registration_after_a_failed_bootout_ends_with_launchd_running_the_changed_job() {
    // Goal: a registration interrupted between the bootout and the bootstrap never leaves the
    // plist on disk and the job launchd runs apart for good.
    // Method: fail the bootout of a changed job's registration, then register it again.
    let home = Home::new("converges");
    let mut launchd = FakeLaunchd::default();
    let old = job(&home, &["--work"]);
    register(&old, &home.plists(), &mut launchd).unwrap();
    let changed = job(&home, &["--other"]);
    launchd.fail_next_bootout();
    let failed = register(&changed, &home.plists(), &mut launchd);

    register(&changed, &home.plists(), &mut launchd).unwrap();

    assert!(failed.is_err());
    assert_eq!(launchd.job(LABEL).plist, changed.plist());
    assert_eq!(
        std::fs::read_to_string(home.plist()).unwrap(),
        changed.plist()
    );
}

#[test]
fn a_registration_with_no_graphical_session_fails_and_writes_nothing() {
    // Goal: where launchd has no session to load the job in, as over SSH, no plist is left
    // that no session loaded.
    // Method: register with launchd's session missing.
    let home = Home::new("sessionless");
    let mut launchd = FakeLaunchd::sessionless();

    let registered = register(&job(&home, &["--work"]), &home.plists(), &mut launchd);

    assert_eq!(
        registered.unwrap_err().to_string(),
        "Could not find domain for user gui: 501"
    );
    assert!(!home.plist().exists());
}

#[test]
fn a_registration_beside_another_that_loaded_the_same_job_succeeds() {
    // Goal: two registrations at once both end with the job.
    // Method: let another registration load the same plist just before this one's bootstrap.
    let home = Home::new("raced");
    let mut launchd = FakeLaunchd::raced();
    let job = job(&home, &["--work"]);

    register(&job, &home.plists(), &mut launchd).unwrap();

    assert_eq!(launchd.job(LABEL).plist, job.plist());
}

macro_rules! replaced_plists {
    ($($name:ident: $bytes:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a file at the plist's path that is no plist of the app's never stops the
            // registration.
            // Method: put the bytes there, then register.
            let home = Home::new(stringify!($name));
            std::fs::create_dir_all(home.plists()).unwrap();
            std::fs::write(home.plist(), $bytes).unwrap();
            let mut launchd = FakeLaunchd::default();
            let job = job(&home, &["--work"]);

            register(&job, &home.plists(), &mut launchd).unwrap();

            assert_eq!(std::fs::read_to_string(home.plist()).unwrap(), job.plist());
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
    // Method: register, then list the plists' directory.
    let home = Home::new("tidy");
    let mut launchd = FakeLaunchd::default();

    register(&job(&home, &["--work"]), &home.plists(), &mut launchd).unwrap();

    let names: Vec<_> = std::fs::read_dir(home.plists())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["dev.example.app.plist"]);
}
