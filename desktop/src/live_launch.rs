use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use gpui::{App, WindowOptions, px, size};

use crate::live_board::WINDOW_SIZE_MIN;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::DASHBOARDS;
use crate::live_plot::MacMotion;
use crate::live_routes::ROUTES;
use crate::performance::Options;
use crate::time_range::Range;

#[path = "live_launch_agent.rs"]
mod agent;
#[path = "live_app_nap.rs"]
mod app_nap;
#[path = "live_background.rs"]
mod background;
#[path = "live_launch_buffers.rs"]
mod buffers;
#[path = "live_launch_closed.rs"]
mod closed;
#[path = "collector_lifecycle_application.rs"]
mod collection;
#[path = "live_menu_bar.rs"]
mod menu_bar;
#[path = "live_popover.rs"]
mod popover;
#[path = "live_preferences.rs"]
mod preferences;
#[path = "recording_process.rs"]
mod recording_process;

pub(crate) use background::show_and;
#[cfg(feature = "automation")]
pub(crate) use background::{live_window, menu_bar_controls, shown};
#[cfg(feature = "automation")]
pub(crate) use buffers::screen_buffers;
#[cfg(any(test, feature = "automation"))]
pub(crate) use collection::collector_status;
#[cfg(feature = "process-history")]
pub(crate) use collection::process_history_enabled;
pub use collection::{
    collector_cleanup, collector_notice, collector_progress, collector_runs, collector_starts,
    retry_collector,
};
#[cfg(feature = "automation")]
pub(crate) use collection::{collector_pid, history_quit, history_tick, replay_history_burst};
pub(crate) use menu_bar::{
    choice as menu_bar_choice, choose as menu_bar_choose, pick_color as menu_bar_pick_color,
    pick_color_end as menu_bar_pick_color_end, said as menu_bar_said,
};
#[cfg(feature = "automation")]
pub(crate) use menu_bar::{menu_bar_graphs_inked, menu_bar_report};
#[cfg(feature = "automation")]
pub(crate) use popover::{popover_report, popover_window};
#[cfg(feature = "automation")]
pub(crate) use recording_process::exited_unreaped;

pub fn run(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    if !ROUTES.iter().any(|(route, _)| *route == options.page()) {
        return Err(format!("Unknown live route {}", options.page()).into());
    }

    if cfg!(not(feature = "automation")) {
        run_refuse_automation(options)?;
    }

    match agent::launch(options)? {
        agent::Next::Exit => return Ok(()),
        agent::Next::Agent(label) => return agent::run(options, label),
        agent::Next::InPlace => {}
    }
    let logged = run_log();
    if options.closed {
        return closed::run(options, logged);
    }
    let control = control(options)?;
    let (installed, files) = prepare(options, std::env::var_os("HOME").as_deref())?;
    let controlled = control.is_some();
    let opening = Opening {
        state: None,
        start: start(options, files),
        control,
        controlled,
    };
    let application = crate::diagnostics::application();
    crate::diagnostics::verify_text_backend(&application.text_system())?;
    if installed.reopening.is_some() {
        application.on_reopen(background::show);
    }
    application.run(move |cx: &mut App| {
        if logged {
            crate::agent::log_bound_keep(cx);
        }
        run_install(installed, cx);
        if let Err(error) = open_window(opening, cx) {
            eprintln!("Live window failed: {error}");
            cx.quit();
        }
    });
    Ok(())
}

/// Whether what a bundle's app says goes to its log, which it does where macOS gave it nowhere to
/// go. An app that could open no log runs all the same.
fn run_log() -> bool {
    match run_log_open() {
        Ok(logged) => logged,
        Err(error) => {
            eprintln!("Flightdeck writes no log: {error}");
            false
        }
    }
}

fn run_log_open() -> Result<bool, Box<dyn std::error::Error>> {
    let Some(bundle) = crate::agent::bundle::Bundle::main()? else {
        return Ok(false);
    };

    let logs = crate::agent::account_home()?.join("Library/Logs");
    Ok(crate::agent::log_open(&bundle.label, &logs)?)
}

/// Refuses what only a check of the app asks for, since the app a release ships takes no commands
/// and shows only what the Mac read.
fn run_refuse_automation(options: &Options) -> Result<(), String> {
    let asked = [("--control", &options.control), ("--play", &options.play)];
    for (flag, path) in asked {
        if let Some(path) = path {
            return Err(format!(
                "{flag} {} needs a build with the automation feature, which the bundle leaves out",
                path.display()
            ));
        }
    }
    Ok(())
}

