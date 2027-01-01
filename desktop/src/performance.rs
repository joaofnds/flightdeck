/// The page a live window opens on when neither `--page` nor the user chose one.
pub const DEFAULT_PAGE: &str = "simple";

pub struct Options {
    /// The recording `--files` names, which the launch records into in place of the user's own.
    pub files: Option<std::path::PathBuf>,
    #[cfg(feature = "automation")]
    pub process_history: bool,
    /// The folder `--preferences` names, which the launch keeps what the user sets in. None keeps
    /// it nowhere where the launch names files.
    pub preferences: Option<std::path::PathBuf>,
    /// The page `--page` named, which opens over the page the user left open.
    pub named_page: Option<String>,
    /// The minutes `--minutes` named, if any.
    pub named_minutes: Option<u16>,
    pub seconds: Option<u32>,
    /// The control socket an automation build listens on, with its window hidden.
    pub control: Option<std::path::PathBuf>,
    /// The text whose stated seconds an automation build shows as they pass, in place of the Mac's.
    pub play: Option<std::path::PathBuf>,
    /// What the launch asks of the app's launch agent, if anything.
    pub agent: Option<crate::agent::Request>,
    /// Whether the launch named no argument, as an open from Finder or the Dock does, so it asks
    /// for the user's own window and nothing else.
    pub bare: bool,
    /// Whether the launch starts with its window closed, as an app that comes back after a crash
    /// does, recording until the user asks for the window.
    pub closed: bool,
}

impl Options {
    /// The page `--page` named, else the default page.
    pub fn page(&self) -> &str {
        self.named_page.as_deref().unwrap_or(DEFAULT_PAGE)
    }

    /// The arguments of the start that brings this launch's app back after a crash, with its
    /// window closed: none where the launch asked for anything but the user's own window or such
    /// a start, since what it asked for is over with its window. Launch Services starts an app in
    /// `/`, so each path is named from the root.
    pub fn closed_arguments(&self) -> std::io::Result<Option<Vec<std::ffi::OsString>>> {
        if !self.bare && !self.closed {
            return Ok(None);
        }

        let mut arguments = Vec::with_capacity(5);
        if let Some(files) = &self.files {
            arguments.extend(["--files".into(), files.clone().into_os_string()]);
        }
        if let Some(control) = &self.control {
            let control = std::path::absolute(control)?;
            arguments.extend(["--control".into(), control.into_os_string()]);
        }
        arguments.push("--closed".into());
        Ok(Some(arguments))
    }

    pub fn parse() -> Result<Self, Box<dyn std::error::Error>> {
        let arguments: Vec<_> = std::env::args().skip(1).take(21).collect();
        Self::parse_arguments(&arguments)
    }

    pub(crate) fn parse_arguments(
        arguments: &[String],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut options = Self {
            files: None,
            #[cfg(feature = "automation")]
            process_history: false,
            preferences: None,
            named_page: None,
            named_minutes: None,
            seconds: None,
            control: None,
            play: None,
            agent: None,
            bare: arguments.is_empty(),
            closed: false,
        };
        if arguments.len() > 20 {
            return Err("too many arguments".into());
        }
        let mut position = 0;
        for _ in 0..20 {
            if position == arguments.len() {
                break;
            }
            position = options.parse_argument(arguments, position)?;
        }
        options.validate_closed(arguments.len())?;
        options.validate_agent(arguments.len())?;
        options.validate_seconds()?;
        options.validate_observed()?;
        options.validate_files()?;
        #[cfg(feature = "automation")]
        if options.process_history
            && (options.play.is_some()
                || !options
                    .files
                    .as_ref()
                    .is_some_and(|path| path.ends_with("recording")))
        {
            return Err("--process-history needs a live --files PATH/recording".into());
        }
        Ok(options)
    }

