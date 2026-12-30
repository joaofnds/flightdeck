//! Check membership against the children we started, independently of the
//! recorder's selection. An empty archive cannot exempt a missing child.
use super::{
    Hold, Pages, Recorded, Session, Source, advance, current_time, inspect_enable, live_launch,
    now_ns, open, reopen, success, trial_absent_at, trial_counts, trial_open,
};
use crate::descriptor_trial::{journal_settings, recorded_identity};
use collector::descriptors::stream::EXIT_SOCKET;
use recording_files::directory::Directory;
use recording_files::lifecycle::sensitive::descriptors::minutes::check_counts;
use recording_files::open_file::{DecodedFile, DecodedSecond};
use recording_files::read::Place;
use recording_files::read::incident::visit_trial;
use recording_files::second::ProcessIdentity;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

pub(super) fn run() -> Result<String, String> {
    if !cfg!(debug_assertions) {
        return Err("eligibility needs a debug build to check each displayed handle".into());
    }
    journal_settings(record, |children, trial| after_exit(children, &trial))
}

struct Trial {
    before: [Hold; 2],
    during: [Hold; 2],
    exit: Exit,
    after: [Hold; 2],
    restarted: Hold,
    arrivals: [Recorded; 2],
    live_cards: usize,
    excluded: [Recorded; 2],
}

struct Exit {
    wall_ns: u64,
    reaped_ns: u64,
    hold: Hold,
}

fn record(session: &mut Session<'_>) -> Result<Trial, String> {
    session.finish_changes(0)?;
    session.finish_changes(1)?;
    let (mut pages, mut scanner) = record_open(session)?;
    let (_, enabled) = inspect_enable(&mut pages, session)?;
    advance(&mut pages, 3)?;

    let recorder = pages
        .context
        .read(live_launch::collector_pid)
        .ok_or("missing recorder")?;
    let excluded = |pid| {
        let mut process = recorded_identity(pid).map_err(|error| error.to_string())?;
        process.path.clone_from(&session.children[0].path);
        Ok::<_, String>(process)
    };
    let excluded = [excluded(std::process::id())?, excluded(recorder)?];
    let before = record_pair(&mut pages, session)?;
    // Both arrivals have equal counts. Keep one alive across the other's
    // exit so the paused sample has an unambiguous set of four lifetimes.
    let (survivor, (departed, during, exit)) =
        session.short_lived(|| record_exit(&mut pages, session, &mut scanner))?;
    let after = record_pair(&mut pages, session)?;
    pages.context.update(live_launch::history_quit)?;
    drop(pages);
    let ready_ns = now_ns()?;
    let mut pages = reopen(session, &enabled)?;
    let restarted = Hold {
        second: session.completed()?,
        ready_ns,
        until_ns: now_ns()?,
    };
    if restarted.second <= after[1].second {
        return Err("missing fresh sample on restart".into());
    }
    let arrivals = [departed, survivor];
    let live_cards = record_cards(&mut pages, &session.children, &arrivals, during[0].second)?;
    pages.context.update(live_launch::history_quit)?;
    Ok(Trial {
        before,
        during,
        exit,
        after,
        restarted,
        arrivals,
        live_cards,
        excluded,
    })
}

fn record_exit(
    pages: &mut Pages,
    session: &Session<'_>,
    scanner: &mut UnixStream,
) -> Result<(Recorded, [Hold; 2], Exit), String> {
    let (departed, (during, wall_ns)) = session.short_lived(|| {
        let during = record_pair(pages, session)?;
        scanner.write_all(b"?").map_err(|error| error.to_string())?;
        let mut wall = [0; 8];
        scanner
            .read_exact(&mut wall)
            .map_err(|error| format!("waiting for sample: {error}"))?;
        Ok((during, u64::from_le_bytes(wall)))
    })?;
    let reaped_ns = now_ns()?;
    scanner
        .write_all(&departed.id.to_le_bytes())
        .map_err(|error| error.to_string())?;
    let mut reply = [0];
    scanner
        .read_exact(&mut reply)
        .map_err(|error| format!("confirming selected child: {error}"))?;
    if reply != *b"R" {
        return Err("unconfirmed scan request".into());
    }
    advance(pages, 2)?;
    let exit = Exit {
        wall_ns,
        reaped_ns,
        hold: Hold {
            second: wall_ns / 1_000_000_000, // Floor to the containing second.
            ready_ns: during[0].ready_ns,
            until_ns: now_ns()?,
        },
    };
    Ok((departed, during, exit))
}

