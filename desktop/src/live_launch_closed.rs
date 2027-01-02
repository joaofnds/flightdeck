//! The app started with its window closed, as it comes back after a crash: it records from its
//! start and opens its window once the user opens the app again.

use gpui::App;

use super::{Control, Installed, Output, background, collection, run_alert, run_install};
use crate::alert::UserNotifications;
use crate::app_log::Log;
use crate::performance::Options;

pub(super) fn run(
    options: &Options,
    log: Option<Log>,
    output: Output,
) -> Result<(), Box<dyn std::error::Error>> {
    let (installed, control, application) = run_prepare(options)?;

    application.run(move |cx: &mut App| {
        if let Some(log) = log {
            log.bound_keep(cx);
        }
        run_install(installed, cx);
        if run_record(output, cx) {
            super::install_control(control, cx);
        }
    });
    Ok(())
}

/// What an app with no window runs on, and the app it runs in, which opens its window when the
/// user opens the app again.
fn run_prepare(
    options: &Options,
) -> Result<(Installed, Option<Control>, gpui::Application), Box<dyn std::error::Error>> {
    let control = super::control(options)?;
    let (installed, _) = super::prepare(options, std::env::var_os("HOME").as_deref())?;
    assert!(installed.reopening.is_some());

    let application = crate::diagnostics::application();
    crate::diagnostics::verify_text_backend(&application.text_system())?;
    application.on_reopen(background::show);

    Ok((
        installed,
        control,
        application.with_windowing(gpui::WindowingRequest::Headless),
    ))
}

/// Records with no window, and says whether it does. A recording that cannot tick shows the
/// user why and quits the app.
fn run_record(output: Output, cx: &mut App) -> bool {
    let started = collection::start_recording_timer(cx, collection::start_recording_timer_ticks);
    let Err(error) = started else {
        return true;
    };

    let reason = format!("Flightdeck cannot record without its window: {error}");
    eprintln!("{reason}");
    run_alert(&reason, output, &mut UserNotifications);
    cx.quit();
    false
}
