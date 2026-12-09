use std::time::{Duration, Instant};

use gpui::{Context, Window};

pub fn start_deadline(
    entity: &gpui::Entity<crate::dashboard::Dashboard>,
    cx: &mut gpui::App,
) -> Result<(), String> {
    let performance = &entity.read(cx).performance;
    let Some(seconds) = performance.options.seconds else {
        return Ok(());
    };
    let remaining = Duration::from_secs(u64::from(seconds))
        .saturating_sub(performance.started.elapsed())
        .max(Duration::from_millis(1));
    let view = entity.downgrade();
    let application = cx.to_async();
    let timer = crate::live_timer::Timer::with_interval(remaining, move || {
        application.update(|cx| {
            if let Err(error) = view.update(cx, |dashboard, cx| {
                dashboard.performance.report();
                cx.quit();
            }) {
                eprintln!("Timed view shutdown: {error}");
            }
        });
    })?;
    entity.update(cx, |dashboard, _| {
        dashboard.performance.deadline_timer = Some(timer);
    });
    Ok(())
}

/// The page a live window opens on when neither `--page` nor the user chose one.
pub const DEFAULT_PAGE: &str = "overview";

pub struct Options {
    pub source: Source,
    /// The page `--page` named, which opens over the page the user left open.
    pub named_page: Option<String>,
    pub scrub: bool,
    pub hardware: bool,
    /// The minutes `--minutes` named, if any.
    pub named_minutes: Option<u16>,
    pub seconds: Option<u32>,
    pub replay: Option<std::path::PathBuf>,
    /// The control socket an automation build listens on, with its window hidden.
    pub control: Option<std::path::PathBuf>,
    /// In a test build, what the launch asks of the app's launch agent, if anything.
    #[cfg(debug_assertions)]
    pub agent: Option<crate::agent::Request>,
    /// In a test build, whether the launch named no argument, as an open from Finder or the Dock
    /// does, so it asks for the user's own window and nothing else.
    #[cfg(debug_assertions)]
    pub bare: bool,
    mode: RunMode,
}

#[derive(Default)]
pub struct Source {
    pub reference: bool,
    pub recording: Option<std::path::PathBuf>,
    pub probe: ProbeMode,
    pub start_collector: bool,
    /// In a test build, the recording the recording process records files into, which the app
    /// starts in place of the collector of the ring.
    #[cfg(debug_assertions)]
    pub files: Option<std::path::PathBuf>,
    #[cfg(feature = "automation")]
    attach_live: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum ProbeMode {
    #[default]
    None,
    Check,
    Soak,
}

#[derive(Clone, Copy, PartialEq)]
enum RunMode {
    Interactive,
    Check,
    Smoke,
}

impl Options {
    /// The page `--page` named, else the default page.
    pub fn page(&self) -> &str {
        self.named_page.as_deref().unwrap_or(DEFAULT_PAGE)
    }

    pub fn parse() -> Result<Self, Box<dyn std::error::Error>> {
        let arguments: Vec<_> = std::env::args().skip(1).take(21).collect();
        Self::parse_arguments(&arguments)
    }

    pub(crate) fn parse_arguments(
        arguments: &[String],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut options = Self {
            source: Source::default(),
            named_page: None,
            scrub: false,
            hardware: false,
            named_minutes: None,
            seconds: None,
            replay: None,
            control: None,
            #[cfg(debug_assertions)]
            agent: None,
            #[cfg(debug_assertions)]
            bare: arguments.is_empty(),
            mode: RunMode::Interactive,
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
        #[cfg(debug_assertions)]
        options.validate_agent(arguments.len())?;
        options.validate_replay()?;
        options.validate_seconds()?;
        #[cfg(feature = "automation")]
        options.source.validate_attach()?;
        #[cfg(debug_assertions)]
        options.validate_files()?;
        Ok(options)
    }

    /// The agent runs the user's own window and nothing else, so `--agent` and
    /// `--agent-register` take nothing but a recording the agent records in place of the user's
    /// own, and `--agent-unregister` takes nothing, since the label alone names what it undoes.
    #[cfg(debug_assertions)]
    fn validate_agent(&self, argument_count: usize) -> Result<(), &'static str> {
        let Some(request) = self.agent else {
            return Ok(());
        };
        if argument_count == 1 {
            return Ok(());
        }
        let recorded =
            argument_count == 4 && self.source.recording.is_some() && self.source.start_collector;
        if request != crate::agent::Request::Unregister && recorded {
            return Ok(());
        }
        Err(
            "--agent and --agent-register take nothing but --recording PATH --start-collector, \
             and --agent-unregister nothing",
        )
    }

