mod agent;
mod bounded;
mod bundle;
mod chart_axes;
mod charts;
#[cfg(feature = "automation")]
mod control;
mod data;
mod diagnostics;
#[cfg(any(test, feature = "automation"))]
mod footprint;
mod hardware;
mod hardware_animation;
mod hardware_layout;
mod hardware_motion;
mod live_app_charts;
mod live_app_views;
mod live_chart_view;
mod live_controls;
mod live_cpu;
mod live_cpu_history;
mod live_dashboard;
mod live_executables;
mod live_hardware;
mod live_hover;
mod live_inventory;
mod live_launch;
mod live_memory;
mod live_panel_table;
mod live_plot;
mod live_presentation;
mod live_process_history;
mod live_projection;
mod live_range;
mod live_range_menu;
mod live_rankings;
mod live_request;
#[cfg(feature = "automation")]
mod live_resume_metrics;
mod live_routes;
mod live_row_splice;
mod live_sections;
mod live_settings;
mod live_settings_retention;
mod live_source_mode;
mod live_tables;
mod live_thermal_pressure;
mod live_timer;
mod live_unrecorded;
mod live_views;
mod live_wake;
mod live_wheel;
mod menu_bar;
mod native_input;
mod native_text;
mod native_workflows;
mod performance;
mod render_evidence;
mod time_range;

#[cfg(test)]
mod contrast_tests;
#[cfg(test)]
#[path = "live_process_history_tests.rs"]
pub(crate) mod process_history_tests;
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
    diagnostics::initialize()?;
    if std::env::args().nth(1).as_deref() == Some("--bundle") {
        return bundle::create();
    }
    let options = performance::Options::parse()?;
    // The check was that polars' block of zeros took no resident pages, which holds with no
    // polars linked. The bundle recipe passes the flag until it drops it, and opens no window.
    if options.check() {
        eprintln!("flightdeck --check: the app links no polars, so it holds no block of zeros");
        return Ok(());
    }
    live_launch::run(&options)
}