// Inspect the original run on the restarted live dashboard while its
// recorder is still sampling. Both arrivals have already been reaped.
fn record_cards(
    pages: &mut Pages,
    children: &[Recorded; 2],
    arrivals: &[Recorded; 2],
    second: u64,
) -> Result<usize, String> {
    use super::super::{descriptors, trial_command};
    trial_command(pages, "navigate apps-dashboard")?;
    trial_command(pages, &format!("inspect {second}"))?;
    trial_command(pages, "process find")?;
    let mut checked = 0;
    for (child, pairs) in children.iter().chain(arrivals).zip([0, 4, 2, 2]) {
        let opened = child.opened.as_ref().ok_or("missing child's handle list")?;
        trial_command(pages, &format!("process search {}", child.pid))?;
        trial_command(pages, &format!("process open {}", child.key))?;
        descriptors::during(pages, second, &child.key, opened, pairs)
            .map_err(|error| format!("live card {}: {error}", checked + 1))?;
        checked += 1;
        trial_command(pages, "process results")?;
    }
    Ok(checked)
}

fn record_open(session: &Session<'_>) -> Result<(Pages, UnixStream), String> {
    let root = session.children[0]
        .path
        .parent()
        .ok_or("missing trial directory")?;
    let path = root.join(EXIT_SOCKET);
    let listener = UnixListener::bind(&path).map_err(|error| error.to_string())?;
    listener
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let pages = open(session)?;
    // The helper connects before acknowledging startup. A restart must
    // take the ordinary path, even if the first session fails later.
    let (scanner, _) = listener
        .accept()
        .map_err(|error| format!("waiting for scanner: {error}"))?;
    std::fs::remove_file(path).map_err(|error| error.to_string())?;
    drop(listener);
    // The accepted stream can inherit nonblocking mode on macOS.
    scanner
        .set_nonblocking(false)
        .map_err(|error| error.to_string())?;
    let timeout = Some(Duration::from_secs(5));
    scanner
        .set_read_timeout(timeout)
        .map_err(|error| error.to_string())?;
    scanner
        .set_write_timeout(timeout)
        .map_err(|error| error.to_string())?;
    Ok((pages, scanner))
}

// Wait past transitions and leave a tick for the asynchronous scan.
fn record_pair(pages: &mut Pages, session: &Session<'_>) -> Result<[Hold; 2], String> {
    let ready_ns = now_ns()?;
    advance(pages, 2)?;
    let first = session.latest()?;
    advance(pages, 2)?;
    let until_ns = now_ns()?;
    let next = session.following(first)?;
    if next <= first {
        return Err("ambiguous sample seconds".into());
    }
    Ok([first, next].map(|second| Hold {
        second,
        ready_ns,
        until_ns,
    }))
}

struct Sample<'a> {
    hold: &'a Hold,
    place: Place,
    sampled_ns: u64,
    eligible: Vec<(&'a Recorded, ProcessIdentity, usize)>,
}

fn after_exit(children: &[Recorded; 2], trial: &Trial) -> Result<String, String> {
    let mut samples = Vec::with_capacity(6);
    for (holds, present) in [
        (&trial.before, false),
        (&trial.during, true),
        (&trial.after, false),
    ] {
        for hold in holds {
            samples.push(after_exit_sample(children, trial, hold, present)?);
        }
    }
    let parent = Directory::open(children[0].path.parent().ok_or("missing trial directory")?)
        .map_err(|error| error.to_string())?;
    let files = after_exit_archive(&parent, &samples, Source::Files, 5)?;
    let sockets = after_exit_archive(&parent, &samples, Source::Network, 3)?;
    let exit = after_exit_gap(children, trial, &parent)?;
    let mut observed = 0;
    let mut excluded = 0;
    let mut outside = 0;
    for sample in &samples {
        for (child, _, pairs) in &sample.eligible {
            sample.card(child, *pairs)?;
            observed += 1;
        }
        for process in &trial.excluded {
            let mut pages = trial_open(process, sample.hold.second)?;
            let lists = trial_counts(&mut pages)?;
            let empty = json!({"status":"No observation"});
            if lists["files"] != empty || lists["network"] != empty {
                return Err("private detail on an excluded process card".into());
            }
            excluded += 1;
        }
    }
    for hold in trial.before.iter().chain(&trial.after) {
        for child in &trial.arrivals {
            trial_absent_at(child, hold.second)?;
            outside += 1;
        }
    }
    Ok(success(&json!({
        "population": "controlled children", "live_cards_after_restart": trial.live_cards,
        "fresh_after_restart": [
            trial.restarted.card(&children[0], 0)?,
            trial.restarted.card(&children[1], 4)?
        ],
        "eligible": samples.iter().map(|sample| sample.eligible.len()).collect::<Vec<_>>(),
        "file_histories": files, "socket_histories": sockets,
        "observed_cards": observed, "excluded_cards": excluded, "outside_lifetime": outside,
        "exit_before_scan": exit
    })))
}