    /// The agent runs the user's own window and nothing else, so `--agent` and
    /// `--agent-register` take nothing but the files the agent records in place of the user's
    /// own, with the socket a check drives it by, and `--agent-unregister` takes nothing, since
    /// the label alone names what it undoes.
    fn validate_agent(&self, argument_count: usize) -> Result<(), &'static str> {
        let Some(request) = self.agent else {
            return Ok(());
        };
        if argument_count == 1 {
            return Ok(());
        }
        let named = usize::from(self.files.is_some()) + usize::from(self.control.is_some());
        let recorded = self.files.is_some() && argument_count == 1 + 2 * named;
        if request != crate::agent::Request::Unregister && recorded {
            return Ok(());
        }
        Err(
            "--agent and --agent-register take nothing but --files PATH and --control SOCKET, and \
             --agent-unregister nothing",
        )
    }

    /// A closed start opens no window, so `--closed` takes nothing but the files the app records
    /// in place of the user's own, with the socket a check drives it by.
    fn validate_closed(&self, argument_count: usize) -> Result<(), &'static str> {
        let named = usize::from(self.files.is_some()) + usize::from(self.control.is_some());
        if self.closed && argument_count != 1 + 2 * named {
            return Err("--closed takes nothing but --files PATH and --control SOCKET");
        }
        Ok(())
    }

    /// A launch with `--files` opens a live window that follows the recording process it starts on
    /// those files. It runs no other way, and the path may not lie in the user's own Flightdeck
    /// folder, so such a launch never touches the user's recording or preferences. The path is
    /// kept as it resolves, every link followed, so the path used is the path checked.
    fn validate_files(&mut self) -> Result<(), String> {
        let Some(files) = &self.files else {
            if self.preferences.is_some() {
                return Err("--preferences goes with --files".into());
            }
            return Ok(());
        };
        let own = path_resolved(&users_own_folder(std::env::var_os("HOME").as_deref())?)?;
        let outside = |flag: &str, path: &std::path::Path| {
            let path = path_resolved(path)?;
            if path.starts_with(&own) {
                return Err(format!(
                    "{flag} stays out of {}, the user's own",
                    own.display()
                ));
            }
            Ok(path)
        };
        let preferences = self.preferences.as_deref();
        let preferences = preferences.map(|path| outside("--preferences", path));
        self.files = Some(outside("--files", files)?);
        self.preferences = preferences.transpose()?;
        Ok(())
    }

    /// A timed window, or one under the control socket, observes a build, which must not cost the
    /// user their recording, so it records into files of its own.
    fn validate_observed(&self) -> Result<(), &'static str> {
        let observed = self.seconds.is_some() || self.control.is_some() || self.play.is_some();
        if observed && self.files.is_none() {
            return Err(
                "--seconds, --control and --play record into the files --files names, never \
                 the user's own",
            );
        }
        Ok(())
    }

    fn validate_seconds(&self) -> Result<(), &'static str> {
        let Some(seconds) = self.seconds else {
            return Ok(());
        };

        if !(1..=1800).contains(&seconds) {
            return Err("Live window seconds must be 1..1800");
        }
        Ok(())
    }

    fn parse_argument(
        &mut self,
        arguments: &[String],
        mut position: usize,
    ) -> Result<usize, Box<dyn std::error::Error>> {
        assert!(position < arguments.len());
        let flag = &arguments[position];
        position += 1;
        let mut value = |missing: &'static str| {
            let value = arguments.get(position).ok_or(missing);
            position += 1;
            value
        };
        match flag.as_str() {
            "--page" => {
                self.named_page = Some(value("--page needs a route")?.clone());
            }
            "--control" => {
                self.control = Some(value("--control needs a socket path")?.into());
            }
            #[cfg(feature = "automation")]
            "--process-history" if !self.process_history => self.process_history = true,
            "--play" => {
                self.play = Some(value("--play needs a text's path")?.into());
            }
            "--minutes" => {
                let minutes = value("--minutes needs a value")?.parse()?;
                if ![15, 60].contains(&minutes) {
                    return Err("minutes must be 15 or 60".into());
                }
                self.named_minutes = Some(minutes);
            }
            "--seconds" => {
                let seconds = value("--seconds needs a value")?.parse()?;
                self.seconds = Some(seconds);
            }
            "--closed" => self.closed = true,
            "--agent" => self.parse_agent(crate::agent::Request::Run)?,
            "--agent-register" => self.parse_agent(crate::agent::Request::Register)?,
            "--agent-unregister" => self.parse_agent(crate::agent::Request::Unregister)?,
            "--files" => {
                if self.files.is_some() {
                    return Err("--files is given once".into());
                }
                self.files = Some(value("--files needs a path")?.into());
            }
            "--preferences" => {
                self.preferences = Some(value("--preferences needs a folder")?.into());
            }
            "--help" => parse_argument_help(),
            _ => return Err(format!("unknown flag {flag}").into()),
        }
        Ok(position)
    }

    fn parse_agent(&mut self, request: crate::agent::Request) -> Result<(), &'static str> {
        if self.agent.is_some() {
            return Err("--agent, --agent-register and --agent-unregister are given alone");
        }
        self.agent = Some(request);
        Ok(())
    }
}

