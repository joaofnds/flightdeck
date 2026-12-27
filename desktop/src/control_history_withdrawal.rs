//! Withdraw internet history with a saved card open and both sources
//! recording another minute. Local socket paths belong to file history.
use super::super::{Source, descriptors, trial_checked};
use super::{
    Pages, Recorded, Session, advance, choose, inspect_enable, minute_wait, open, success,
    trial_counts, trial_open,
};
use serde_json::{Value, json};

struct Withdrawal {
    saved: u64,
    pending: u64,
    through: u64,
    continued: u64,
    restarted: u64,
    report: Value,
}

pub(super) fn run() -> Result<String, String> {
    crate::descriptor_trial::settings(withdraw, after_exit)
}

fn withdraw(session: &mut Session<'_>) -> Result<Withdrawal, String> {
    let mut pages = open(session)?;
    let (_, enabled) = inspect_enable(&mut pages, session)?;
    let saved = withdraw_saved(&mut pages, session)?;
    // Keep the second child's listeners revealed while the first changes.
    session.finish_changes(1)?;
    let mut card = trial_checked(&session.children[1], saved, 4)?;
    let before = trial_counts(&mut card)?;
    choose(&mut pages, "process-history network off")?;
    if choose(&mut pages, "process-history network keep")? != enabled
        || trial_counts(&mut card)? != before
    {
        return Err("cancelling socket deletion changed the history".into());
    }
    let published = session.published()?;
    session.add_first_pair()?;
    advance(&mut pages, 5)?;
    let pending = session.completed()?;
    if session.published()? != published || pending % 60 > 54 {
        return Err("expected two unsaved histories before withdrawal".into());
    }
    choose(&mut pages, "process-history network off")?;
    let remaining = choose(&mut pages, "process-history network delete")?;
    let held = trial_counts(&mut card)?;
    if let Some(opened) = &session.children[1].opened {
        descriptors::after_deletion(&mut card, opened, 4, Source::Files)
            .map_err(|error| error.to_string())?;
    }
    // Keep the handles unchanged on both sides of confirmation.
    advance(&mut pages, 4)?;
    let through = session.completed()?;
    session.change_first()?;
    advance(&mut pages, 5)?;
    let continued = session.completed()?;
    withdrawn(session)?;
    drop(pages);

    let restarted = withdraw_restart(session, &remaining)?;
    withdrawn(session)?;
    if !(saved < pending && pending < through && through < continued && continued < restarted) {
        return Err("missing distinct seconds across withdrawal and restart".into());
    }
    Ok(Withdrawal {
        saved,
        pending,
        through,
        continued,
        restarted,
        report: json!({"before":before, "held":held, "remaining":remaining}),
    })
}

fn withdraw_saved(pages: &mut Pages, session: &Session<'_>) -> Result<u64, String> {
    // Avoid selecting a second while the two minute saves are in flight.
    for _ in 0..3 {
        advance(pages, 5)?;
        let saved = session.completed()?;
        if (3..=54).contains(&(saved % 60)) {
            minute_wait(pages, session, saved, session.published()?)?;
            return Ok(saved);
        }
    }
    Err("could not select a second before the minute save".into())
}

fn withdraw_restart(session: &Session<'_>, remaining: &Value) -> Result<u64, String> {
    let mut pages = open(session)?;
    if choose(&mut pages, "settings")? != *remaining {
        return Err("socket permission changed on restart".into());
    }
    advance(&mut pages, 4)?;
    session.completed()
}

fn withdrawn(session: &Session<'_>) -> Result<(), String> {
    if session.published()?[1] != 0 {
        return Err("socket history persisted after withdrawal".into());
    }
    Ok(())
}

fn after_exit(children: &[Recorded; 2], observed: Withdrawal) -> Result<String, String> {
    let child = &children[0];
    let mut report = observed.report;
    if observed.through - observed.pending > 12 {
        return Err("unexpected delay during withdrawal".into());
    }
    for (time, key, pairs) in [
        (observed.saved, "saved", 0),
        (observed.pending, "pending", 1),
        (observed.continued, "continued", 2),
        (observed.restarted, "restarted", 2),
    ] {
        report[key] =
            after_exit_card(child, time, pairs).map_err(|error| format!("{key}: {error}"))?;
    }
    for time in observed.pending + 1..=observed.through {
        let detail = after_exit_card(child, time, 1).map_err(|error| {
            format!("{} seconds after pending: {error}", time - observed.pending)
        })?;
        if detail != report["pending"] {
            return Err("file history changed during socket withdrawal".into());
        }
    }
    Ok(success(&report))
}

fn after_exit_card(child: &Recorded, time: u64, pairs: usize) -> Result<Value, String> {
    let mut pages = trial_open(child, time)?;
    let detail = trial_counts(&mut pages)?;
    if detail["files"]["status"] != "Observed" {
        return Err(format!("file history is {}", detail["files"]["status"]));
    }
    if let Some(opened) = &child.opened {
        descriptors::after_deletion(&mut pages, opened, pairs, Source::Files)
            .map_err(|error| error.to_string())?;
    }
    Ok(detail)
}
