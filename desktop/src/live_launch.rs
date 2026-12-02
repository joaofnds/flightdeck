use std::path::PathBuf;

use gpui::{App, WindowOptions, px, size};
use viewer::store::Store;

use crate::live_dashboard::{LiveDashboard, ROUTES};
use crate::live_source::Worker;
use crate::performance::Options;
use crate::time_range::Range;

#[path = "live_app_nap.rs"]
mod app_nap;
#[path = "live_background.rs"]
mod background;
#[path = "collector_lifecycle_application.rs"]
mod collection;
#[cfg(test)]
#[cfg(feature = "automation")]
#[path = "live_launch_latency_tests.rs"]
mod latency_tests;
#[path = "collector_lifecycle.rs"]
mod lifecycle;
#[path = "live_preferences.rs"]
mod preferences;
#[path = "collector_lifecycle_readiness.rs"]
mod readiness;
#[cfg(debug_assertions)]
#[path = "recording_process.rs"]
mod recording_process;

pub use collection::{collector_status, retry_collector};

pub(crate) fn animate_fans(cx: &App) -> bool {
    preferences::animate_fans(cx)
}

pub(crate) fn animation_save_notice(cx: &App) -> Option<String> {
    preferences::animation_save_notice(cx)
}

pub(crate) fn set_animate_fans(enabled: bool, cx: &mut App) -> Result<(), String> {
    preferences::set_animate_fans(enabled, cx)
}

pub fn probe(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let root = recording(options)?;
    let mut collector = if options.source.start_collector {
        let mut collector = lifecycle::CollectorSession::new(probe_configuration(&root, options)?);
        collector.tick();
        if let Some(failure) = collector.failure() {
            return Err(failure.to_owned().into());
        }

        Some(collector)
    } else {
        None
    };
    let prepared = match &mut collector {
        Some(collector) => readiness::wait(collector),
        None => Ok(()),
    };
    let outcome = prepared.and_then(|()| {
        if options.source.probe == crate::performance::ProbeMode::Soak {
            crate::live_probe::soak(root, options.seconds.unwrap_or(900))
        } else {
            crate::live_probe::run(root, options.seconds.unwrap_or(30))
        }
    });
    let stopped = match &mut collector {
        Some(collector) => collector.stop_and_wait(),
        None => Ok(()),
    };
    if let Err(error) = outcome {
        if let Err(shutdown) = stopped {
            eprintln!("Owned collector shutdown: {shutdown}");
        }
        return Err(error.into());
    }

    stopped?;
    Ok(())
}

