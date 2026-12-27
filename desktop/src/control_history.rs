//! Exercise the real Settings controls and recording supervisor on GPUI's
//! test platform. Only the controlled child can supply private detail.
use super::{
    Pages, Recorded, TestAppContext, WindowOptions, command_channel, install, success,
    trial_counts, trial_open, trial_recorded,
};
use crate::descriptor_trial::Session;
use crate::live_launch;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

struct Observed {
    first: u64,
    last: u64,
    report: Value,
}

pub(super) fn run() -> Result<String, String> {
    crate::render_evidence::silence();
    log::set_max_level(log::LevelFilter::Error);
    crate::descriptor_trial::settings(inspect, after_exit)
}

fn inspect(session: &mut Session<'_>) -> Result<Observed, String> {
    let mut pages = open(session)?;
    if pages
        .ask("process-history files on")
        .starts_with(r#"{"ok":true"#)
    {
        return Err("enabled a source outside Settings".into());
    }
    let initial = choose(&mut pages, "settings")?;
    if session.published()? != [0, 0] {
        return Err("published without consent".into());
    }
    choose(&mut pages, "process-history files on")?;
    let enabled = choose(&mut pages, "process-history network on")?;
    wait(&mut pages, || {
        Ok(session.published()?.iter().all(|count| *count >= 3))
    })?;
    let first = session.completed()?;
    let live = trial_recorded(&session.child, first, 0)?;
    drop(pages);

    let mut pages = open(session)?;
    if choose(&mut pages, "settings")? != enabled {
        return Err("permissions changed on restart".into());
    }
    let (reopened, remaining) = withdraw_files(&mut pages, session, first, &enabled)?;
    session.add_pair()?;
    let before = session.published()?[1];
    wait(&mut pages, || Ok(session.published()?[1] >= before + 3))?;
    let last = session.completed()?;
    drop(pages);
    let deleted = session.published()?[0] == 0;
    let report = json!({
        "initial":initial, "enabled":enabled, "live":live, "reopened":reopened,
        "remaining":remaining, "deleted":deleted
    });
    Ok(Observed {
        first,
        last,
        report,
    })
}

fn withdraw_files(
    pages: &mut Pages,
    session: &Session<'_>,
    first: u64,
    enabled: &Value,
) -> Result<(Value, Value), String> {
    let mut held = trial_open(&session.child, first)?;
    let reopened = trial_counts(&mut held)?;
    if pages
        .ask("process-history files delete")
        .starts_with(r#"{"ok":true"#)
    {
        return Err("deleted a history without confirmation".into());
    }
    choose(pages, "process-history files off")?;
    if choose(pages, "process-history files keep")? != *enabled {
        return Err("cancel discarded the grant".into());
    }
    choose(pages, "process-history files off")?;
    let remaining = choose(pages, "process-history files delete")?;
    if trial_counts(&mut held)?["files"] != json!({"status":"Denied"}) {
        return Err("revoked file history still visible on a held card".into());
    }
    Ok((reopened, remaining))
}

fn after_exit(child: &Recorded, observed: Observed) -> Result<String, String> {
    let mut report = observed.report;
    for (time, key) in [(observed.first, "prior"), (observed.last, "continued")] {
        let mut detail = trial_recorded(child, time, 0)?;
        if detail["files"] != json!({"status":"Denied"}) {
            return Err("revoked file history still available".into());
        }
        report[key] = detail["network"].take();
    }
    Ok(success(&report))
}

fn open(session: &Session<'_>) -> Result<Pages, String> {
    let context = TestAppContext::single();
    let (commands, receiver) = command_channel();
    let recording = session.child.path.clone();
    context.update(|cx| live_launch::install_history_trial(&recording, session.parent, cx))?;
    context
        .update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                crate::native_workflows::create_dashboard_from_files(
                    crate::live_dashboards::EVERYTHING_ROUTE.into(),
                    None,
                    recording,
                    Box::new(SystemTime::now),
                    cx,
                )
            })
        })
        .map_err(|error| format!("could not open live settings: {error}"))?;
    context.update(|cx| install(receiver, cx));
    let mut pages = Pages { context, commands };
    wait(&mut pages, || Ok(true))?;
    Ok(pages)
}

fn wait(pages: &mut Pages, ready: impl Fn() -> Result<bool, String>) -> Result<(), String> {
    for _ in 0..200 {
        if pages.context.update(live_launch::history_tick) && ready()? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("timed out waiting for the history recorder".into())
}

fn choose(pages: &mut Pages, command: &str) -> Result<Value, String> {
    if !pages.ask(command).starts_with(r#"{"ok":true"#) {
        return Err(format!("Settings refused {command}"));
    }
    let mut page: Value =
        serde_json::from_str(&pages.answer("page")).map_err(|_| "invalid Settings page")?;
    let choices = page["result"]["settings"]["process_history"].take();
    if !choices.is_object() {
        return Err("missing process history controls".into());
    }
    Ok(choices)
}