/// The folder Flightdeck keeps the user's own recording and preferences in.
pub(crate) fn users_own_folder(
    home: Option<&std::ffi::OsStr>,
) -> Result<std::path::PathBuf, String> {
    let home = home.ok_or("HOME is unavailable")?;
    Ok(std::path::PathBuf::from(home).join("Library/Application Support/Flightdeck"))
}

/// `path` as the kernel resolves it: absolute from the working directory, with the part that
/// exists resolved by the file system, every link followed, and the rest, which holds no link
/// since it does not exist yet, with `.` and `..` taken out by their names. Resolving looks up
/// names and opens nothing.
fn path_resolved(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    use std::path::Component;
    let absolute = std::path::absolute(path)
        .map_err(|error| format!("{} cannot be made absolute: {error}", path.display()))?;
    for existing in absolute.ancestors() {
        let real = match std::fs::canonicalize(existing) {
            Ok(real) => real,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{} cannot be resolved: {error}", path.display())),
        };
        let rest = absolute
            .strip_prefix(existing)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let mut resolved = real;
        for component in rest.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                    resolved.push(component);
                }
            }
        }
        return Ok(resolved);
    }
    Err(format!("{} resolves to no existing folder", path.display()))
}

/// Prints the flags and ends the process, as `--help` asks.
fn parse_argument_help() -> ! {
    #[cfg(feature = "automation")]
    println!("--process-history (with live --files PATH/recording, permissions in Settings)");
    println!(
        "flightdeck [--files PATH] [--page ROUTE] [--minutes 15|60]\n\
         [--preferences FOLDER] (with --files)\n\
         [--seconds 1..1800] (with --files)\n\
         [--control SOCKET] (with --files; automation builds: hidden window, socket commands)\n\
         [--play READINGS] (with --files; automation builds: shows a text's stated seconds)"
    );
    println!(
        "[--agent | --agent-register] [--files PATH [--control SOCKET]] | --agent-unregister \
         (the launch agent)"
    );
    println!(
        "--closed [--files PATH [--control SOCKET]] (the window closed until asked for, as an app \
         comes back after a crash)"
    );
    println!(
        "--read PATH (alone; automation builds: no window, answers the commands of the standard \
         input about the saved recording at PATH)"
    );
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::Options;

    #[test]
    fn an_agent_takes_the_files_it_records() {
        // Goal: launchd starts the agent on the files its plist names.
        // Method: parse the agent's arguments with the files it records.
        let arguments = ["--agent", "--files", "/scratch/f"];

        let options = Options::parse_arguments(&arguments.map(str::to_owned)).unwrap();

        assert_eq!(options.agent, Some(crate::agent::Request::Run));
        assert_eq!(options.files, Some(std::path::PathBuf::from("/scratch/f")));
    }

    #[test]
    fn a_launch_that_names_no_argument_is_bare() {
        // Goal: an open from Finder, which names no argument, is told from one that asks for
        // something, which runs in place.
        // Method: parse no arguments, then one.
        let bare = Options::parse_arguments(&[]).unwrap();
        let named = Options::parse_arguments(&["--page".to_owned(), "memory-dashboard".to_owned()])
            .unwrap();

        assert!(bare.bare);
        assert!(!named.bare);
    }

    macro_rules! agent_refused_with {
        ($($name:ident: $flags:expr;)*) => {$(
            #[test]
            fn $name() {
                // Goal: the agent runs the user's own window only, so an option that makes another
                // window is refused rather than registered and then dropped.
                // Method: parse the agent's flag beside the option.
                let arguments: Vec<String> = $flags.iter().map(|flag| flag.to_string()).collect();

                let parsed = Options::parse_arguments(&arguments);

                assert_eq!(
                    parsed.err().map(|error| error.to_string()),
                    Some(
                        "--agent and --agent-register take nothing but --files PATH and \
                         --control SOCKET, and --agent-unregister nothing"
                            .to_owned()
                    )
                );
            }
        )*};
    }

    agent_refused_with! {
        an_agent_with_a_page_is_refused: ["--agent-register", "--page", "memory-dashboard"];
        an_agent_with_minutes_is_refused: ["--agent", "--minutes", "15"];
        an_agent_with_a_timed_run_is_refused: ["--agent", "--seconds", "5"];
        an_agent_with_files_and_a_page_is_refused:
            ["--agent", "--files", "/scratch/f", "--page", "memory-dashboard"];
        an_agent_with_a_socket_and_no_files_is_refused: ["--agent", "--control", "/scratch/s"];
        an_unregistering_with_files_is_refused: ["--agent-unregister", "--files", "/scratch/f"];
    }

    #[test]
    fn two_agent_requests_are_refused() {
        // Goal: a launch asks one thing of the agent.
        // Method: parse two of its flags.
        let arguments = ["--agent", "--agent-register"].map(str::to_owned);

        let parsed = Options::parse_arguments(&arguments);

        assert_eq!(
            parsed.err().map(|error| error.to_string()),
            Some("--agent, --agent-register and --agent-unregister are given alone".to_owned())
        );
    }

    #[test]
    fn a_closed_start_takes_the_files_it_records_and_its_socket() {
        // Goal: an app comes back after a crash with its window closed, on the files and the
        // socket the crashed one had.
        // Method: parse a closed start's arguments.
        let arguments = [
            "--files",
            "/scratch/f",
            "--control",
            "/scratch/s",
            "--closed",
        ];

        let options = Options::parse_arguments(&arguments.map(str::to_owned)).unwrap();

        assert!(options.closed);
        assert_eq!(options.files, Some(std::path::PathBuf::from("/scratch/f")));
        assert_eq!(options.control, Some("/scratch/s".into()));
    }

    macro_rules! closed_refused_with {
        ($($name:ident: $flags:expr;)*) => {$(
            #[test]
            fn $name() {
                // Goal: a closed start opens no window, so an option that says what a window
                // opens on is refused rather than dropped.
                // Method: parse the flag beside the option.
                let arguments: Vec<String> = $flags.iter().map(|flag| flag.to_string()).collect();

                let parsed = Options::parse_arguments(&arguments);

                assert_eq!(
                    parsed.err().map(|error| error.to_string()),
                    Some("--closed takes nothing but --files PATH and --control SOCKET".to_owned())
                );
            }
        )*};
    }

    closed_refused_with! {
        a_closed_start_with_a_page_is_refused: ["--closed", "--page", "memory-dashboard"];
        a_closed_start_with_minutes_is_refused: ["--closed", "--minutes", "15"];
        a_closed_start_with_a_timed_run_is_refused:
            ["--closed", "--files", "/scratch/f", "--seconds", "5"];
        a_closed_start_given_twice_is_refused: ["--closed", "--closed"];
        a_closed_agent_is_refused: ["--closed", "--agent"];
    }

    macro_rules! closed_arguments {
        ($($name:ident: $flags:expr => $closed:expr;)*) => {$(
            #[test]
            fn $name() {
                // Goal: an app that crashed comes back as the user's own window or the closed
                // start it was, and a launch that asked for another window does not come back.
                // Method: parse the launch and read the arguments of its closed start.
                let arguments: Vec<String> = $flags.iter().map(|flag| flag.to_string()).collect();
                let options = Options::parse_arguments(&arguments).unwrap();

                let closed = options.closed_arguments().unwrap();

                let expected: Option<&[&str]> = $closed;
                let expected = expected.map(|arguments| {
                    let arguments = arguments.iter().map(std::ffi::OsString::from);
                    arguments.collect::<Vec<_>>()
                });
                assert_eq!(closed, expected);
            }
        )*};
    }

    closed_arguments! {
        a_bare_launch_comes_back_closed: [""; 0] => Some(&["--closed"]);
        a_closed_start_comes_back_on_its_files_and_socket:
            ["--closed", "--control", "/scratch/s", "--files", "/scratch/f"]
            => Some(&["--files", "/scratch/f", "--control", "/scratch/s", "--closed"]);
        a_closed_start_on_files_alone_comes_back_on_them:
            ["--files", "/scratch/f", "--closed"] => Some(&["--files", "/scratch/f", "--closed"]);
        a_launch_on_a_page_does_not_come_back: ["--page", "memory-dashboard"] => None;
        a_launch_on_files_does_not_come_back: ["--files", "/scratch/f"] => None;
        a_controlled_launch_does_not_come_back:
            ["--files", "/scratch/f", "--control", "/scratch/s"] => None;
    }

    #[test]
    fn a_closed_start_comes_back_on_its_socket_from_any_folder() {
        // Goal: Launch Services starts an app in `/`, so the socket a closed start comes back on
        // is named from the root.
        // Method: parse a socket named from the working directory.
        let arguments = ["--files", "/scratch/f", "--control", "s", "--closed"];
        let options = Options::parse_arguments(&arguments.map(str::to_owned)).unwrap();

        let closed = options.closed_arguments().unwrap().unwrap();

        let socket = std::env::current_dir().unwrap().join("s");
        assert_eq!(closed[3], socket.into_os_string());
    }

    #[test]
    fn a_launch_takes_the_files_files_names() {
        // Goal: a launch is given the files `--files` names, which it starts the recording
        // process on.
        // Method: parse a launch with `--files` alone.
        let arguments = ["--files", "/scratch/files"];

        let options = Options::parse_arguments(&arguments.map(str::to_owned)).unwrap();

        assert_eq!(
            options.files,
            Some(std::path::PathBuf::from("/scratch/files"))
        );
    }

    #[test]
    fn a_launch_takes_the_folder_preferences_names() {
        // Goal: a launch on files of its own can keep what is set in it, so a check of what
        // outlasts a restart needs none of the user's own.
        // Method: parse a launch with both.
        let arguments = [
            "--files",
            "/scratch/files",
            "--preferences",
            "/scratch/kept",
        ];

        let options = Options::parse_arguments(&arguments.map(str::to_owned)).unwrap();

        assert_eq!(
            options.preferences,
            Some(std::path::PathBuf::from("/scratch/kept"))
        );
    }

    #[test]
    fn preferences_without_files_are_refused() {
        let arguments = ["--preferences", "/scratch/kept"].map(str::to_owned);

        let parsed = Options::parse_arguments(&arguments);

        assert_eq!(
            parsed.err().map(|error| error.to_string()),
            Some("--preferences goes with --files".to_owned())
        );
    }

    #[test]
    fn preferences_in_the_users_folder_are_refused() {
        // Goal: a launch on files of its own never writes the user's preferences.
        // Method: parse one that names their folder.
        let home = std::env::var("HOME").unwrap();
        let own = format!("{home}/Library/Application Support/Flightdeck");
        let arguments = ["--files", "/scratch/files", "--preferences", &own].map(str::to_owned);

        let parsed = Options::parse_arguments(&arguments);

        assert_eq!(
            parsed.err().map(|error| error.to_string()),
            Some(format!("--preferences stays out of {own}, the user's own"))
        );
    }

    #[test]
    fn the_desktop_refuses_the_control_tools_recording_flag() {
        // Only flightctl reads a saved recording with --recording.
        let arguments = ["--files", "/a", "--recording", "/b"].map(str::to_owned);

        let parsed = Options::parse_arguments(&arguments);

        assert_eq!(
            parsed.err().map(|error| error.to_string()),
            Some("unknown flag --recording".to_owned())
        );
    }

    #[test]
    fn process_history_never_uses_the_installed_recording() {
        // Even a development build needs a separate recording for private detail.
        for flags in [
            &[][..],
            &["--files", "/tmp/files"],
            &["--files", "/tmp/recording", "--play", "readings"],
            &["--files", "/tmp/recording", "--process-history"],
            &["--files", "/tmp/recording", "--agent"],
        ] {
            let mut arguments = vec!["--process-history".to_owned()];
            arguments.extend(flags.iter().map(ToString::to_string));
            assert!(Options::parse_arguments(&arguments).is_err());
        }
    }

    #[test]
    fn process_history_is_available_only_in_an_isolated_development_build() {
        // Parse the same explicit recording in the development and bundle builds.
        let arguments = [
            "--files",
            "/tmp/flightdeck-private/recording",
            "--process-history",
        ]
        .map(str::to_owned);

        let parsed = Options::parse_arguments(&arguments);

        assert_eq!(parsed.is_ok(), cfg!(feature = "automation"));
    }

    macro_rules! observed_window_without_files_refused {
        ($($name:ident: $arguments:expr;)*) => {$(
            #[test]
            fn $name() {
                // Goal: a window that observes a build, timed or under the control socket, never
                // records into the user's own recording, so it is given files of its own.
                // Method: parse the window's flag without `--files`.
                let arguments = $arguments.map(str::to_owned);

                let parsed = Options::parse_arguments(&arguments);

                assert_eq!(
                    parsed.err().map(|error| error.to_string()),
                    Some(
                        "--seconds, --control and --play record into the files --files names, \
                         never the user's own"
                            .to_owned()
                    )
                );
            }
        )*};
    }

    observed_window_without_files_refused! {
        a_timed_window_without_files_is_refused: ["--seconds", "900"];
        a_controlled_window_without_files_is_refused: ["--control", "/tmp/fd.sock"];
    }

    macro_rules! files_in_the_users_folder_refused {
        ($($name:ident: $files:expr;)*) => {$(
            #[test]
            fn $name() {
                // Goal: a launch given `--files` never records into the user's own recording or
                // anything else in their Flightdeck folder.
                // Method: parse a launch whose path lies in that folder, written plainly or
                // through `..`. Nothing at the path is opened.
                let home = std::env::var("HOME").unwrap();
                let own = format!("{home}/Library/Application Support/Flightdeck");
                let files = $files.replace("{own}", &own);
                let arguments = ["--files", &files].map(str::to_owned);

                let parsed = Options::parse_arguments(&arguments);

                assert_eq!(
                    parsed.err().map(|error| error.to_string()),
                    Some(format!("--files stays out of {own}, the user's own"))
                );
            }
        )*};
    }

    files_in_the_users_folder_refused! {
        files_in_the_users_recording_are_refused: "{own}/recording";
        files_in_the_users_preferences_are_refused: "{own}/preferences.json";
        a_path_into_the_users_folder_through_a_parent_is_refused: "{own}/../Flightdeck/files";
    }

    #[test]
    fn a_path_into_the_users_folder_through_a_link_is_refused() {
        // Goal: a launch given `--files` never reaches the user's Flightdeck folder through a
        // symbolic link, which a check of the path's names alone would let through.
        // Method: parse a launch whose path goes through a link to the home folder. Nothing in
        // the user's folder is opened.
        let scratch = Scratch::new("link-home");
        let home = std::env::var("HOME").unwrap();
        std::os::unix::fs::symlink(&home, scratch.path.join("home")).unwrap();
        let files = scratch
            .path
            .join("home/Library/Application Support/Flightdeck/files");
        let arguments = ["--files".to_owned(), files.display().to_string()];

        let parsed = Options::parse_arguments(&arguments);

        let own = std::fs::canonicalize(&home)
            .unwrap()
            .join("Library/Application Support/Flightdeck");
        assert_eq!(
            parsed.err().map(|error| error.to_string()),
            Some(format!(
                "--files stays out of {}, the user's own",
                own.display()
            ))
        );
    }

    #[test]
    fn a_launch_records_where_its_files_path_leads() {
        // Goal: the recording process is given the very path the guard checked, with every link
        // followed, so what is checked is what is used.
        // Method: parse `--files` through a link to a scratch folder and read the path kept.
        let scratch = Scratch::new("link-files");
        std::fs::create_dir(scratch.path.join("real")).unwrap();
        std::os::unix::fs::symlink(scratch.path.join("real"), scratch.path.join("link")).unwrap();
        let arguments = [
            "--files".to_owned(),
            scratch.path.join("link/files").display().to_string(),
        ];

        let options = Options::parse_arguments(&arguments).unwrap();

        let real = std::fs::canonicalize(scratch.path.join("real")).unwrap();
        assert_eq!(options.files, Some(real.join("files")));
    }

    /// A new directory in the test process's directory, removed when dropped.
    struct Scratch {
        path: std::path::PathBuf,
    }

    impl Scratch {
        fn new(label: &str) -> Self {
            let since = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            let path = scratch::directory().join(format!(
                "flightdeck-options-{label}-{}-{}",
                std::process::id(),
                since.as_nanos()
            ));
            std::fs::create_dir(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            scratch::test_directory_removed(&self.path);
        }
    }

    #[test]
    fn parses_the_control_socket_and_refuses_it_without_a_path() {
        // Goal: the control socket path reaches the launch, and a missing path is an error.
        // Method: parse the flag with a path, then as the last argument without one.
        let arguments = ["--control", "/tmp/fd.sock", "--files", "/scratch/f"].map(str::to_owned);
        let missing = ["--control"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.control, Some("/tmp/fd.sock".into()));
        assert!(Options::parse_arguments(&missing).is_err());
    }

    #[test]
    fn permits_a_live_window_to_observe_the_full_fifteen_minute_history() {
        // The real CLI must permit an uninterrupted observation across the retention interval.
        let arguments = ["--seconds", "900", "--files", "/scratch/f"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(900));
    }

    #[test]
    fn permits_a_thirty_minute_live_window_for_a_second_retention_interval() {
        // Two history intervals let the observer separate retained context from continued growth.
        let arguments = [
            "--seconds",
            "1800",
            "--page",
            "everything",
            "--files",
            "/scratch/f",
        ]
        .map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1800));
    }

    #[test]
    fn rejects_a_zero_second_live_window() {
        // The actual parser rejects the adjacent invalid live duration.
        let arguments = ["--seconds", "0"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn rejects_a_live_window_beyond_thirty_minutes() {
        // The actual parser rejects the adjacent invalid live duration.
        let arguments = ["--seconds", "1801"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn permits_a_one_second_live_window_for_a_bounded_startup_control() {
        // Short interactive controls keep their existing minimum while sustained runs grow.
        let arguments = ["--seconds", "1", "--files", "/scratch/f"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1));
    }
}
