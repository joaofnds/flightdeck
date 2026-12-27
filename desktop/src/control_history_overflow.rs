//! Send a single burst through the supervisor after both Settings grants.
//! Keep native notifications alongside the replay and distinguish them by creation.
use super::{
    Recorded, Session, advance, inspect_enable, live_launch, open, restart, success, trial_recorded,
};
use recording_files::bounds::SECOND_EVENTS_MAX;
use recording_files::machine::code;
use recording_files::open_file::{DecodedFile, DecodedSecond};
use recording_files::read::incident::visit_trial;
use serde_json::json;
use std::collections::BTreeMap;

const EVENTS: u64 = 21_282;

pub(super) fn run() -> Result<String, String> {
    crate::descriptor_trial::journal_settings(record, |children, replay| {
        after_exit(children, &replay)
    })
}

struct Replay {
    before: u64,
    last: u64,
    restarted: u64,
    lost_readings: u64,
}

fn record(session: &mut Session<'_>) -> Result<Replay, String> {
    let mut pages = open(session)?;
    let (_, enabled) = inspect_enable(&mut pages, session)?;
    session.finish_changes(0)?;
    session.finish_changes(1)?;
    advance(&mut pages, 3)?;
    let losses = |pages: &mut super::Pages| {
        pages
            .context
            .update(|cx| live_launch::collector_progress(cx).map(|p| p.lost_values))
            .ok_or("missing Settings progress")
    };
    let prior = losses(&mut pages)?;
    let before = session.latest()?;
    pages.context.update(live_launch::replay_history_burst)?;
    advance(&mut pages, 4)?;
    let current = losses(&mut pages)?;
    if current != prior {
        return Err(format!(
            "Settings lost readings changed from {prior} to {current} during replay"
        ));
    }
    let last = session.latest()?;
    drop(pages);
    let restarted = restart(session, &enabled)?;
    if restarted <= last {
        return Err("missing fresh sample after restart".into());
    }
    Ok(Replay {
        before,
        last,
        restarted,
        lost_readings: current - prior,
    })
}

#[derive(Default)]
struct Burst {
    sampled: bool,
    total: usize,
    suffix: [i64; 3],
    next: Option<u64>,
    recovered: u64,
    omitted: [i64; 3],
    invalid: bool,
}

impl Burst {
    fn visit(&mut self, file: &DecodedFile, second: &DecodedSecond) {
        self.sampled |= !second.machine.is_empty();
        for row in second.machine.clone() {
            let value = file.machine[position(row)];
            for (slot, name) in
                self.omitted
                    .iter_mut()
                    .zip(["dropped_starts", "dropped_execs", "dropped_exits"])
            {
                if value.series.reading == code(name) && value.value > 0 {
                    self.invalid |= *slot != 0;
                    *slot = value.value;
                }
            }
        }
        for row in second.events.clone() {
            let event = file.events[position(row)];
            if self.total >= SECOND_EVENTS_MAX {
                self.suffix[usize::from(event.kind - 1)] += 1;
            }
            self.total += 1;
            let identity = file.tables.processes[position(event.process)].identity;
            if !((1_u64 << 60)..(1_u64 << 60) + 7_094).contains(&identity.unique_id) {
                continue;
            }
            let lifetime = self.recovered / 3; // Floors to the containing triple.
            let kind = self.recovered % 3 + 1;
            self.invalid |= self.next.is_some_and(|number| event.number != number)
                || identity.unique_id != (1_u64 << 60) + lifetime
                || u64::try_from(identity.pid) != Ok(70_000 + lifetime)
                || identity.pid_version != if kind == 1 { 1 } else { 2 }
                || u64::from(event.kind) != kind;
            self.next = event.number.checked_add(1);
            self.recovered += 1;
        }
    }
}

fn position(index: u32) -> usize {
    usize::try_from(index).unwrap_or_else(|_| unreachable!("a row index fits in usize"))
}

fn after_exit(children: &[Recorded; 2], replay: &Replay) -> Result<String, String> {
    // Match each journal page to its sample by run, part and tick. Native
    // overflows on neighbouring ticks must not supply the replay's counters.
    let mut ticks = BTreeMap::new();
    visit_trial(
        &children[0].path,
        replay.before..replay.restarted + 1,
        |place, file, second| {
            ticks
                .entry(place.name())
                .or_insert_with(Burst::default)
                .visit(file, second);
        },
    )
    .map_err(|error| format!("reading the saved burst: {error:?}"))?;
    let mut matches = ticks.iter().filter(|(_, tick)| tick.recovered > 0);
    let (name, burst) = matches.next().ok_or("no saved burst")?;
    if matches.next().is_some() || !burst.sampled || name.wall_second > replay.last {
        return Err("burst did not match a single sample before restart".into());
    }
    let mut fresh = ticks
        .iter()
        .filter(|(at, tick)| at.wall_second == replay.restarted && tick.sampled);
    let (new, _) = fresh.next().ok_or("no saved sample after restart")?;
    if fresh.next().is_some() || name.run == new.run {
        return Err("restart did not select a distinct recording run".into());
    }
    if burst.invalid || burst.recovered != EVENTS {
        return Err(format!(
            "recovered {} of {EVENTS} events, invalid sequence {}, sample omissions {:?}",
            burst.recovered, burst.invalid, burst.omitted
        ));
    }
    if burst.omitted != burst.suffix || burst.total < 21_282 {
        return Err(format!(
            "sample reported {:?} omissions, journal suffix held {:?}",
            burst.omitted, burst.suffix
        ));
    }
    let cards = |time| -> Result<_, String> {
        Ok([
            trial_recorded(&children[0], time, 0)?,
            trial_recorded(&children[1], time, 4)?,
        ])
    };
    Ok(success(&json!({
        "injected": EVENTS,
        "recovered": burst.recovered,
        "missing": EVENTS - burst.recovered,
        "all_events": burst.total,
        "sample_omissions": burst.omitted,
        "journal_suffix": burst.suffix,
        "lost_readings": replay.lost_readings,
        "distinct_runs": name.run != new.run,
        "burst": cards(name.wall_second)?,
        "restarted": cards(new.wall_second)?
    })))
}