    pub fn check(&self) -> bool {
        self.mode == RunMode::Check
    }

    pub fn smoke(&self) -> bool {
        self.mode == RunMode::Smoke
    }

    /// A launch with `--files` opens a live window that follows a test build's recording process on
    /// those files, and reads the recording `--recording` names for the pages the files do not draw
    /// yet. It runs no other way, and neither path may lie in the user's own Flightdeck folder, so
    /// a test build never touches the user's recording or preferences. Each path is kept as it
    /// resolves, every link followed, so the paths used are the paths checked.
    #[cfg(debug_assertions)]
    fn validate_files(&mut self) -> Result<(), String> {
        let Some(files) = &self.source.files else {
            return Ok(());
        };
        let Some(recording) = &self.source.recording else {
            return Err("--files requires --recording".to_owned());
        };
        if self.source.start_collector {
            return Err("--files starts the recording process in place of the collector".into());
        }
        if self.source.reference || self.source.probe != ProbeMode::None {
            return Err("--files opens a live window, never a reference or a probe".to_owned());
        }
        if self.mode != RunMode::Interactive {
            return Err("--files opens a live window, never a check or a smoke run".to_owned());
        }
        let own = path_resolved(&users_own_folder()?)?;
        let files = path_resolved(files)?;
        let recording = path_resolved(recording)?;
        for path in [&files, &recording] {
            if path.starts_with(&own) {
                return Err(format!(
                    "--files and --recording stay out of {}, the user's own",
                    own.display()
                ));
            }
        }
        self.source.files = Some(files);
        self.source.recording = Some(recording);
        Ok(())
    }

    fn validate_seconds(&self) -> Result<(), &'static str> {
        if self.source.probe == ProbeMode::Soak {
            if self.source.reference {
                return Err("--live-soak cannot use --reference");
            }
            if self.mode != RunMode::Interactive {
                return Err("--live-soak cannot use --check or --smoke");
            }
        }

        if let Some(seconds) = self.seconds {
            if self.interactive_live() {
                if !(1..=1800).contains(&seconds) {
                    return Err("Live window seconds must be 1..1800");
                }

                return Ok(());
            }

            return validate_duration(seconds, self.source.probe == ProbeMode::Soak);
        }

        Ok(())
    }

    fn interactive_live(&self) -> bool {
        if self.source.reference {
            return false;
        }

        if self.source.probe != ProbeMode::None {
            return false;
        }

        self.mode == RunMode::Interactive
    }