pub fn run(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    run_validate(options)?;
    let agent_label = match agent_launch(options)? {
        Window::None => return Ok(()),
        Window::Shown => None,
        Window::Agent(label) => Some(label),
    };
    let control = control(options)?;
    let root = recording(options)?;
    delete_older_recording(&root, options);
    let collector = session(&root, options)?;
    // A recording opened read-only has no ring to follow, so the store does not hold it yet.
    let mode = if options.source.read_only() {
        crate::live_source_mode::SourceMode::Recorded
    } else {
        crate::live_source_mode::SourceMode::Live
    };
    let mut backend = None;
    Backend::start(&root, mode, &mut backend)?;
    let Some(Backend { worker, store }) = backend else {
        unreachable!("successful backend construction initializes its output");
    };
    let reopening = reopening(root, options, control.is_some());
    let preferences_path = preferences_path(options, control.is_some());
    let opening = Opening {
        worker,
        state: None,
        start: start(options),
        control,
    };
    let mut application = crate::diagnostics::application();
    crate::diagnostics::verify_text_backend(&application.text_system())?;
    if reopening.is_some() {
        application.on_reopen(background::show);
    }
    if agent_label.is_some() {
        // The agent's window stays shut until the user asks for it.
        assert!(
            reopening.is_some(),
            "the agent runs the user's own window only"
        );
        application = application.with_windowing(gpui::WindowingRequest::Headless);
    }
    application.run(move |cx: &mut App| {
        cx.set_global(app_nap::AppNapExemption::begin());
        if let Some(store) = store {
            crate::live_dashboard::install_store(store, cx);
        }

        collection::install(collector, cx);
        if let Some(preferences_path) = preferences_path {
            preferences::install(preferences_path, cx);
        }
        if let Some(reopening) = reopening {
            background::install(reopening, cx);
            background::install_menu_bar(cx);
        } else {
            cx.on_window_closed(|cx, _window_id| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        }
        run_window(agent_label, opening, cx);
    });
    Ok(())
}

/// Opens the launch's first window, or, in the agent, which opens its window only when the user
/// asks, records with no window and listens for the user's request and for launchd's SIGTERM.
fn run_window(agent_label: Option<String>, opening: Opening, cx: &mut App) {
    let Some(label) = agent_label else {
        if let Err(error) = open_window(opening, cx) {
            eprintln!("Live window failed: {error}");
            cx.quit();
        }
        return;
    };
    if let Err(error) = collection::start_recording_timer(cx) {
        eprintln!("Flightdeck's agent cannot record without its window: {error}");
        cx.quit();
        return;
    }
    crate::agent::handover::answer(&label, background::show, cx);
    if let Err(error) = crate::agent::termination::quit_on_terminate(cx) {
        eprintln!("Flightdeck's agent ends at SIGTERM without a Quit: {error}");
    }
    // The window the user opens reads through a reader of its own.
    drop(opening);
}

/// Refuses the options a live window cannot take.
fn run_validate(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    if !ROUTES.iter().any(|(route, _)| *route == options.page()) {
        return Err(format!("Unknown live route {}", options.page()).into());
    }

    if options.scrub {
        return Err("--scrub requires --reference".into());
    }

    if options.smoke() {
        return Err("--smoke requires --reference".into());
    }

    Ok(())
}

/// Where a launch's window opens: nowhere, as in a launch that registers, undoes or hands over to
/// the agent; in this process, shown; or in this process as the agent's, labeled, shut until the
/// user asks for it.
enum Window {
    None,
    Shown,
    Agent(String),
}

/// Registers, undoes or hands over to the app's launch agent where the launch asks it, and says
/// where the launch's window opens. A failed registration of a launch that would hand over leaves
/// the window to open here, with the reason on standard error, so the user still gets a window.
fn agent_launch(options: &Options) -> Result<Window, Box<dyn std::error::Error>> {
    use crate::agent::{Launch, bundle::Bundle, launchctl::Launchctl};

    let bundle = Bundle::main()?;
    let personal = personal(options, options.control.is_some());
    let launch = Launch::of(options.agent, personal, bundle.is_some());
    if launch == Launch::InPlace {
        return Ok(Window::Shown);
    }
    let Some(bundle) = bundle else {
        return Err("Flightdeck's agent runs only from the app's bundle".into());
    };
    let mut launchd = Launchctl::new();
    match launch {
        Launch::InPlace => unreachable!("an in-place launch returned above"),
        Launch::Agent => Ok(Window::Agent(bundle.identifier)),
        Launch::Register => {
            crate::agent::register(
                &agent_of(&bundle, options)?,
                &launch_agents()?,
                &mut launchd,
            )?;
            Ok(Window::None)
        }
        Launch::Unregister => {
            crate::agent::unregister(&bundle.identifier, &launch_agents()?, &mut launchd)?;
            Ok(Window::None)
        }
        Launch::HandOver => {
            let agent = agent_of(&bundle, options)?;
            if let Err(error) = crate::agent::register(&agent, &launch_agents()?, &mut launchd) {
                eprintln!(
                    "Flightdeck runs without its agent {}: {error}",
                    agent.label()
                );
                return Ok(Window::Shown);
            }
            let mut notifications = crate::agent::handover::Notifications::new(agent.label());
            crate::agent::handover::hand_over(&mut notifications)?;
            Ok(Window::None)
        }
    }
}

/// The agent of `bundle`, on the recording the launch records, if it names one.
fn agent_of(
    bundle: &crate::agent::bundle::Bundle,
    options: &Options,
) -> Result<crate::agent::Agent, String> {
    let recording = if options.source.start_collector {
        options.source.recording.as_deref()
    } else {
        None
    };
    crate::agent::Agent::new(
        &bundle.identifier,
        &bundle.executable,
        recording,
        bundle.environment.clone(),
    )
}

/// The directory launchd reads the user's agents from at login, in the home folder the user's
/// account names. `HOME` may name another, as in the sandbox Homebrew runs a cask's steps in.
fn launch_agents() -> Result<PathBuf, String> {
    Ok(crate::agent::account_home()?.join("Library/LaunchAgents"))
}

struct Backend {
    worker: Worker,
    store: Option<Store>,
}

impl Backend {
    fn start(
        root: &std::path::Path,
        mode: crate::live_source_mode::SourceMode,
        output: &mut Option<Self>,
    ) -> std::io::Result<()> {
        assert!(output.is_none());
        let (worker, store) = match mode {
            crate::live_source_mode::SourceMode::Recorded => {
                (Worker::start_recorded(root.to_owned())?, None)
            }
            crate::live_source_mode::SourceMode::Live => {
                let (store, handle) = crate::live_source::store_start(root)?;
                (
                    Worker::start_from_store(root.to_owned(), handle)?,
                    Some(store),
                )
            }
        };

        *output = Some(Self { worker, store });

        Ok(())
    }
}

/// What the window opens on.
struct Start {
    /// The page `--page` named, which opens over the page the user left open.
    named_page: Option<String>,
    /// The range `--minutes` named, which opens over the range the user left.
    named_range: Option<Range>,
    seconds: Option<u32>,
    hardware: bool,
}

#[cfg(test)]
#[path = "live_launch_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "live_launch_ingestion_tests.rs"]
mod ingestion_tests;

fn start(options: &Options) -> Start {
    Start {
        named_page: options.named_page.clone(),
        named_range: options
            .named_minutes
            .map(|minutes| Range::minutes(u64::from(minutes))),
        seconds: options.seconds,
        hardware: options.hardware,
    }
}

/// What a live window is made of when it opens.
struct Opening {
    worker: Worker,
    state: Option<crate::live_dashboard::WindowState>,
    start: Start,
    control: Option<Control>,
}

/// Collection outlives the window only for a launch that follows the live readings on the
/// screen. A recording opened read-only collects nothing, a timed run quits by itself, and a
/// window under the control socket keeps an isolated session.
fn reopening(root: PathBuf, options: &Options, controlled: bool) -> Option<background::Reopening> {
    if !personal(options, controlled) {
        return None;
    }

    if options.source.recording.is_some() {
        if !options.source.start_collector {
            return None;
        }
    }

    Some(background::Reopening {
        root,
        hardware: options.hardware,
    })
}

/// Whether the window is the user's own, on the screen until they close it. A window under
/// the control socket is isolated from preferences, a timed run quits to report how it ran, and
/// a test build's window over recording files keeps out of the user's folder.
fn personal(options: &Options, controlled: bool) -> bool {
    if controlled {
        return false;
    }

    #[cfg(debug_assertions)]
    if options.source.files.is_some() {
        return false;
    }

    options.seconds.is_none()
}

/// Where the user's preferences are kept, or none for a window that is not theirs. A launch
/// that cannot find them goes on without them.
fn preferences_path(options: &Options, controlled: bool) -> Option<PathBuf> {
    if !personal(options, controlled) {
        return None;
    }

    match preferences::path() {
        Ok(path) => Some(path),
        Err(error) => {
            eprintln!("Flightdeck keeps no preferences this run: {error}");
            None
        }
    }
}

fn open_window(opening: Opening, cx: &mut App) -> Result<(), String> {
    let Opening {
        worker,
        state,
        start,
        control,
    } = opening;
    let title = worker.mode().title();
    let hidden = control.is_some();
    let (bounds, display_id) = preferences::placement(size(px(1320.0), px(900.0)), cx);
    let window = WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        window_min_size: Some(size(
            px(preferences::WINDOW_SIDE_MIN),
            px(preferences::WINDOW_SIDE_MIN),
        )),
        // A controlled window starts hidden until an explicit show command.
        show: !hidden,
        focus: !hidden,
        // The window bar draws the title row itself, with the window buttons inside it as
        // the approved prototype shows them.
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: true,
            traffic_light_position: Some(gpui::point(px(18.0), px(17.0))),
        }),
        ..Default::default()
    };

    cx.open_window(window, move |window, cx| {
        let dashboard = create_dashboard(worker, start, state, cx);
        crate::hardware_motion::observe_window(&dashboard, window, cx);
        background::keep_reader(&dashboard, cx);
        // Controlled windows read their pages even while hidden.
        if control.is_none() {
            crate::live_dashboard::observe_visibility(&dashboard, window, cx);
        }
        install_control(control, &dashboard, window, cx);
        preferences::follow(&dashboard, window, cx);
        dashboard
    })
    .map_err(|error| error.to_string())?;

    if !hidden {
        cx.activate(true);
    }
    Ok(())
}

