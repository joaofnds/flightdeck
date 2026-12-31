//! Run the real recording supervisor with three controlled children. Only
//! the helper sees the modeled process population. Read everything back
//! before returning any CPU verdict.
use super::{
    Pages, Recorded, Session,
    budget::{self, Burst, Sample},
    current_time, inspect_enable, live_launch, open_with, restart, success, trial_recorded,
};
use collector::benchmark::{
    Children, FIRST, ListingRead, Meter, REPORT, Reading, SAVING_TICKS, Workload,
};
use collector::descriptors::stream::{MODEL_COUNT, MODEL_ROTATION, check_models};
use collector::processes::reaped_cpu_ns;
use recording_files::directory::Directory;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

struct Trial {
    workload: Workload,
    observations: Vec<(recording_files::read::Place, u64)>,
    ticks: Vec<Mark>,
    report: Value,
    restarted: u64,
}

struct Mark {
    number: u64,
    wall: u64,
    total: u64,
    injected: u64,
    network_query: bool,
    before: Sample,
    after: Sample,
}

pub(super) fn run(workload: Workload) -> Result<String, String> {
    crate::descriptor_trial::journal_settings(
        |session| {
            session.finish_changes(0)?;
            session.finish_changes(1)?;
            Session::with_holder(|holder| record(session, holder, workload))
        },
        after_exit,
    )
}

fn record(session: &Session<'_>, holder: &Recorded, workload: Workload) -> Result<Trial, String> {
    let mut pages = open_with(session, Some((workload, holder.id)))?;
    let (_, enabled) = inspect_enable(&mut pages, session)?;
    let [first, steady] = &session.children;
    let path = first.path.join(REPORT);
    let (mut samples, listings) = sample(&mut pages, &path, workload)?;
    // The three controlled children stay alive until after both reads, and the last run of ps
    // has ended. Only the recording process and its descendants are reaped here.
    let reaped = reaped_cpu_ns().map_err(|e| e.to_string())?;
    pages.context.update(live_launch::history_quit)?;
    drop(pages);
    let lifetime = reaped_cpu_ns()
        .map_err(|e| e.to_string())?
        .checked_sub(reaped)
        .ok_or("reaped CPU decreased")?;
    let (ticks, builder) = read_marks(&path, workload)?;
    let totals = budget::Totals {
        lifetime_ns: lifetime,
        missing_queries: u16::try_from(ticks.iter().filter(|m| !m.network_query).count())
            .map_err(|_| "too many missing network queries")?,
        builder,
        workload,
        listings: &listings,
    };
    let mut report = measure(&mut samples, &ticks, totals)?;
    let last = ticks.last().ok_or("missing submissions")?.number;
    let parent = Directory::open(first.path.parent().ok_or("missing trial directory")?)
        .map_err(|e| e.to_string())?;
    let observations = check_models(
        &parent,
        &current_time().map_err(|e| e.to_string())?,
        last,
        &[first.pid, steady.pid, holder.pid],
        [13, 2],
    )
    .map_err(|e| e.to_string())?;
    report["workload"] = json!({
        "ticks":last, "modeled":MODEL_COUNT, "rotating":MODEL_ROTATION,
        "files":13, "sockets":2, "verified_ticks":last - FIRST + 1,
        "batches":session.published()?,
        "network_queries":ticks.iter().filter(|m| m.network_query).count()
    });
    let restarted = restart(session, &enabled)?;
    Ok(Trial {
        workload,
        observations,
        ticks,
        report,
        restarted,
    })
}