    fn validate_replay(&self) -> Result<(), &'static str> {
        if self.replay.is_none() {
            return Ok(());
        }
        if !self.source.reference {
            return Err("--replay requires --reference");
        }
        if self.source.probe != ProbeMode::None {
            return Err("--replay cannot run with --live-check");
        }
        if self.seconds.is_some() {
            return Err("--replay duration comes from its action file");
        }
        if self.scrub {
            return Err("--replay cannot run with --scrub");
        }
        if self.smoke() {
            return Err("--replay cannot run with --smoke");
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
        match flag.as_str() {
            "--page" => {
                self.named_page = Some(
                    arguments
                        .get(position)
                        .ok_or("--page needs a route")?
                        .clone(),
                );
                position += 1;
            }
            "--scrub" => self.scrub = true,
            "--hardware" => self.hardware = true,
            "--replay" => {
                self.replay = Some(
                    arguments
                        .get(position)
                        .ok_or("--replay needs a path")?
                        .into(),
                );
                position += 1;
            }
            "--control" => {
                self.control = Some(
                    arguments
                        .get(position)
                        .ok_or("--control needs a socket path")?
                        .into(),
                );
                position += 1;
            }
            "--smoke" => self.parse_mode(RunMode::Smoke)?,
            "--check" => self.parse_mode(RunMode::Check)?,
            "--minutes" => {
                let minutes = arguments
                    .get(position)
                    .ok_or("--minutes needs a value")?
                    .parse()?;
                if ![15, 60].contains(&minutes) {
                    return Err("minutes must be 15 or 60".into());
                }
                self.named_minutes = Some(minutes);
                position += 1;
            }
            "--seconds" => {
                let seconds = arguments
                    .get(position)
                    .ok_or("--seconds needs a value")?
                    .parse()?;
                self.seconds = Some(seconds);
                position += 1;
            }
            #[cfg(debug_assertions)]
            "--agent" => self.parse_agent(crate::agent::Request::Run)?,
            #[cfg(debug_assertions)]
            "--agent-register" => self.parse_agent(crate::agent::Request::Register)?,
            #[cfg(debug_assertions)]
            "--agent-unregister" => self.parse_agent(crate::agent::Request::Unregister)?,
            "--help" => parse_argument_help(),
            _ => return self.source.parse_argument(flag, arguments, position),
        }
        Ok(position)
    }

    #[cfg(debug_assertions)]
    fn parse_agent(&mut self, request: crate::agent::Request) -> Result<(), &'static str> {
        if self.agent.is_some() {
            return Err("--agent, --agent-register and --agent-unregister are given alone");
        }
        self.agent = Some(request);
        Ok(())
    }

    fn parse_mode(&mut self, mode: RunMode) -> Result<(), &'static str> {
        if self.mode != RunMode::Interactive {
            if self.mode != mode {
                return Err("--check and --smoke select different run modes");
            }
        }
        self.mode = mode;
        Ok(())
    }
}

impl Source {
    #[cfg(feature = "automation")]
    fn validate_attach(&self) -> Result<(), &'static str> {
        if self.attach_live {
            if self.recording.is_none() {
                return Err("--attach-live requires --recording");
            }
            if self.start_collector {
                return Err("--attach-live cannot start a collector");
            }
        }
        Ok(())
    }

    /// Whether the named recording uses only saved readings.
    pub(crate) fn read_only(&self) -> bool {
        if self.recording.is_none() {
            return false;
        }
        if self.start_collector {
            return false;
        }
        // A test build given files follows the recording process it starts on them.
        #[cfg(debug_assertions)]
        if self.files.is_some() {
            return false;
        }
        #[cfg(feature = "automation")]
        if self.attach_live {
            return false;
        }
        true
    }

    fn parse_argument(
        &mut self,
        flag: &str,
        arguments: &[String],
        mut position: usize,
    ) -> Result<usize, Box<dyn std::error::Error>> {
        match flag {
            "--reference" => self.reference = true,
            "--live-check" => self.select_probe(ProbeMode::Check)?,
            "--live-soak" => self.select_probe(ProbeMode::Soak)?,
            "--start-collector" => self.start_collector = true,
            #[cfg(feature = "automation")]
            "--attach-live" => self.attach_live = true,
            "--recording" => {
                self.recording = Some(
                    arguments
                        .get(position)
                        .ok_or("--recording needs a path")?
                        .into(),
                );
                position += 1;
            }
            #[cfg(debug_assertions)]
            "--files" => {
                if self.files.is_some() {
                    return Err("--files is given once".into());
                }
                self.files = Some(
                    arguments
                        .get(position)
                        .ok_or("--files needs a path")?
                        .into(),
                );
                position += 1;
            }
            _ => return Err(format!("unknown flag {flag}").into()),
        }
        Ok(position)
    }

    fn select_probe(&mut self, probe: ProbeMode) -> Result<(), &'static str> {
        if self.probe != ProbeMode::None {
            if self.probe != probe {
                return Err("Select only one of --live-check and --live-soak");
            }
        }
        self.probe = probe;
        Ok(())
    }
}

