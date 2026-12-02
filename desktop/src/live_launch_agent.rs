//! In a test build, the launches that register, undo or hand over to the app's launch agent, and
//! the agent's own run. Release builds have none of it until the switch to the recording
//! process's files, which turns it on in one release.

use std::path::PathBuf;

use gpui::App;

use super::{
    Installed, background, collection, delete_older_recording, personal, preferences_path,
    recording, reopening, run_install, session,
};
use crate::performance::Options;

/// Where a launch's window opens: nowhere, as in a launch that registers, undoes or hands over to
/// the agent; in this process, shown; or in this process as the agent's, labeled, shut until the
/// user asks for it.
pub(super) enum Window {
    None,
    Shown,
    Agent(String),
}

/// Registers, undoes or hands over to the app's launch agent where the launch asks it, and says
/// where the launch's window opens. A failed registration of a launch that would hand over leaves
/// the window to open here, with the reason on standard error, so the user still gets a window.
pub(super) fn launch(options: &Options) -> Result<Window, Box<dyn std::error::Error>> {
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

/// Runs the app as the agent labeled `label`: the user's own window, shut until the user asks for
/// it, recording all the while, and quitting at launchd's SIGTERM as at a Quit.
pub(super) fn run(options: &Options, label: String) -> Result<(), Box<dyn std::error::Error>> {
    let root = recording(options)?;
    delete_older_recording(&root, options);
    let collector = session(&root, options)?;
    let (store, _handle) = crate::live_source::store_start(&root)?;
    let reopening = reopening(root, options, false);
    assert!(
        reopening.is_some(),
        "the agent runs the user's own window only"
    );
    let preferences_path = preferences_path(options, false);
    let application = crate::diagnostics::application();
    crate::diagnostics::verify_text_backend(&application.text_system())?;
    application.on_reopen(background::show);
    let application = application.with_windowing(gpui::WindowingRequest::Headless);
    application.run(move |cx: &mut App| {
        run_install(
            Installed {
                store: Some(store),
                collector,
                preferences_path,
                reopening,
            },
            cx,
        );
        run_start(&label, cx);
    });
    Ok(())
}

/// Records with no window and listens for the user's request and for launchd's SIGTERM.
fn run_start(label: &str, cx: &mut App) {
    if let Err(error) = collection::start_recording_timer(cx) {
        eprintln!("Flightdeck's agent cannot record without its window: {error}");
        cx.quit();
        return;
    }
    crate::agent::handover::answer(label, background::show, cx);
    if let Err(error) = crate::agent::termination::quit_on_terminate(cx) {
        eprintln!("Flightdeck's agent ends at SIGTERM without a Quit: {error}");
    }
}
