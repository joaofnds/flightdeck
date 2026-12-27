//! Shorten retention while a card still holds both original lists.
use super::super::trial_checked;
use super::{
    Pages, Recorded, Session, advance, choose, inspect_enable, open, success, trial_counts,
    trial_recorded,
};
use recording_files::directory::Directory;
use recording_files::retention::RetentionPeriod;
use serde_json::{Value, json};
use std::path::PathBuf;

struct Cut {
    held: Pages,
    before: Value,
    expired: Value,
    retained: Value,
    recent: u64,
    batches: Vec<PathBuf>,
}

pub(super) fn run() -> Result<String, String> {
    crate::descriptor_trial::settings(shorten, after_exit)
}

fn shorten(session: &mut Session<'_>) -> Result<Cut, String> {
    let mut pages = open(session)?;
    let root = Directory::open(&session.children[0].path).map_err(|error| error.to_string())?;
    let original = RetentionPeriod::from_seconds(120).ok_or("unsupported two-minute period")?;
    original.write(&root).map_err(|error| error.to_string())?;
    inspect_enable(&mut pages, session)?;
    advance(&mut pages, 5)?;
    let first = session.completed()?;
    // End the run so all its batches can expire together, even across a minute boundary.
    drop(pages);
    let [mut batches, sockets] = session.batches()?;
    if batches.is_empty() || sockets.is_empty() {
        return Err("missing initial history batch".into());
    }
    batches.extend(sockets);
    session.change_first()?;
    let child = &session.children[0];
    let recent = shorten_record_minute(session)?;

    let mut pages = open(session)?;
    let mut held = trial_checked(child, first, 0)?;
    let before = trial_counts(&mut held)?;
    choose(&mut pages, "settings")?;
    choose(&mut pages, "retention less")?;
    choose(&mut pages, "retention delete")?;
    if RetentionPeriod::read(&root)
        .map_err(|error| error.to_string())?
        .seconds()
        != 60
    {
        return Err("retention did not shorten to one minute".into());
    }
    advance(&mut pages, 4)?;
    let expired = trial_counts(&mut held)?;
    removed(&batches)?;
    let retained = trial_recorded(child, recent, 1)?;
    choose(&mut pages, "retention more")?;
    advance(&mut pages, 3)?;
    if RetentionPeriod::read(&root).map_err(|error| error.to_string())? != original {
        return Err("retention did not return to two minutes".into());
    }
    Ok(Cut {
        held,
        before,
        expired,
        retained,
        recent,
        batches,
    })
}

fn after_exit(children: &[Recorded; 2], mut cut: Cut) -> Result<String, String> {
    removed(&cut.batches)?;
    if trial_counts(&mut cut.held)? != cut.expired {
        return Err("lengthening retention changed the expired card".into());
    }
    let reopened = trial_recorded(&children[0], cut.recent, 1)?;
    Ok(success(&json!({
        "before":cut.before, "expired":cut.expired, "retained":cut.retained, "reopened":reopened
    })))
}

fn shorten_record_minute(session: &Session<'_>) -> Result<u64, String> {
    // Let every initial observation age past a minute. Check progress
    // every five ticks to keep each wait within the recorder timeout.
    let mut pages = open(session)?;
    for _ in 0..13 {
        advance(&mut pages, 5)?;
    }
    session.completed()
}

fn removed(batches: &[PathBuf]) -> Result<(), String> {
    for batch in batches {
        if batch.try_exists().map_err(|error| error.to_string())? {
            return Err("expired history batch still on disk".into());
        }
    }
    Ok(())
}