fn validate_duration(seconds: u32, soak: bool) -> Result<(), &'static str> {
    if soak {
        if !(5..=1800).contains(&seconds) {
            return Err("Live soak seconds must be 5..1800");
        }
    } else {
        if !(1..=300).contains(&seconds) {
            return Err("seconds must be 1..300");
        }
    }
    Ok(())
}

pub struct Performance {
    pub options: Options,
    pub frames: usize,
    pub started: Instant,
    previous: Instant,
    intervals: Vec<f64>,
    deadline_timer: Option<crate::live_timer::Timer>,
}

impl Performance {
    pub fn new(options: Options) -> Self {
        let started = Instant::now();
        Self {
            options,
            frames: 0,
            started,
            previous: started,
            intervals: Vec::with_capacity(40_000),
            deadline_timer: None,
        }
    }

    pub fn frame<T: 'static>(&mut self, window: &mut Window, cx: &mut Context<T>) {
        let now = Instant::now();
        if self.frames > 10 {
            if self.intervals.len() < 40_000 {
                self.intervals
                    .push(now.duration_since(self.previous).as_secs_f64() * 1000.0);
            }
        }
        self.previous = now;
        self.frames += 1;
        if self.options.scrub {
            window.request_animation_frame();
        } else {
            if self.options.smoke() {
                window.request_animation_frame();
            }
        }
        if let Some(seconds) = self.options.seconds {
            if self.started.elapsed() >= Duration::from_secs(u64::from(seconds)) {
                self.report();
                cx.quit();
            }
        }
    }

    fn report(&mut self) {
        self.intervals.sort_by(f64::total_cmp);
        let percentile = |percent: usize| {
            self.intervals
                .get(self.intervals.len().saturating_sub(1) * percent / 100)
                .copied()
        };
        println!(
            "{}",
            serde_json::json!({
                "page": self.options.page(), "scrub": self.options.scrub,
                "elapsed_seconds": self.started.elapsed().as_secs_f64(),
                "render_count": self.frames, "measured_intervals": self.intervals.len(),
                "render_interval_ms_p50": percentile(50), "render_interval_ms_p95": percentile(95),
                "render_interval_ms_p99": percentile(99),
                "note": concat!(
                    "CPU-side view render intervals after ten warmup renders; ",
                    "not GPU presentation latency"
                )
            })
        );
    }
}

/// The folder Flightdeck keeps the user's own recording and preferences in.
#[cfg(debug_assertions)]
fn users_own_folder() -> Result<std::path::PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is unavailable")?;
    Ok(std::path::PathBuf::from(home).join("Library/Application Support/Flightdeck"))
}

