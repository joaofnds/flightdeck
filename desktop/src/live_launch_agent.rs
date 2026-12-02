//! In a test build, the launches that register, undo or hand over to the app's launch agent, and
//! the agent's own run. Release builds have none of it until the switch to the recording
//! process's files, which turns it on in one release.

use gpui::App;

use super::{
    Installed, background, collection, delete_older_recording, preferences_path, recording,
    reopening, run_install, session,
};
use crate::agent::alert::UserNotifications;
use crate::agent::{Label, Launch, Reach, Run, bundle::Bundle, launchctl::Launchctl};
use crate::performance::Options;

/// What a launch runs once it has dealt with the agent.
pub(super) enum Next {
    /// It exits: it registered, undid or handed over to the agent.
    Exit,
    /// The window, in this process.
    InPlace,
    /// The agent of the label, its window shut until the user asks for it.
    Agent(Label),
}

/// Registers, undoes or hands over to the app's launch agent where the launch asks it, and says
/// what this process runs next.
pub(super) fn launch(options: &Options) -> Result<Next, Box<dyn std::error::Error>> {
    let launch = Launch::of(
        options.agent,
        options.bare,
        options.source.recording.as_deref(),
        Bundle::main()?,
    )?;
    let act = match launch {
        Launch::InPlace => return Ok(Next::InPlace),
        Launch::Agent(label) => return Ok(Next::Agent(label)),
        Launch::Act(act) => act,
    };
    let home = crate::agent::account_home()?;
    let agents = home.join("Library/LaunchAgents");
    let logs = home.join("Library/Logs");
    let reach = Reach {
        launchd: &mut Launchctl::new(),
        agents: &agents,
        logs: &logs,
        asking: crate::agent::handover::Notifications::new,
        alerting: &mut UserNotifications,
    };
    Ok(match crate::agent::act(act, reach)? {
        Run::Nothing => Next::Exit,
        Run::InPlace => Next::InPlace,
    })
}

/// Runs the app as the agent labeled `label`: the user's own window, shut until the user asks for
/// it, recording all the while, and quitting at launchd's SIGTERM as at a Quit. A start that
/// fails shows the user why, through `start_failed`.
pub(super) fn run(options: &Options, label: Label) -> Result<(), Box<dyn std::error::Error>> {
    if let Err(error) = crate::agent::log_bound() {
        eprintln!("Flightdeck's agent could not bound its log: {error}");
    }
    let started = run_prepare(options);
    let (installed, application) = match started {
        Ok(prepared) => prepared,
        Err(error) => {
            return Ok(crate::agent::start_failed(
                &error.to_string(),
                &mut UserNotifications,
            )?);
        }
    };
    application.run(move |cx: &mut App| {
        run_install(installed, cx);
        run_start(&label, cx);
    });
    Ok(())
}

/// What the agent runs on, and the app it runs in, with no window until the user asks for one.
fn run_prepare(
    options: &Options,
) -> Result<(Installed, gpui::Application), Box<dyn std::error::Error>> {
    let root = recording(options)?;
    delete_older_recording(&root, options);
    let collector = session(&root, options)?;
    // The window the user opens reads through a reader of its own, so the agent starts none.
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
    let installed = Installed {
        store: Some(store),
        collector,
        preferences_path,
        reopening,
    };
    Ok((
        installed,
        application.with_windowing(gpui::WindowingRequest::Headless),
    ))
}

/// Records with no window and listens for the user's request and for launchd's SIGTERM. A
/// recording that cannot tick shows the user why and quits.
fn run_start(label: &Label, cx: &mut App) {
    if let Err(error) =
        collection::start_recording_timer(cx, collection::start_recording_timer_ticks)
    {
        let reason = format!("Flightdeck's agent cannot record without its window: {error}");
        eprintln!("{reason}");
        let noticed = crate::agent::alert::Alerting::notice(
            &mut UserNotifications,
            "Flightdeck could not start",
            &reason,
        );
        if let Err(error) = noticed {
            eprintln!("Flightdeck could not show its alert: {error}");
        }
        cx.quit();
        return;
    }
    crate::agent::handover::listen(label, background::shown, Box::new(UserNotifications), cx);
    if let Err(error) = crate::agent::termination::quit_on_terminate(cx) {
        eprintln!("Flightdeck's agent ends at SIGTERM without a Quit: {error}");
    }
}
