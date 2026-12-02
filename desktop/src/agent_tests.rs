use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use super::{Agent, Launch, Launchd, register, unregister};

/// launchd as a map of the jobs it holds, each with the plist text it read at its bootstrap,
/// answering as `launchctl` does: a bootstrap of a job it holds fails, and so do a bootout and
/// a kickstart of one it does not hold.
#[derive(Default)]
struct FakeLaunchd {
    jobs: BTreeMap<String, Job>,
}

struct Job {
    plist: String,
    starts: u32,
}

impl Launchd for FakeLaunchd {
    fn holds(&self, label: &str) -> io::Result<bool> {
        Ok(self.jobs.contains_key(label))
    }

    fn bootstrap(&mut self, plist: &Path) -> io::Result<()> {
        let text = std::fs::read_to_string(plist)?;
        let label = plist.file_stem().unwrap().to_str().unwrap().to_owned();
        if self.jobs.contains_key(&label) {
            return Err(io::Error::other("Bootstrap failed: 5: Input/output error"));
        }
        self.jobs.insert(
            label,
            Job {
                plist: text,
                starts: 1,
            },
        );
        Ok(())
    }

    fn bootout(&mut self, label: &str) -> io::Result<()> {
        match self.jobs.remove(label) {
            Some(_) => Ok(()),
            None => Err(io::Error::other("Boot-out failed: 3: No such process")),
        }
    }

    fn kickstart(&mut self, label: &str) -> io::Result<()> {
        match self.jobs.get_mut(label) {
            Some(job) => {
                job.starts += 1;
                Ok(())
            }
            None => Err(io::Error::other("Could not find service")),
        }
    }
}

/// A directory of launch agents of its own, removed with the test.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("flightdeck-agent-{name}-{}", std::process::id()));
        if path.exists() {
            std::fs::remove_dir_all(&path).unwrap();
        }
        Self(path.join("LaunchAgents"))
    }

    fn plist(&self) -> PathBuf {
        self.0.join("dev.example.app.plist")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let parent = self.0.parent().unwrap();
        if let Err(error) = std::fs::remove_dir_all(parent) {
            assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
        }
    }
}

const DOCTYPE: &str = "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
                       \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">";

fn agent(recording: Option<&Path>) -> Agent {
    Agent::new(
        "dev.example.app",
        Path::new("/Applications/Example.app/Contents/MacOS/example"),
        recording,
        vec![("THREADS".to_owned(), "6".to_owned())],
    )
    .unwrap()
}

#[test]
fn the_plist_starts_the_bundle_s_executable_as_the_agent_at_login_and_after_a_crash() {
    // Goal: the plist names the executable by its absolute path with `--agent`, carries the
    // bundle's environment, starts at load and again after an exit other than a clean one, in
    // the user's graphical session.
    // Method: compose the plist of an agent with no recording of its own.
    let agent = agent(None);

    let plist = agent.plist();

    assert_eq!(
        plist,
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
{DOCTYPE}
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>dev.example.app</string>
	<key>ProgramArguments</key>
	<array>
		<string>/Applications/Example.app/Contents/MacOS/example</string>
		<string>--agent</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
		<key>THREADS</key>
		<string>6</string>
	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#
        )
    );
}

#[test]
fn the_plist_names_the_recording_the_opening_launch_named_and_escapes_its_text() {
    // Goal: an agent registered by a launch that named its recording records that recording,
    // and text with XML's own characters stays the text it was.
    // Method: compose the plist of an agent whose recording path holds `&` and `<`.
    let agent = agent(Some(Path::new("/scratch/a&b<c")));

    let plist = agent.plist();

    assert!(plist.contains(
        "\t\t<string>--agent</string>\n\
         \t\t<string>--recording</string>\n\
         \t\t<string>/scratch/a&amp;b&lt;c</string>\n\
         \t\t<string>--start-collector</string>\n\
         \t</array>"
    ));
}

#[test]
fn a_label_that_is_no_bundle_identifier_is_refused() {
    // Goal: the label names a file and a launchd service, so it holds only what a bundle
    // identifier may.
    // Method: make agents labeled with a slash, with nothing and with a space.
    let executable = Path::new("/Applications/Example.app/Contents/MacOS/example");

    let refused = ["dev/example", "", "dev example"]
        .map(|label| Agent::new(label, executable, None, Vec::new()).is_err());

    assert_eq!(refused, [true, true, true]);
}