/// `path` as the kernel resolves it: absolute from the working directory, with the part that
/// exists resolved by the file system, every link followed, and the rest, which holds no link
/// since it does not exist yet, with `.` and `..` taken out by their names. Resolving looks up
/// names and opens nothing.
#[cfg(debug_assertions)]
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
    println!(
        "flightdeck [--recording PATH] [--start-collector] [--page ROUTE] [--minutes 15|60]\n\
         [--seconds 1..1800] [--live-check --seconds 5..300]\n\
         [--reference [--scrub]\n\
         [--hardware] [--smoke] [--minutes 15|60] [--seconds 1..300]\n\
         [--replay ACTIONS.json]] [--check]\n\
         [--control SOCKET] (automation builds: hidden window, socket commands)"
    );
    #[cfg(debug_assertions)]
    println!("[--files PATH --recording PATH] (test builds: the recording process on files)");
    #[cfg(debug_assertions)]
    println!(
        "[--agent | --agent-register] [--recording PATH --start-collector] | \
         --agent-unregister (test builds: the launch agent)"
    );
    println!("--live-soak [--recording PATH] [--seconds 5..1800; default 900]");
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::{Options, ProbeMode};

    #[cfg(debug_assertions)]
    #[test]
    fn an_agent_takes_the_recording_it_keeps() {
        // Goal: launchd starts a test build's agent on the recording its plist names.
        // Method: parse the agent's arguments with a recording it records.
        let arguments = ["--agent", "--recording", "/scratch/r", "--start-collector"];

        let options = Options::parse_arguments(&arguments.map(str::to_owned)).unwrap();

        assert_eq!(options.agent, Some(crate::agent::Request::Run));
        assert_eq!(
            options.source.recording,
            Some(std::path::PathBuf::from("/scratch/r"))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_launch_that_names_no_argument_is_bare() {
        // Goal: an open from Finder, which names no argument, is told from one that asks for
        // something, which runs in place.
        // Method: parse no arguments, then one.
        let bare = Options::parse_arguments(&[]).unwrap();
        let named = Options::parse_arguments(&["--page".to_owned(), "cpu".to_owned()]).unwrap();

        assert!(bare.bare);
        assert!(!named.bare);
    }

    macro_rules! agent_refused_with {
        ($($name:ident: $flags:expr;)*) => {$(
            #[cfg(debug_assertions)]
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
                        "--agent and --agent-register take nothing but --recording PATH \
                         --start-collector, and --agent-unregister nothing"
                            .to_owned()
                    )
                );
            }
        )*};
    }

    agent_refused_with! {
        an_agent_with_a_page_is_refused: ["--agent-register", "--page", "cpu"];
        an_agent_with_minutes_is_refused: ["--agent", "--minutes", "15"];
        an_agent_with_the_hardware_view_is_refused: ["--agent", "--hardware"];
        an_agent_with_a_timed_run_is_refused: ["--agent", "--seconds", "5"];
        an_agent_with_a_replay_is_refused: ["--agent-register", "--replay", "/scratch/a.json"];
        an_agent_with_a_check_is_refused: ["--agent", "--check"];
        an_agent_with_a_reference_is_refused: ["--agent", "--reference"];
        an_agent_with_a_probe_is_refused: ["--agent", "--live-check", "--seconds", "5"];
        an_agent_with_files_is_refused:
            ["--agent", "--files", "/scratch/f", "--recording", "/scratch/r"];
        an_agent_reading_a_recording_it_does_not_record_is_refused:
            ["--agent", "--recording", "/scratch/r"];
        an_agent_with_a_collector_and_no_recording_is_refused:
            ["--agent-register", "--start-collector"];
        an_unregistering_with_a_recording_is_refused:
            ["--agent-unregister", "--recording", "/scratch/r", "--start-collector"];
    }

    #[cfg(debug_assertions)]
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

    #[cfg(debug_assertions)]
    #[test]
    fn a_test_build_takes_the_files_files_names() {
        // Goal: a test build is given the files `--files` names, which it starts the recording
        // process on.
        // Method: parse a launch with `--files` and the recording its window reads.
        let arguments = ["--files", "/scratch/files", "--recording", "/scratch/ring"];

        let options = Options::parse_arguments(&arguments.map(str::to_owned)).unwrap();

        assert_eq!(
            options.source.files,
            Some(std::path::PathBuf::from("/scratch/files"))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_test_build_given_files_opens_a_live_window() {
        // Goal: a test build given `--files` shows the live Mac its recording process records,
        // never a saved recording, so a click on a chart holds a second over the charts as they
        // were drawn rather than following the newest second (GLOSSARY Hold; TASK-224.7).
        // Method: parse a launch with `--files` and the recording its window reads, and ask
        // whether the window reads only saved readings.
        let arguments = ["--files", "/scratch/files", "--recording", "/scratch/ring"];

        let options = Options::parse_arguments(&arguments.map(str::to_owned)).unwrap();

        assert!(!options.source.read_only());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn files_without_a_recording_for_the_window_are_refused() {
        // Goal: a window over recording files never opens on the user's own recording.
        // Method: parse a launch with `--files` and no `--recording`.
        let arguments = ["--files", "/scratch/files"];

        let parsed = Options::parse_arguments(&arguments.map(str::to_owned));

        assert_eq!(
            parsed.err().map(|error| error.to_string()),
            Some("--files requires --recording".to_owned())
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn files_with_the_collector_of_the_ring_are_refused() {
        // Goal: a launch starts one recording, never the ring's collector beside the files'.
        // Method: parse a launch with `--files` and `--start-collector`.
        let arguments = ["--files", "/a", "--recording", "/b", "--start-collector"];

        let parsed = Options::parse_arguments(&arguments.map(str::to_owned));

        assert_eq!(
            parsed.err().map(|error| error.to_string()),
            Some("--files starts the recording process in place of the collector".to_owned())
        );
    }

    #[cfg(debug_assertions)]
    macro_rules! files_refused_with {
        ($($name:ident: $flags:expr, $message:expr;)*) => {$(
            #[test]
            fn $name() {
                // Goal: a launch with `--files` opens only the live window it follows, never a
                // reference, a probe, a check or a smoke run, which would ignore it.
                // Method: parse `--files` with the other flag.
                let mut arguments = vec!["--files", "/a", "--recording", "/b"];
                arguments.extend($flags);
                let arguments: Vec<String> = arguments.into_iter().map(str::to_owned).collect();

                let parsed = Options::parse_arguments(&arguments);

                assert_eq!(parsed.err().map(|error| error.to_string()), Some($message.into()));
            }
        )*};
    }

    #[cfg(debug_assertions)]
    files_refused_with! {
        files_with_a_reference_are_refused: ["--reference"],
            "--files opens a live window, never a reference or a probe";
        files_with_a_live_check_are_refused: ["--live-check", "--seconds", "5"],
            "--files opens a live window, never a reference or a probe";
        files_with_a_live_soak_are_refused: ["--live-soak"],
            "--files opens a live window, never a reference or a probe";
        files_with_a_check_are_refused: ["--check"],
            "--files opens a live window, never a check or a smoke run";
    }

    #[cfg(debug_assertions)]
    macro_rules! files_in_the_users_folder_refused {
        ($($name:ident: $files:expr, $recording:expr;)*) => {$(
            #[test]
            fn $name() {
                // Goal: a test build never records into, or opens a window over, the user's own
                // recording or anything else in their Flightdeck folder.
                // Method: parse a launch whose path lies in that folder, written plainly or
                // through `..`. Nothing at the path is opened.
                let home = std::env::var("HOME").unwrap();
                let own = format!("{home}/Library/Application Support/Flightdeck");
                let files = $files.replace("{own}", &own);
                let recording = $recording.replace("{own}", &own);
                let arguments = ["--files", &files, "--recording", &recording].map(str::to_owned);

                let parsed = Options::parse_arguments(&arguments);

                assert_eq!(
                    parsed.err().map(|error| error.to_string()),
                    Some(format!("--files and --recording stay out of {own}, the user's own"))
                );
            }
        )*};
    }

    #[cfg(debug_assertions)]
    files_in_the_users_folder_refused! {
        files_in_the_users_recording_are_refused: "{own}/flightdeck.recording", "/scratch/ring";
        a_window_over_the_users_recording_is_refused:
            "/scratch/files", "{own}/flightdeck.recording";
        a_path_into_the_users_folder_through_a_parent_is_refused:
            "{own}/../Flightdeck/files", "/scratch/ring";
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_path_into_the_users_folder_through_a_link_is_refused() {
        // Goal: a test build never reaches the user's Flightdeck folder through a symbolic link,
        // which a check of the path's names alone would let through.
        // Method: parse a launch whose path goes through a link to the home folder. Nothing in
        // the user's folder is opened.
        let scratch = Scratch::new("link-home");
        let home = std::env::var("HOME").unwrap();
        std::os::unix::fs::symlink(&home, scratch.path.join("home")).unwrap();
        let files = scratch
            .path
            .join("home/Library/Application Support/Flightdeck/files");
        let arguments = [
            "--files".to_owned(),
            files.display().to_string(),
            "--recording".to_owned(),
            "/scratch/ring".to_owned(),
        ];

        let parsed = Options::parse_arguments(&arguments);

        let own = std::fs::canonicalize(&home)
            .unwrap()
            .join("Library/Application Support/Flightdeck");
        assert_eq!(
            parsed.err().map(|error| error.to_string()),
            Some(format!(
                "--files and --recording stay out of {}, the user's own",
                own.display()
            ))
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_test_build_records_where_its_files_path_leads() {
        // Goal: the recording process is given the very path the guard checked, with every link
        // followed, so what is checked is what is used.
        // Method: parse `--files` through a link to a scratch folder and read the path kept.
        let scratch = Scratch::new("link-files");
        std::fs::create_dir(scratch.path.join("real")).unwrap();
        std::os::unix::fs::symlink(scratch.path.join("real"), scratch.path.join("link")).unwrap();
        let arguments = [
            "--files".to_owned(),
            scratch.path.join("link/files").display().to_string(),
            "--recording".to_owned(),
            "/scratch/ring".to_owned(),
        ];

        let options = Options::parse_arguments(&arguments).unwrap();

        let real = std::fs::canonicalize(scratch.path.join("real")).unwrap();
        assert_eq!(options.source.files, Some(real.join("files")));
    }

    /// A new directory in the test process's directory, removed when dropped.
    #[cfg(debug_assertions)]
    struct Scratch {
        path: std::path::PathBuf,
    }

    #[cfg(debug_assertions)]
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

    #[cfg(debug_assertions)]
    impl Drop for Scratch {
        fn drop(&mut self) {
            // A failure to remove the directory while a failed test unwinds is reported, not
            // asserted, since a panic during the unwind would abort every test of the binary.
            let removed = std::fs::remove_dir_all(&self.path);
            if std::thread::panicking() {
                if let Err(error) = removed {
                    eprintln!("{} stayed: {error}", self.path.display());
                }
                return;
            }
            removed.unwrap();
        }
    }

    #[cfg(feature = "automation")]
    #[test]
    fn attaching_live_requires_a_recording_and_excludes_starting_a_collector() {
        // Goal: a profiling attachment cannot silently start a collector.
        // Method: parse the valid attachment and both flag orders for conflicting options.
        let valid = ["--attach-live", "--recording", "/fixture"].map(str::to_owned);
        let attached = Options::parse_arguments(&valid).unwrap();
        assert!(!attached.source.read_only());
        assert!(!attached.source.start_collector);
        let missing = ["--attach-live"].map(str::to_owned);
        assert!(Options::parse_arguments(&missing).is_err());
        for invalid in [
            [
                "--attach-live",
                "--recording",
                "/fixture",
                "--start-collector",
            ],
            [
                "--start-collector",
                "--recording",
                "/fixture",
                "--attach-live",
            ],
        ] {
            assert!(Options::parse_arguments(&invalid.map(str::to_owned)).is_err());
        }
    }

    #[test]
    fn parses_the_control_socket_and_refuses_it_without_a_path() {
        // Goal: the control socket path reaches the launch, and a missing path is an error.
        // Method: parse the flag with a path, then as the last argument without one.
        let arguments = ["--start-collector", "--control", "/tmp/fd.sock"].map(str::to_owned);
        let missing = ["--control"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.control, Some("/tmp/fd.sock".into()));
        assert!(Options::parse_arguments(&missing).is_err());
    }

    #[test]
    fn parses_a_long_soak_when_the_mode_precedes_its_duration() {
        // The sustained control accepts 1800 seconds through the actual CLI parser.
        let arguments = ["--live-soak", "--seconds", "1800"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1800));
        assert!(options.source.probe == ProbeMode::Soak);
    }

    #[test]
    fn parses_a_long_soak_when_the_duration_precedes_its_mode() {
        // A valid duration must not depend on which flag arrives first.
        let arguments = ["--seconds", "1800", "--live-soak"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1800));
        assert!(options.source.probe == ProbeMode::Soak);
    }

    #[test]
    fn accepts_the_shortest_live_soak() {
        // Five seconds permits a bounded startup/lifecycle control.
        let arguments = ["--live-soak", "--seconds", "5"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(5));
    }

    #[test]
    fn rejects_durations_outside_the_live_soak_contract() {
        // Literal adjacent invalid boundaries catch accidental changes to either limit.
        for duration in ["4", "1801"] {
            let arguments = ["--live-soak", "--seconds", duration].map(str::to_owned);

            assert!(Options::parse_arguments(&arguments).is_err());
        }
    }

    #[test]
    fn rejects_conflicting_probe_modes_in_either_order() {
        // Check and soak cannot silently select the last flag's meaning.
        for arguments in [
            ["--live-soak", "--live-check"],
            ["--live-check", "--live-soak"],
        ] {
            let arguments = arguments.map(str::to_owned);

            assert!(Options::parse_arguments(&arguments).is_err());
        }
    }

    #[test]
    fn rejects_reference_and_reference_checks_in_live_soak_mode() {
        // A headless live control must not dispatch a reference window or fixture check.
        for flag in ["--reference", "--check", "--smoke"] {
            for arguments in [["--live-soak", flag], [flag, "--live-soak"]] {
                let arguments = arguments.map(str::to_owned);

                assert!(Options::parse_arguments(&arguments).is_err());
            }
        }
    }

    #[test]
    fn retains_the_captured_timed_window_limit() {
        // A longer live observation must not change the captured reference workload's limit.
        let valid = ["--reference", "--seconds", "300"].map(str::to_owned);
        let invalid = ["--reference", "--seconds", "301"].map(str::to_owned);

        assert!(Options::parse_arguments(&valid).is_ok());
        assert!(Options::parse_arguments(&invalid).is_err());
    }

    #[test]
    fn permits_a_live_window_to_observe_the_full_fifteen_minute_history() {
        // The real CLI must permit an uninterrupted observation across the retention interval.
        let arguments = ["--seconds", "900"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(900));
    }

    #[test]
    fn permits_a_thirty_minute_live_window_for_a_second_retention_interval() {
        // Two history intervals let the observer separate retained context from continued growth.
        let arguments = ["--seconds", "1800", "--page", "overview"].map(str::to_owned);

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
        let arguments = ["--seconds", "1"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1));
    }

    #[test]
    fn rejects_301_seconds_when_reference_comes_before_duration() {
        // The actual parser retains the constrained mode's upper boundary in this order.
        let arguments = ["--reference", "--seconds", "301"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn rejects_301_seconds_when_reference_comes_after_duration() {
        // The actual parser retains the constrained mode's upper boundary in this order.
        let arguments = ["--seconds", "301", "--reference"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn accepts_one_second_in_reference_mode() {
        // The actual parser preserves the constrained mode's shortest timed observation.
        let arguments = ["--reference", "--seconds", "1"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1));
    }

    #[test]
    fn rejects_301_seconds_when_live_check_comes_before_duration() {
        // The actual parser retains the constrained mode's upper boundary in this order.
        let arguments = ["--live-check", "--seconds", "301"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn rejects_301_seconds_when_live_check_comes_after_duration() {
        // The actual parser retains the constrained mode's upper boundary in this order.
        let arguments = ["--seconds", "301", "--live-check"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn accepts_one_second_in_live_check_mode() {
        // The actual parser preserves the constrained mode's shortest timed observation.
        let arguments = ["--live-check", "--seconds", "1"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1));
    }

    #[test]
    fn rejects_301_seconds_when_check_comes_before_duration() {
        // The actual parser retains the constrained mode's upper boundary in this order.
        let arguments = ["--check", "--seconds", "301"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn rejects_301_seconds_when_check_comes_after_duration() {
        // The actual parser retains the constrained mode's upper boundary in this order.
        let arguments = ["--seconds", "301", "--check"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn accepts_one_second_in_check_mode() {
        // The actual parser preserves the constrained mode's shortest timed observation.
        let arguments = ["--check", "--seconds", "1"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1));
    }

    #[test]
    fn rejects_301_seconds_when_smoke_comes_before_duration() {
        // The actual parser retains the constrained mode's upper boundary in this order.
        let arguments = ["--smoke", "--seconds", "301"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn rejects_301_seconds_when_smoke_comes_after_duration() {
        // The actual parser retains the constrained mode's upper boundary in this order.
        let arguments = ["--seconds", "301", "--smoke"].map(str::to_owned);

        assert!(Options::parse_arguments(&arguments).is_err());
    }

    #[test]
    fn accepts_one_second_in_smoke_mode() {
        // The actual parser preserves the constrained mode's shortest timed observation.
        let arguments = ["--smoke", "--seconds", "1"].map(str::to_owned);

        let options = Options::parse_arguments(&arguments).unwrap();

        assert_eq!(options.seconds, Some(1));
    }
}