fn after_exit_gap(
    children: &[Recorded; 2],
    trial: &Trial,
    parent: &Directory,
) -> Result<Value, String> {
    let exit = &trial.exit;
    let mut sample = after_exit_sample(children, trial, &exit.hold, true)?;
    let [departed, survivor] = &trial.arrivals;
    if sample.place.wall_ns != exit.wall_ns || sample.sampled_ns >= exit.reaped_ns {
        return Err("ordinary sample did not precede the controlled exit".into());
    }
    sample
        .eligible
        .retain(|(child, _, _)| child.id != departed.id);
    let saved = std::slice::from_ref(&sample);
    after_exit_archive(parent, saved, Source::Files, 5)?;
    after_exit_archive(parent, saved, Source::Network, 3)?;
    let mut pages = trial_open(departed, exit.hold.second)?;
    super::super::descriptors::gap(&mut pages, exit.hold.second, &departed.key)
        .map_err(|error| error.to_string())?;
    let departed = trial_counts(&mut pages)?;
    Ok(json!({
        "departed":departed,
        "neighbors":[exit.hold.card_after(&children[0], 0, exit.reaped_ns)?,
                     exit.hold.card_after(&children[1], 4, exit.reaped_ns)?,
                     exit.hold.card_after(survivor, 2, exit.reaped_ns)?]
    }))
}

fn after_exit_sample<'a>(
    children: &'a [Recorded; 2],
    trial: &'a Trial,
    hold: &'a Hold,
    present: bool,
) -> Result<Sample<'a>, String> {
    let read = |place: Place, file: &DecodedFile, second: &DecodedSecond| {
        let tick = file
            .tables
            .ticks
            .iter()
            .find(|row| row.tick == place.tick)
            .ok_or("missing ordinary sample clock")?;
        for process in &trial.excluded {
            identity(file, second, process)?
                .ok_or("excluded process missing from ordinary history")?;
        }
        let mut eligible = Vec::with_capacity(children.len() + trial.arrivals.len());
        for (child, pairs) in [(&children[0], 0), (&children[1], 4)] {
            let row =
                identity(file, second, child)?.ok_or("missing steady child in ordinary history")?;
            eligible.push((child, row, pairs));
        }
        for child in &trial.arrivals {
            match (present, identity(file, second, child)?) {
                (true, Some(row)) => eligible.push((child, row, 2)),
                (true, None) => return Err("missing short-lived child in ordinary history"),
                (false, Some(_)) => return Err("ordinary row outside the child's lifetime"),
                (false, None) => {}
            }
        }
        Ok(Sample {
            hold,
            place,
            sampled_ns: tick.continuous_ns,
            eligible,
        })
    };

    let mut sample = None;
    visit_trial(
        &children[0].path,
        hold.second..hold.second + 1,
        |place, file, second| {
            if !second.machine.is_empty() {
                sample = Some(if sample.is_some() {
                    Err("multiple samples at a held second")
                } else {
                    read(place, file, second)
                });
            }
        },
    )
    .map_err(|error| format!("reading ordinary samples: {error:?}"))?;
    Ok(sample.ok_or("missing ordinary sample")??)
}

fn identity(
    file: &DecodedFile,
    second: &DecodedSecond,
    process: &Recorded,
) -> Result<Option<ProcessIdentity>, &'static str> {
    let position = |index: u32| {
        usize::try_from(index).unwrap_or_else(|_| unreachable!("a row index fits in usize"))
    };
    let mut matches = second
        .processes
        .clone()
        .map(|index| {
            let row = &file.process_rows[position(index)];
            file.tables.processes[position(row.process)].identity
        })
        .filter(|row| row.pid == process.pid && row.unique_id == process.id);
    let identity = matches.next();
    if matches.next().is_some() {
        return Err("duplicate process in ordinary sample");
    }
    Ok(identity)
}

fn after_exit_archive(
    parent: &Directory,
    samples: &[Sample<'_>],
    source: Source,
    base: usize,
) -> Result<usize, String> {
    let now = current_time().map_err(|error| error.to_string())?;
    let mut seen = vec![false; samples.len()];
    let mut total = 0;
    check_counts(parent, source, &now, |place, sampled, rows| {
        let Some(index) = samples.iter().position(|sample| sample.place == place) else {
            return true;
        };
        let sample = &samples[index];
        if seen[index] || sample.sampled_ns != sampled || rows.len() != sample.eligible.len() {
            return false;
        }
        seen[index] = true;
        total += rows.len();
        sample.eligible.iter().all(|(_, identity, pairs)| {
            rows.iter()
                .any(|(row, count)| row == identity && usize::try_from(*count) == Ok(base + pairs))
        })
    })
    .map_err(|error| format!("checking {source:?} membership: {error:?}"))?;
    if seen.contains(&false) {
        return Err(format!("missing {source:?} archive tick"));
    }
    Ok(total)
}

impl Sample<'_> {
    fn card(&self, child: &Recorded, pairs: usize) -> Result<(), String> {
        let detail = self.hold.card(child, pairs)?;
        let incomplete = |source: &str| {
            let list = &detail[source];
            list["status"] != "Observed"
                || list["missed"] != 0
                || list["denied"] != 0
                || list["truncated"] != false
        };
        if incomplete("files")
            || incomplete("network")
            || detail["files"]["count"] != 5 + pairs
            || detail["files"]["local_sockets"] != 1
            || detail["network"]["count"] != 3 + pairs
            || detail["network"]["listeners"] != 1 + pairs
        {
            return Err("card disagrees with the child's open handles".into());
        }
        Ok(())
    }
}