#[test]
fn registering_where_launchd_holds_no_agent_writes_the_plist_and_bootstraps_it() {
    // Goal: a first open makes the app an agent with no installer.
    // Method: register into an empty directory with a launchd that holds nothing.
    let directory = Directory::new("first");
    let mut launchd = FakeLaunchd::default();

    register(&agent(None), &directory.0, &mut launchd).unwrap();

    let written = std::fs::read_to_string(directory.plist()).unwrap();
    assert_eq!(written, agent(None).plist());
    assert_eq!(launchd.jobs["dev.example.app"].plist, written);
}

#[test]
fn registering_an_agent_launchd_holds_unchanged_starts_it_and_leaves_its_plist() {
    // Goal: an open after a Quit starts the agent again without reloading it.
    // Method: register twice; the second finds the job and the plist as the first left them.
    let directory = Directory::new("again");
    let mut launchd = FakeLaunchd::default();
    register(&agent(None), &directory.0, &mut launchd).unwrap();
    let modified = std::fs::metadata(directory.plist())
        .unwrap()
        .modified()
        .unwrap();

    register(&agent(None), &directory.0, &mut launchd).unwrap();

    assert_eq!(launchd.jobs["dev.example.app"].starts, 2);
    let after = std::fs::metadata(directory.plist())
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(after, modified);
}

#[test]
fn registering_a_changed_agent_reloads_it_from_its_new_plist() {
    // Goal: launchd reads a plist only at bootstrap, so a moved app or another recording
    // takes effect only through a bootout and a bootstrap.
    // Method: register an agent, then one that names a recording.
    let directory = Directory::new("changed");
    let mut launchd = FakeLaunchd::default();
    register(&agent(None), &directory.0, &mut launchd).unwrap();
    let changed = agent(Some(Path::new("/scratch/recording")));

    register(&changed, &directory.0, &mut launchd).unwrap();

    assert_eq!(launchd.jobs["dev.example.app"].plist, changed.plist());
    assert_eq!(launchd.jobs["dev.example.app"].starts, 1);
}

#[test]
fn registering_where_launchd_holds_the_agent_but_its_plist_is_gone_writes_it_again() {
    // Goal: a plist deleted under a loaded job comes back, so the agent still starts at login.
    // Method: register, delete the plist, register again.
    let directory = Directory::new("deleted");
    let mut launchd = FakeLaunchd::default();
    register(&agent(None), &directory.0, &mut launchd).unwrap();
    std::fs::remove_file(directory.plist()).unwrap();

    register(&agent(None), &directory.0, &mut launchd).unwrap();

    assert_eq!(
        std::fs::read_to_string(directory.plist()).unwrap(),
        agent(None).plist()
    );
    assert_eq!(launchd.jobs["dev.example.app"].plist, agent(None).plist());
}

#[test]
fn unregistering_boots_the_agent_out_and_deletes_its_plist() {
    // Goal: an uninstall leaves no agent to start at login.
    // Method: register, then unregister.
    let directory = Directory::new("unregister");
    let mut launchd = FakeLaunchd::default();
    register(&agent(None), &directory.0, &mut launchd).unwrap();

    unregister("dev.example.app", &directory.0, &mut launchd).unwrap();

    assert!(launchd.jobs.is_empty());
    assert!(!directory.plist().exists());
}

#[test]
fn unregistering_where_there_is_no_agent_succeeds() {
    // Goal: an uninstall of an app that never became an agent, or one run twice, succeeds.
    // Method: unregister into a directory that does not exist, with a launchd holding nothing.
    let directory = Directory::new("nothing");
    let mut launchd = FakeLaunchd::default();

    let result = unregister("dev.example.app", &directory.0, &mut launchd);

    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn a_launch_of_the_user_s_own_window_from_the_bundle_hands_over_to_the_agent() {
    // Goal: every running app is launchd's: the bundled app's own window is the agent's, and
    // everything else runs in place.
    // Method: decide the launch for each combination of mode, window and bundle.
    let cases = [
        (None, true, true, Launch::HandOver),
        (None, true, false, Launch::InPlace),
        (None, false, true, Launch::InPlace),
        (Some(super::Mode::Run), true, true, Launch::Agent),
        (Some(super::Mode::Register), true, true, Launch::Register),
        (
            Some(super::Mode::Unregister),
            false,
            true,
            Launch::Unregister,
        ),
    ];

    let decided = cases.map(|(mode, personal, bundled, _)| Launch::of(mode, personal, bundled));

    assert_eq!(decided, cases.map(|(_, _, _, launch)| launch));
}
