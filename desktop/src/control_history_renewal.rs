//! A new socket permission covers fresh observations of long-lived
//! listeners, even when the process and every handle are unchanged.
use super::super::{Source, descriptors, trial_checked};
use super::{
    Recorded, Session, advance, choose, inspect_enable, open, restart, success, trial_counts,
    trial_recorded, withdrawal::files_only,
};
use serde_json::{Value, json};

struct Renewal {
    saved: u64,
    before_deletion: u64,
    disabled: u64,
    short_lived: Recorded,
    last_disabled: u64,
    renewed: u64,
    restarted: u64,
    before: Value,
    held: Value,
}

pub(super) fn run() -> Result<String, String> {
    crate::descriptor_trial::settings(renew, after_exit)
}

fn renew(session: &mut Session<'_>) -> Result<Renewal, String> {
    let mut pages = open(session)?;
    let (_, enabled) = inspect_enable(&mut pages, session)?;
    advance(&mut pages, 5)?;
    let saved = session.completed()?;
    drop(pages);

    session.finish_changes(1)?;
    let mut card = trial_checked(&session.children[1], saved, 4)?;
    let before = trial_counts(&mut card)?;
    let mut pages = open(session)?;
    choose(&mut pages, "settings")?;
    advance(&mut pages, 4)?;
    let before_deletion = session.completed()?;
    choose(&mut pages, "process-history network off")?;
    if choose(&mut pages, "process-history network delete")?
        != json!({"files":"on","network":"off"})
    {
        return Err("socket history stayed enabled".into());
    }

    session.add_first_pair()?;
    let (short_lived, disabled) = session.short_lived(|| {
        advance(&mut pages, 5)?;
        session.completed()
    })?;
    let last_disabled = session.latest()?;
    if choose(&mut pages, "process-history network on")? != enabled {
        return Err("could not restore socket history".into());
    }

    session.change_first()?;
    advance(&mut pages, 5)?;
    let renewed = session.completed()?;
    drop(pages);

    let restarted = restart(session, &enabled)?;
    let held = trial_counts(&mut card)?;
    // Revealing files would reread both sources under the new permission.
    // Inspect the original card before any action replaces it.
    if session.children[1].opened.is_some() {
        descriptors::without_rows(&mut card, Source::Network).map_err(|error| error.to_string())?;
    }

    Ok(Renewal {
        saved,
        before_deletion,
        disabled,
        short_lived,
        last_disabled,
        renewed,
        restarted,
        before,
        held,
    })
}

fn after_exit([changing, steady]: &[Recorded; 2], observed: Renewal) -> Result<String, String> {
    let times = [
        observed.saved,
        observed.before_deletion,
        observed.disabled,
        observed.last_disabled,
        observed.renewed,
        observed.restarted,
    ];
    if !times.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err("missing distinct seconds across socket renewal".into());
    }

    let mut report = json!({});
    report["before"] = observed.before;
    report["held"] = observed.held;
    for (key, time, pairs) in [
        ("saved", observed.saved, 0),
        ("before_deletion", observed.before_deletion, 0),
        ("disabled", observed.disabled, 1),
        ("last_disabled", observed.last_disabled, 1),
    ] {
        report[key] =
            files_only(changing, time, pairs).map_err(|error| format!("{key}: {error}"))?;
    }
    report["short_lived"] = files_only(&observed.short_lived, observed.disabled, 2)?;
    report["steady_old"] = files_only(steady, observed.saved, 4)?;
    report["steady_new"] = trial_recorded(steady, observed.renewed, 4)?;
    report["renewed"] = trial_recorded(changing, observed.renewed, 2)?;
    report["restarted"] = trial_recorded(changing, observed.restarted, 2)?;

    Ok(success(&report))
}