fn sample(
    pages: &mut Pages,
    path: &Path,
    workload: Workload,
) -> Result<(Vec<Sample>, Vec<ListingRead>), String> {
    let header = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let (parent, child) = header.trim().split_once(' ').ok_or("missing CPU meter")?;
    let pid = parent.parse::<u32>().map_err(|_| "invalid recorder")?;
    let mut meter = Meter::new(
        i32::try_from(pid).map_err(|_| "invalid recorder")?,
        child.parse().map_err(|_| "invalid helper")?,
    )
    .map_err(|e| e.to_string())?;
    let mut samples = Vec::with_capacity(19_000);
    let mut listings = Vec::new();
    let mut listed_tick = None;
    for _ in 0..19_000 {
        let tick = pages.context.update(live_launch::history_tick);
        if pages.context.read(live_launch::collector_pid) != Some(pid) {
            return Err("recorder changed during measurement".into());
        }
        let Reading {
            start,
            end,
            recorder,
            helper,
            cycles,
        } = meter.read().map_err(|e| e.to_string())?;
        samples.push(Sample {
            start_ns: start,
            end_ns: end,
            recorder_ns: recorder,
            helper_ns: helper,
            children: Children::Pending,
            cycles,
        });
        // Once a tick keeps what the runs of ps add to the recorder's events small.
        if listed_tick.replace(tick) != Some(tick) {
            listings.extend(meter.listings().map_err(|e| e.to_string())?);
        }
        if tick >= workload.ticks() {
            let losses = pages
                .context
                .read(|cx| live_launch::collector_progress(cx).map(|p| p.lost_values));
            if losses != Some(0) {
                return Err(format!("lost recorder readings: {losses:?}"));
            }
            return Ok((samples, listings));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("timed out measuring the recorder".into())
}

fn children_at_cut(words: &mut std::str::SplitAsciiWhitespace<'_>) -> Result<Children, String> {
    let cpu = |word: Option<&str>| {
        word.and_then(|word| word.parse().ok())
            .ok_or("invalid child CPU")
    };
    match words.next() {
        Some("pending") => Ok(Children::Pending),
        Some("live") => Ok(Children::Live {
            pid: words
                .next()
                .and_then(|word| word.parse().ok())
                .ok_or("invalid listing pid")?,
            reaped: cpu(words.next())?,
            listed: cpu(words.next())?,
            resting: match words.next() {
                Some("0") => false,
                Some("1") => true,
                _ => return Err("invalid listing rest".into()),
            },
        }),
        reaped => Ok(Children::Reaped(cpu(reaped)?)),
    }
}

fn read_marks(path: &Path, workload: Workload) -> Result<(Vec<Mark>, bool), String> {
    let data = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let builder = match data.lines().nth(1) {
        Some("builder true") => true,
        Some("builder false") => false,
        _ => return Err("missing builder status".into()),
    };
    let mut marks = Vec::new();
    for (index, line) in data.lines().skip(2).enumerate() {
        let mut words = line.split_ascii_whitespace();
        let mut next = || {
            words
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or("invalid submission measurement")
        };
        let number = next()?;
        let wall = next()?;
        let total = next()?;
        let injected = next()?;
        let drops = next()?;
        let network_query = match next()? {
            0 => false,
            1 => true,
            _ => return Err("invalid network query status".into()),
        };
        let mut read = || -> Result<Sample, String> {
            Ok(Sample {
                start_ns: next()?,
                end_ns: next()?,
                recorder_ns: next()?,
                helper_ns: next()?,
                children: Children::Pending,
                cycles: next()?,
            })
        };
        let mut before = read()?;
        let after = read()?;
        before.children = children_at_cut(&mut words)?;
        if usize::try_from(number) != Ok(index + 1)
            || words.next().is_some()
            || drops != 0
            || injected > total
            || workload
                .target(number)
                .map_or(injected != 0, |target| total != target)
        {
            return Err(format!(
                "invalid tick {number}, events {total}, injected {injected}, drops {drops}"
            ));
        }
        marks.push(Mark {
            number,
            wall,
            total,
            injected,
            network_query,
            before,
            after,
        });
    }
    if marks.last().is_none_or(|m| m.number < workload.ticks()) {
        return Err(format!("incomplete measurement, {} ticks", marks.len()));
    }
    Ok((marks, builder))
}

fn measure(
    samples: &mut Vec<Sample>,
    ticks: &[Mark],
    totals: budget::Totals<'_>,
) -> Result<Value, String> {
    let workload = totals.workload;
    // Replace any overlapping poll with the two tighter reads made at the tracker cut.
    samples.retain(|sample| {
        let i = ticks.partition_point(|m| m.after.end_ns <= sample.start_ns);
        ticks
            .get(i)
            .is_none_or(|m| m.before.start_ns >= sample.end_ns)
    });
    let first = ticks.first().ok_or("missing first cut")?;
    let last = ticks.last().ok_or("missing last cut")?;
    let bursts: Vec<_> = ticks
        .array_windows::<{ SAVING_TICKS + 2 }>()
        .filter(|cuts| workload.target(cuts[1].number).is_some())
        .map(|cuts| Burst {
            cuts_ns: cuts.each_ref().map(|cut| cut.before.end_ns),
            events: cuts[1].total,
        })
        .collect();
    samples.extend(ticks.iter().flat_map(|m| [m.before, m.after]));
    samples.sort_unstable_by_key(|s| s.start_ns);
    if workload == Workload::Full {
        let start = ticks
            .iter()
            .find(|m| m.number == FIRST)
            .ok_or("missing verified tick")?;
        if last.before.end_ns.saturating_sub(start.after.end_ns) < 300_000_000_000 {
            return Err("less than five awake minutes with both histories".into());
        }
    }
    budget::report(
        samples,
        first.before.end_ns,
        last.before.end_ns,
        &bursts,
        totals,
    )
}

fn after_exit(children: &[Recorded; 2], mut trial: Trial) -> Result<String, String> {
    let events = super::overflow::audit(
        &children[0].path,
        trial
            .ticks
            .iter()
            .map(|m| (m.number, m.wall, m.total, m.injected)),
        trial.restarted,
        trial.workload,
        &trial.observations,
    )?;
    let mut checked = 0;
    for second in trial
        .ticks
        .iter()
        .filter(|m| trial.workload.target(m.number).is_some())
        .map(|m| m.wall)
        .chain([trial.restarted])
    {
        for (child, pairs) in children.iter().zip([0, 4]) {
            let card = trial_recorded(child, second, pairs)?;
            if card["files"]["count"] != 5 + pairs
                || card["network"]["count"] != 3 + pairs
                || card["network"]["listeners"] != 1 + pairs
                || card["files"]["local_sockets"] != 1
            {
                return Err(format!("unexpected process card at {second}"));
            }
        }
        checked += 1;
    }
    trial.report["events"] = events;
    trial.report["card_pairs"] = checked.into();
    Ok(success(&trial.report))
}
