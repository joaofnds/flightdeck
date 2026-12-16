use std::path::PathBuf;

use gpui::{App, WindowOptions, px, size};

use crate::live_dashboard::LiveDashboard;
use crate::live_routes::ROUTES;
use crate::performance::Options;
use crate::time_range::Range;

#[path = "live_launch_agent.rs"]
mod agent;
#[path = "live_app_nap.rs"]
mod app_nap;
#[path = "live_background.rs"]
mod background;
#[path = "collector_lifecycle_application.rs"]
mod collection;
#[path = "older_recording.rs"]
mod older_recording;
#[path = "live_preferences.rs"]
mod preferences;
#[path = "recording_process.rs"]
mod recording_process;

#[cfg(feature = "automation")]
pub(crate) use background::menu_bar_controls;
#[cfg(feature = "automation")]
pub(crate) use background::shown;
pub use collection::{collector_cleanup, collector_progress, collector_status, retry_collector};

pub(crate) fn animate_fans(cx: &App) -> bool {
    preferences::animate_fans(cx)
}

pub(crate) fn animation_save_notice(cx: &App) -> Option<String> {
    preferences::animation_save_notice(cx)
}

pub(crate) fn set_animate_fans(enabled: bool, cx: &mut App) -> Result<(), String> {
    preferences::set_animate_fans(enabled, cx)
}

pub fn run(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    if !ROUTES.iter().any(|(route, _)| *route == options.page()) {
        return Err(format!("Unknown live route {}", options.page()).into());
    }

    match agent::launch(options)? {
        agent::Next::Exit => return Ok(()),
        agent::Next::Agent(label) => return agent::run(options, label),
        agent::Next::InPlace => {}
    }
    let control = control(options)?;
    let files = files(options)?;
    let older_expiry = older_recording_switch(options, &files)?;
    let collector = session(&files)?;
    let controlled = control.is_some();
    let reopening = (users_own(options) || controlled).then(|| background::Reopening {
        hardware: options.hardware,
        files: files.clone(),
        controlled,
    });
    let preferences_path = preferences_path(options);
    let opening = Opening {
        state: None,
        start: start(options, files),
        control,
        controlled,
    };
    let application = crate::diagnostics::application();
    crate::diagnostics::verify_text_backend(&application.text_system())?;
    if reopening.is_some() {
        application.on_reopen(background::show);
    }
    application.run(move |cx: &mut App| {
        run_install(
            Installed {
                collector,
                preferences_path,
                reopening,
                older_expiry,
            },
            cx,
        );
        if let Err(error) = open_window(opening, cx) {
            eprintln!("Live window failed: {error}");
            cx.quit();
        }
    });
    Ok(())
}

/// What a live app runs on before its first window: the recording, the user's preferences, and,
/// for the user's own window, what keeps collection running with it shut and what deletes the
/// older recording by the retention period.
struct Installed {
    collector: Box<recording_process::RecordingProcess>,
    preferences_path: Option<PathBuf>,
    reopening: Option<background::Reopening>,
    older_expiry: Option<older_recording::Expiry>,
}

/// Installs what `installed` holds in the app. An app with no window to reopen quits when its
/// last window closes.
fn run_install(installed: Installed, cx: &mut App) {
    let Installed {
        collector,
        preferences_path,
        reopening,
        older_expiry,
    } = installed;
    cx.set_global(app_nap::AppNapExemption::begin());
    collection::install(collector, cx);
    if let Some(older_expiry) = older_expiry {
        older_recording::expiry_keep(older_expiry, cx);
    }
    if let Some(preferences_path) = preferences_path {
        preferences::install(preferences_path, cx);
    }
    if let Some(reopening) = reopening {
        // A controlled app observes a build, so it stays out of the user's menu bar.
        let menu_bar = !reopening.controlled;
        background::install(reopening, cx);
        if menu_bar {
            background::install_menu_bar(cx);
        }
    } else {
        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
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
    /// The recording whose files draw every page.
    files: PathBuf,
}

#[cfg(test)]
#[path = "live_launch_tests.rs"]
mod tests;

/// What the window of a launch given `options` opens on, drawn from `files`.
fn start(options: &Options, files: PathBuf) -> Start {
    Start {
        named_page: options.named_page.clone(),
        named_range: options
            .named_minutes
            .map(|minutes| Range::minutes(u64::from(minutes))),
        seconds: options.seconds,
        hardware: options.hardware,
        files,
    }
}

/// What a live window is made of when it opens.
struct Opening {
    state: Option<crate::live_dashboard::WindowState>,
    start: Start,
    /// The control socket's commands, which a launch that names a socket brings. Its window
    /// opens hidden.
    control: Option<Control>,
    /// Whether the app takes the control socket's commands, so the window reads its pages
    /// while hidden.
    controlled: bool,
}

/// Whether the window is the user's own, on the screen until they close it and recording into
/// their own recording, which a launch that names no files opens. A window that observes a build,
/// timed or under the control socket, records into files the launch names, so it never costs the
/// user their recording. Only the user's own window keeps their preferences, deletes an older
/// version's recording and asks that recording's recorder to stop. It outlives its closing, as
/// does a window under the control socket, whose commands close it and show it again.
fn users_own(options: &Options) -> bool {
    options.files.is_none()
}

/// Where the user's preferences are kept, or none for a window that is not theirs. A launch
/// that cannot find them goes on without them.
fn preferences_path(options: &Options) -> Option<PathBuf> {
    if !users_own(options) {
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
        state,
        start,
        control,
        controlled,
    } = opening;
    let title = crate::live_source_mode::SourceMode::Live.title();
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
        let restored = state.is_some();
        let dashboard = create_dashboard(start, state, cx);
        if restored && !hidden {
            dashboard.update(cx, |page, cx| page.prepare_show(cx));
        }
        crate::hardware_motion::observe_window(&dashboard, window, cx);
        background::keep_state(&dashboard, cx);
        // Controlled windows read their pages even while hidden.
        if !controlled {
            crate::live_dashboard::observe_visibility(&dashboard, window, cx);
        }
        preferences::follow(&dashboard, window, cx);
        dashboard
    })
    .map_err(|error| error.to_string())?;
    install_control(control, cx);

    if !hidden {
        cx.activate(true);
    }
    Ok(())
}