#[cfg(feature = "automation")]
type Control = std::sync::mpsc::Receiver<crate::control::Command>;
#[cfg(not(feature = "automation"))]
type Control = std::convert::Infallible;

/// Binds the control socket before the window opens, so a failure stops the launch.
fn control(options: &Options) -> Result<Option<Control>, Box<dyn std::error::Error>> {
    let Some(path) = &options.control else {
        return Ok(None);
    };

    #[cfg(feature = "automation")]
    return Ok(Some(crate::control::serve(path)?));
    #[cfg(not(feature = "automation"))]
    return Err(format!(
        "--control {} needs a build with --features automation",
        path.display()
    )
    .into());
}

#[cfg(feature = "automation")]
fn install_control(
    control: Option<Control>,
    dashboard: &gpui::Entity<LiveDashboard>,
    window: &mut gpui::Window,
    cx: &mut App,
) {
    if let Some(control) = control {
        crate::control::install(control, dashboard.clone(), window, cx);
    }
}

/// Without the feature no control can exist, since `control` refuses the flag.
#[cfg(not(feature = "automation"))]
fn install_control(
    control: Option<Control>,
    _dashboard: &gpui::Entity<LiveDashboard>,
    _window: &mut gpui::Window,
    _cx: &mut App,
) {
    if let Some(control) = control {
        match control {}
    }
}

