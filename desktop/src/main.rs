mod account;
mod alert;
mod app_bundle;
mod app_log;
mod application_menus;
mod bundle;
mod chart_axes;
mod charts;
#[cfg(feature = "automation")]
mod control;
mod data;
#[cfg(feature = "automation")]
mod descriptor_trial;
mod diagnostics;
#[cfg(any(test, feature = "automation"))]
mod footprint;
mod hour_cycle;
mod large_blocks;
mod launchd;
mod live_bar_control;
mod live_board;
mod live_board_arrange;
mod live_board_bar;
mod live_board_condense;
mod live_board_format;
mod live_board_ids;
mod live_board_ranges;
mod live_board_table;
mod live_chart_view;
mod live_controls;
mod live_dashboard;
mod live_dashboards;
mod live_graph_readings;
mod live_graphs;
mod live_happened;
mod live_hover;
mod live_icons;
mod live_inventory;
mod live_lasting;
mod live_launch;
mod live_let_go;
mod live_minutes;
mod live_notices;
mod live_plot;
mod live_projection;
mod live_purpose;
mod live_range;
mod live_range_menu;
mod live_repeats;
mod live_request;
#[cfg(feature = "automation")]
mod live_resume_metrics;
mod live_routes;
mod live_sensors;
mod live_settings;
#[cfg(feature = "process-history")]
mod live_settings_history;
mod live_settings_menu_bar;
mod live_settings_retention;
mod live_settings_space;
mod live_simple;
mod live_source_mode;
mod live_split_recorded;
mod live_started;
mod live_still;
mod live_stretches;
mod live_thermal_pressure;
mod live_this_mac;
mod live_time_navigation;
mod live_timer;
mod live_updates;
mod live_wake;
mod live_week;
mod live_words;
mod menu_bar;
mod menu_bar_choice;
mod menu_bar_color_panel;
mod menu_bar_graph;
mod menu_bar_layout;
mod menu_bar_paint;
mod menu_bar_popover;
mod menu_bar_recent;
mod menu_bar_showing;
mod native_input;
mod native_text;
mod native_text_keys;
mod native_workflows;
mod performance;
mod range_words;
mod recording_strip;
mod relaunch;
mod render_evidence;
mod termination;
mod time_range;

#[cfg(test)]
mod contrast_tests;
#[cfg(test)]
mod tests;

use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("flightdeck: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let first = std::env::args_os().nth(1);
    match first.as_ref().and_then(|word| word.to_str()) {
        #[cfg(feature = "automation")]
        Some("--descriptor-child") if std::env::args_os().len() == 2 => {
            return Ok(descriptor_trial::child()?);
        }
        #[cfg(feature = "automation")]
        Some("--descriptor-trial") if std::env::args_os().len() == 3 => {
            let mode = std::env::args_os().nth(2).ok_or("missing trial mode")?;
            return Ok(control::headless::run_trial(
                mode.to_str().ok_or("invalid trial mode")?,
            )?);
        }
        #[cfg(feature = "automation")]
        Some("--descriptor-trial-job") if std::env::args_os().len() == 3 => {
            let socket = std::env::args_os().nth(2).ok_or("missing trial socket")?;
            control::headless::run_trial_job(std::path::Path::new(&socket));
            return Ok(());
        }
        #[cfg(feature = "automation")]
        Some("--installed") if std::env::args_os().len() == 3 => {
            let identity = std::env::args().nth(2).ok_or("missing identity")?;
            return Ok(control::installed::run(&identity)?);
        }
        Some("--installed") => {
            return Err("--installed needs automation and release or build".into());
        }
        Some(relaunch::FLAG) => return Ok(relaunch::run()?),
        Some(relaunch::EARLIER_FLAG) => return relaunch::run_earlier(),
        Some("--descriptor-trial" | "--descriptor-trial-job" | "--descriptor-child") => {
            return Err("descriptor trials need automation and exactly one mode".into());
        }
        _ => {}
    }
    diagnostics::initialize()?;
    if first.as_deref() == Some(std::ffi::OsStr::new("--bundle")) {
        return bundle::create();
    }
    if let Some(recording) = read_recording()? {
        return read(&recording);
    }
    let options = performance::Options::parse()?;
    live_launch::run(&options)
}

/// Answers the commands of the standard input about the pages of `recording`, with no window.
fn read(recording: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "automation")]
    return Ok(control::headless::run(recording)?);
    #[cfg(not(feature = "automation"))]
    return Err(format!(
        "--read {} needs a build with the automation feature, which the bundle leaves out",
        recording.display()
    )
    .into());
}

/// The recording `--read PATH` names, whose pages the run answers commands about with no window:
/// none where the launch asks for a window.
fn read_recording() -> Result<Option<std::path::PathBuf>, String> {
    let mut arguments = std::env::args_os().skip(1).take(3);
    if arguments.next().as_deref() != Some(std::ffi::OsStr::new("--read")) {
        return Ok(None);
    }

    match (arguments.next(), arguments.next()) {
        (Some(recording), None) => Ok(Some(recording.into())),
        _ => Err("--read takes the path of one recording and nothing else".to_owned()),
    }
}