/// The recording, preferences and window the app keeps across window closes.
struct Installed {
    collector: Box<recording_process::RecordingProcess>,
    preferences_path: Option<PathBuf>,
    reopening: Option<background::Reopening>,
    /// What brings the app back after a crash, where it comes back.
    returning: Option<crate::relaunch::Relaunch>,
}

/// Installs what `installed` holds in the app. An app with no window to reopen quits when its
/// last window closes.
fn run_install(installed: Installed, cx: &mut App) {
    let Installed {
        collector,
        preferences_path,
        reopening,
        returning,
    } = installed;
    cx.set_global(app_nap::AppNapExemption::begin());
    cx.set_global(MacMotion {
        reduced: || {
            objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
        },
    });
    crate::hour_cycle::follow_mac(cx);
    collection::install(collector, cx);
    if let Some(preferences_path) = preferences_path {
        preferences::install(preferences_path, cx);
        menu_bar::install_choice(cx);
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
    if let Some(returning) = &returning {
        crate::relaunch::install(returning, cx);
    }
}

/// What the window opens on.
struct Start {
    /// The page `--page` named, which opens over the page the user left open.
    named_page: Option<String>,
    /// The range `--minutes` named, which opens over the range the user left.
    named_range: Option<Range>,
    seconds: Option<u32>,
    /// The recording whose files draw every page.
    files: PathBuf,
}

#[cfg(test)]
pub(crate) use collection::tests::{
    install_missing as recorder_install_missing, tick_missing as recorder_tick_missing,
};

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
        window_min_size: Some(WINDOW_SIZE_MIN),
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
        // A window that keeps a third buffer draws all the same.
        if let Err(error) = buffers::limit(window) {
            eprintln!("Flightdeck could not limit its screen buffers: {error}");
        }
        let restored = state.is_some();
        let dashboard = create_dashboard(start, state, cx);
        if restored && !hidden {
            dashboard.update(cx, LiveDashboard::prepare_show);
        }
        dashboard.update(cx, |page, _| {
            // A window without layers has no charts, so this says why.
            match crate::live_plot::stage::install(window, crate::live_board::ink::WINDOW) {
                Ok(studio) => page.plots.draw_with(studio),
                Err(error) => eprintln!("Flightdeck cannot draw its charts: {error}"),
            }
        });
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
#[cfg(feature = "automation")]
fn control(options: &Options) -> Result<Option<Control>, String> {
    let path = options.control.as_deref();
    path.map(crate::control::serve).transpose()
}

/// Without the feature `run` has refused the flag.
#[cfg(not(feature = "automation"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "a build with the feature can fail to bind the socket"
)]
fn control(options: &Options) -> Result<Option<Control>, String> {
    assert!(options.control.is_none());
    Ok(None)
}

#[cfg(feature = "automation")]
fn install_control(control: Option<Control>, cx: &mut App) {
    if let Some(control) = control {
        crate::control::install(control, cx);
    }
}

