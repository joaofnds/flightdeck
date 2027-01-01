//! The app started with its window closed, as it comes back after a crash: it records from its
//! start and opens its window once the user opens the app again.

use gpui::App;

use super::{Control, Installed, background, collection, run_install};
use crate::agent::alert::{Alerting, UserNotifications};
use crate::performance::Options;

pub(super) fn run(options: &Options, logged: bool) -> Result<(), Box<dyn std::error::Error>> {
    let (installed, control, application) = prepare(options)?;

    application.run(move |cx: &mut App| {
        if logged {
            crate::agent::log_bound_keep(cx);
        }
        run_install(installed, cx);
        if record(cx) {
            super::install_control(control, cx);
        }
    });
    Ok(())
}

/// What an app with no window runs on, and the app it runs in, which opens its window when the
/// user opens the app again.
pub(super) fn prepare(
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
pub(super) fn record(cx: &mut App) -> bool {
    let started = collection::start_recording_timer(cx, collection::start_recording_timer_ticks);
    let Err(error) = started else {
        return true;
    };

    let reason = format!("Flightdeck cannot record without its window: {error}");
    eprintln!("{reason}");
    let noticed = UserNotifications.notice("Flightdeck could not start", &reason);
    if let Err(error) = noticed {
        eprintln!("Flightdeck could not show its alert: {error}");
    }
    cx.quit();
    false
}
