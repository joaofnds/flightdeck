//! Renew one permission while the other keeps recording. Even unchanged
//! handles need a fresh observation under the new permission.
use super::super::{Source, descriptors, trial_checked};
use super::{
    Pages, Recorded, Session, advance, choose, inspect_enable, open, remaining_history, restart,
    source_name, success, trial_counts, trial_open, trial_recorded,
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

pub(super) fn run(source: Source) -> Result<String, String> {
    crate::descriptor_trial::settings(
        |session| renew(session, source),
        |children, observed| after_exit(children, observed, other(source)),
    )
}

fn other(source: Source) -> Source {
    match source {
        Source::Files => Source::Network,
        Source::Network => Source::Files,
    }
}

fn renew(session: &mut Session<'_>, source: Source) -> Result<Renewal, String> {
    let mut pages = open(session)?;
    let (_, enabled) = inspect_enable(&mut pages, session)?;
    advance(&mut pages, 5)?;
    let saved = session.completed()?;
    drop(pages);

    session.finish_changes(1)?;
    let mut card = renew_card(&session.children[1], saved, source)?;
    let before = trial_counts(&mut card)?;
    let mut pages = open(session)?;
    choose(&mut pages, "settings")?;
    advance(&mut pages, 4)?;
    let before_deletion = session.completed()?;
    let name = source_name(source);
    choose(&mut pages, &format!("process-history {name} off"))?;
    let mut expected = enabled.clone();
    expected[name] = "off".into();
    if choose(&mut pages, &format!("process-history {name} delete"))? != expected {
        return Err(format!("unexpected permissions after deleting {name}"));
    }

    session.add_first_pair()?;
    let (short_lived, disabled) = session.short_lived(|| {
        advance(&mut pages, 5)?;
        session.completed()
    })?;
    let last_disabled = session.latest()?;
    if choose(&mut pages, &format!("process-history {name} on"))? != enabled {
        return Err(format!("could not restore {name} history"));
    }

    session.change_first()?;
    advance(&mut pages, 5)?;
    let renewed = session.completed()?;
    drop(pages);

    let restarted = restart(session, &enabled)?;
    let held = trial_counts(&mut card)?;
    // Revealing the other list would reread both sources under the new permission.
    // Inspect the original card before any action replaces it.
    if session.children[1].opened.is_some() {
        descriptors::without_rows(&mut card, source).map_err(|error| error.to_string())?;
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

fn renew_card(steady: &Recorded, saved: u64, source: Source) -> Result<Pages, String> {
    let mut card = trial_checked(steady, saved, 4)?;
    // Checking both lists leaves sockets visible. Switch back to files
    // when those are the rows that must disappear on the held card.
    if source == Source::Files
        && let Some(opened) = &steady.opened
    {
        descriptors::reveal_steady(&mut card, opened, source).map_err(|error| error.to_string())?;
    }
    Ok(card)
}

fn after_exit(
    [changing, steady]: &[Recorded; 2],
    observed: Renewal,
    remaining: Source,
) -> Result<String, String> {
    let times = [
        observed.saved,
        observed.before_deletion,
        observed.disabled,
        observed.last_disabled,
        observed.renewed,
        observed.restarted,
    ];
    if !times.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err("missing distinct seconds across history renewal".into());
    }

    after_exit_continuity(steady, &observed, remaining)?;

    let mut report = json!({});
    report["before"] = observed.before;
    report["held"] = observed.held;
    for (key, time, pairs) in [
        ("saved", observed.saved, 0),
        ("before_deletion", observed.before_deletion, 0),
        ("disabled", observed.disabled, 1),
        ("last_disabled", observed.last_disabled, 1),
    ] {
        report[key] = remaining_history(changing, time, pairs, remaining)
            .map_err(|error| format!("{key}: {error}"))?;
    }
    report["short_lived"] =
        remaining_history(&observed.short_lived, observed.disabled, 2, remaining)?;
    report["steady_old"] = remaining_history(steady, observed.saved, 4, remaining)?;
    report["steady_new"] = trial_recorded(steady, observed.renewed, 4)?;
    report["renewed"] = trial_recorded(changing, observed.renewed, 2)?;
    report["restarted"] = trial_recorded(changing, observed.restarted, 2)?;

    Ok(success(&report))
}

fn after_exit_continuity(
    steady: &Recorded,
    observed: &Renewal,
    remaining: Source,
) -> Result<(), String> {
    // Check the actual list every second. The unsupported count also
    // includes unnamed Unix sockets only while paths are enabled.
    if observed.renewed - observed.before_deletion > 20 {
        return Err("unexpected delay during renewal".into());
    }
    let name = source_name(remaining);
    let removed = source_name(other(remaining));
    for time in observed.before_deletion..=observed.renewed {
        let mut pages = trial_open(steady, time)?;
        let detail = trial_counts(&mut pages)?;
        if detail[name]["status"] != "Observed"
            || detail[name]["count"] != observed.before[name]["count"]
        {
            return Err(format!("{name} history interrupted at {time}"));
        }
        if time <= observed.last_disabled && detail[removed] != json!({"status":"No observation"}) {
            return Err(format!("earlier {removed} history visible at {time}"));
        }
        if let Some(opened) = &steady.opened {
            descriptors::reveal_steady(&mut pages, opened, remaining)
                .map_err(|error| format!("{name} at {time}: {error}"))?;
        }
    }
    Ok(())
}