#[cfg(feature = "automation")]
type Control = crate::control::Commands;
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
        "--control {} needs a build with the automation feature, which the bundle leaves out",
        path.display()
    )
    .into());
}

#[cfg(feature = "automation")]
fn install_control(control: Option<Control>, cx: &mut App) {
    if let Some(control) = control {
        crate::control::install(control, cx);
    }
}

/// Without the feature no control can exist, since `control` refuses the flag.
#[cfg(not(feature = "automation"))]
fn install_control(control: Option<Control>, _cx: &mut App) {
    if let Some(control) = control {
        match control {}
    }
}

fn create_dashboard(
    mut start: Start,
    state: Option<crate::live_dashboard::WindowState>,
    cx: &mut App,
) -> gpui::Entity<LiveDashboard> {
    let restored = state.is_some();
    let page = preferences::page(start.named_page.take(), cx);
    let range = preferences::range(start.named_range, cx);
    let entity = match state {
        Some(state) => crate::native_workflows::restore_dashboard(state, cx),
        None => create_dashboard_new(page, &start, cx),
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

/// The new window `create_dashboard` opens on `page`, whose pages the files draw.
fn create_dashboard_new(page: String, start: &Start, cx: &mut App) -> gpui::Entity<LiveDashboard> {
    crate::native_workflows::create_dashboard_from_files(
        page,
        start.seconds,
        start.files.clone(),
        Box::new(std::time::SystemTime::now),
        cx,
    )
}

/// The files the launch records into through the recording process: those `--files` names, or,
/// for the user's own window, the files recording in the user's Flightdeck folder.
fn files(options: &Options) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(files) = &options.files {
        return Ok(files.clone());
    }

    Ok(application_support()?.join("recording"))
}

/// The recording an older version kept in the user's Flightdeck folder, whose recorder the user's
/// own window asks to stop, whose retention period it takes, and which it deletes once its newest
/// second leaves that period.
fn older_recording_root() -> Result<PathBuf, Box<dyn std::error::Error>> {
    Ok(application_support()?.join("flightdeck.recording"))
}

/// For the user's own window, ends the recording an older version kept in the user's Flightdeck
/// folder and gives what deletes it by the retention period of `files`. Another window leaves it
/// alone, since its files are not the user's recording.
fn older_recording_switch(
    options: &Options,
    files: &std::path::Path,
) -> Result<Option<older_recording::Expiry>, Box<dyn std::error::Error>> {
    if !users_own(options) {
        return Ok(None);
    }

    let older = older_recording_root()?;
    let expiry = older_recording::Expiry::begin(&older, files)
        .map_err(|error| format!("Could not verify prior recording and retention. {error}"))?;
    Ok(Some(expiry))
}

/// The directory Flightdeck keeps the user's files in.
fn application_support() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is unavailable")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Flightdeck"))
}

/// What records for the window `run` opens: the recording process on `files`.
fn session(
    files: &std::path::Path,
) -> Result<Box<recording_process::RecordingProcess>, Box<dyn std::error::Error>> {
    Ok(Box::new(recording_process::RecordingProcess::new(
        recording_process::Configuration {
            binary: collector::helpers::helper("collector")?,
            recording: files.to_owned(),
        },
    )))
}