/// Without the feature no control can exist, since `run` refuses the flag.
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
        if restored {
            return;
        }
        // Before the range has the files read, since a read under way holds the colors it began
        // with.
        dashboard.files_colors_share(preferences::colors(cx));
        dashboard.range_restore(range, cx);
        dashboard.board.condense = preferences::condense(cx);
        dashboard.updates = preferences::updates(cx);
        dashboard.native.notice = preferences::unread(cx);
        for shipped in &DASHBOARDS {
            if let Some(kept) = preferences::dashboard(shipped.route, cx) {
                dashboard.edit_restore(shipped.route, kept);
            }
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

/// The text `--play` names, whose play begins at the second the app starts in.
fn played(
    options: &Options,
) -> Result<Option<recording_process::Played>, Box<dyn std::error::Error>> {
    let Some(readings) = &options.play else {
        return Ok(None);
    };

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(Some(recording_process::Played {
        readings: std::path::absolute(readings)?,
        began: now.as_secs(),
    }))
}

/// Prepare the same recording for a plain launch and the launch agent. A launch naming
/// files keeps its data separate from the user's preferences and recording, and preferences only
/// where it names a folder for them.
fn prepare(
    options: &Options,
    home: Option<&std::ffi::OsStr>,
) -> Result<(Installed, PathBuf), Box<dyn std::error::Error>> {
    let (files, preferences_path) = if let Some(files) = &options.files {
        let kept = options.preferences.as_ref();
        (
            files.clone(),
            kept.map(|folder| folder.join(preferences::FILE_NAME)),
        )
    } else {
        let support = crate::performance::users_own_folder(home)?;
        // The recorder creates the recording itself and can start before preferences save.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(preferences::DIRECTORY_MODE)
            .create(&support)?;
        // Only the private histories refuse an open folder, so a failure stops no recording.
        if let Err(error) = prepare_folder(&support) {
            eprintln!("Flightdeck could not close its folder to other users: {error}");
        }
        (
            support.join("recording"),
            Some(support.join(preferences::FILE_NAME)),
        )
    };
    let agent = options.agent == Some(crate::agent::Request::Run);
    // An agent or a closed start that takes commands is otherwise the one a user has, menu bar
    // item included, since its life is what the commands are there to check.
    let users = agent || options.closed;
    let controlled = options.control.is_some() && !users;
    let reopening =
        (options.files.is_none() || controlled || users).then(|| background::Reopening {
            files: files.clone(),
            controlled,
        });
    let played = played(options)?;
    let recorder = if played.is_some() {
        "recording_play"
    } else {
        "collector"
    };
    let collector = Box::new(recording_process::RecordingProcess::new(
        recording_process::Configuration {
            binary: collector::helpers::helper(recorder)?,
            recording: files.clone(),
            played,
        },
    ));

    #[cfg(feature = "process-history")]
    let collector = {
        let mut collector = collector;
        if history_requested(options) {
            collector.history = Some(recording_process::HistoryScope::All);
        }
        collector
    };
    let installed = Installed {
        collector,
        preferences_path,
        reopening,
        returning: prepare_returning(options)?,
    };

    Ok((installed, files))
}

/// What brings the app `prepare` prepares back after a crash: nothing outside a bundle, which
/// Launch Services could not open, and nothing where the launch asked for what the app that comes
/// back would not show.
fn prepare_returning(
    options: &Options,
) -> Result<Option<crate::relaunch::Relaunch>, Box<dyn std::error::Error>> {
    let Some(arguments) = options.closed_arguments()? else {
        return Ok(None);
    };
    let Some(bundle) = crate::agent::bundle::Bundle::main()? else {
        return Ok(None);
    };

    let contents = collector::helpers::bundle_contents(&bundle.executable);
    let bundle = contents
        .and_then(Path::parent)
        .ok_or("Flightdeck's bundle has no folder")?;
    Ok(Some(crate::relaunch::Relaunch {
        bundle: bundle.to_path_buf(),
        arguments,
    }))
}

/// Closes `folder` to everyone but its user. A first start registers the launch agent before it
/// prepares, which makes the folder at the mode the umask leaves.
fn prepare_folder(folder: &Path) -> std::io::Result<()> {
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(folder)?;
    folder.set_permissions(std::fs::Permissions::from_mode(preferences::DIRECTORY_MODE))
}

#[cfg(feature = "process-history")]
pub(crate) fn history_clock() -> std::io::Result<recording_files::retention::ClockReading> {
    collector::recording::retention_reading(collector::clock::Timebase::read()?)
}

// In the app only its own live recording can resume a Settings grant.
// A development launch must opt in explicitly on an isolated recording.
#[cfg(feature = "process-history")]
fn history_requested(options: &Options) -> bool {
    #[cfg(feature = "automation")]
    return options.process_history;
    #[cfg(not(feature = "automation"))]
    return options.files.is_none() && options.play.is_none();
}

/// Run the same recording supervisor as the live window, narrowed to the
/// controlled children for the Settings check.
#[cfg(feature = "automation")]
pub(crate) fn install_history_trial(
    recording: &Path,
    parent: u64,
    cpu: Option<(collector::benchmark::Workload, u64)>,
    cx: &mut App,
) -> Result<(), String> {
    let path = recording.to_str().ok_or("invalid trial path")?;
    let arguments = ["--files", path, "--process-history"].map(str::to_owned);
    let options = Options::parse_arguments(&arguments).map_err(|error| error.to_string())?;
    let (mut installed, _) = prepare(&options, std::env::var_os("HOME").as_deref())
        .map_err(|error| error.to_string())?;
    installed.collector.history = Some(recording_process::HistoryScope::Children(parent, cpu));
    collection::install(installed.collector, cx);
    Ok(())
}