fn create_dashboard(
    worker: Worker,
    start: Start,
    state: Option<crate::live_dashboard::WindowState>,
    cx: &mut App,
) -> gpui::Entity<LiveDashboard> {
    let restored = state.is_some();
    let page = preferences::page(start.named_page, cx);
    let range = preferences::range(start.named_range, cx);
    let entity = match state {
        Some(state) => crate::native_workflows::restore_dashboard(worker, state, cx),
        None => crate::native_workflows::create_dashboard(worker, page, start.seconds, cx),
    };
    entity.update(cx, |dashboard, cx| {
        dashboard.reveal_hardware = start.hardware;
        if !restored {
            dashboard.set_range(range, cx);
        }
    });
    if let Err(error) = collection::start_timer(&entity, cx) {
        entity.update(cx, |dashboard, _| dashboard.error = Some(error));
    }
    entity
}

pub fn recording(options: &Options) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(path) = &options.source.recording {
        return Ok(path.clone());
    }

    Ok(application_support()?.join("flightdeck.recording"))
}

/// Deletes an older version's recording at the default path when the user opens their own window,
/// so the launch starts a new one there, since no recorder of this version appends to it. A
/// recording the launch names stays, and so does the one a timed window or a window under the
/// control socket finds, since observing a build must not cost the user their recording. The
/// recorder's refusal reaches the status line in each of those, as it does for a recording that
/// fails to go here when the session would start a recorder over it.
fn delete_older_recording(root: &std::path::Path, options: &Options) {
    if !own_default_recording(options) {
        return;
    }

    match collector::recording::delete_older(root) {
        Ok(true) => eprintln!("Deleted the older recording at {}", root.display()),
        Ok(false) => {}
        Err(error) => eprintln!(
            "Could not check for an older recording to delete at {}: {error}",
            root.display()
        ),
    }
}

/// Whether the window is the user's own on the default recording: not timed, not under the
/// control socket, and on no recording the launch names. Only such a window deletes an older
/// version's recording, replaces another build's helpers, and stops the recording at its quit,
/// since a window that only observes a recording must not cost the user it.
fn own_default_recording(options: &Options) -> bool {
    if options.source.recording.is_some() {
        return false;
    }

    personal(options, options.control.is_some())
}

/// The directory Flightdeck keeps the user's files in.
fn application_support() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is unavailable")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Flightdeck"))
}

/// What records for the window `run` opens: in a test build given `--files`, the recording
/// process on those files, and otherwise the collector of the ring.
fn session(
    root: &std::path::Path,
    options: &Options,
) -> Result<collection::Session, Box<dyn std::error::Error>> {
    #[cfg(debug_assertions)]
    if let Some(files) = &options.source.files {
        return Ok(collection::Session::Files(Box::new(
            recording_process::RecordingProcess::new(recording_process::Configuration {
                binary: collector::helpers::helper("collector")?,
                recording: files.clone(),
            }),
        )));
    }
    Ok(lifecycle::CollectorSession::new(run_configuration(root, options)?).into())
}

/// The collector configuration of the window `run` opens.
fn run_configuration(
    root: &std::path::Path,
    options: &Options,
) -> Result<lifecycle::Configuration, Box<dyn std::error::Error>> {
    collector_configuration(root, options, own_default_recording(options))
}

/// The collector configuration of a headless probe, which is never the user's own window, so a
/// check of a development build neither stops the user's recording nor replaces its helpers.
fn probe_configuration(
    root: &std::path::Path,
    options: &Options,
) -> Result<lifecycle::Configuration, Box<dyn std::error::Error>> {
    collector_configuration(root, options, false)
}

fn collector_configuration(
    root: &std::path::Path,
    options: &Options,
    own_default_recording: bool,
) -> Result<lifecycle::Configuration, Box<dyn std::error::Error>> {
    let mode = if options.source.start_collector {
        lifecycle::Mode::Explicit
    } else {
        if options.source.recording.is_some() {
            lifecycle::Mode::Attach
        } else {
            lifecycle::Mode::Auto
        }
    };
    Ok(lifecycle::Configuration {
        root: root.to_owned(),
        binary: collector::helpers::helper("recorder")?,
        // A session on a recording of its own keeps its ring's lock file in the user's temporary
        // directory, which macOS clears, since only the app removes the file and a collector
        // that outlives the app leaves it behind.
        isolated_ring_directory: if options.source.recording.is_some() {
            Some(std::env::temp_dir())
        } else {
            None
        },
        mode,
        own_default_recording,
    })
}
