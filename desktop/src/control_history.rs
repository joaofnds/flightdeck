//! Exercise the real Settings controls and recording supervisor on GPUI's
//! test platform. Only the controlled children can supply private detail.
use super::{
    Pages, Recorded, Source, TestAppContext, WindowOptions, command_channel, failure, install,
    success, trial_absent_at, trial_counts, trial_open, trial_recorded,
};
use crate::descriptor_trial::{Session, current_time};
use crate::live_launch;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, SystemTime};

#[path = "control_history_benchmark.rs"]
mod benchmark;
#[path = "control_history_budget.rs"]
mod budget;
#[path = "control_history_eligibility.rs"]
mod eligibility;
#[path = "control_history_job.rs"]
mod job;
#[path = "control_history_overflow.rs"]
mod overflow;
#[path = "control_history_renewal.rs"]
mod renewal;
#[path = "control_history_retention.rs"]
mod retention;
#[path = "control_history_withdrawal.rs"]
mod withdrawal;

// The two saves of an ended minute rest between their steps and end within the next minute's
// first eight seconds. A trial that counts saves starts from a second past them, since one
// still under way would count as the save of the trial's own minute.
const EARLIER_SAVES_END: u64 = 12;

struct Observed {
    first: u64,
    last: u64,
    report: Value,
}

struct Minute {
    first: Hold,
    following: Hold,
    between: Recorded,
    during: Hold,
    later: Hold,
    child: Recorded,
    before_reuse: Recorded,
}

// Bound each stable set of handles by acknowledgements from the children,
// independently of the timestamps published by the recorder.
struct Hold {
    second: u64,
    ready_ns: u64,
    until_ns: u64,
}

pub(super) fn run(mode: &str) -> Result<Option<String>, String> {
    let trial: fn() -> Result<String, String> = match mode {
        "cpu" => job::run,
        "cpu-smoke" => || benchmark::run(collector::benchmark::Workload::Smoke),
        "eligibility" => eligibility::run,
        "overflow" => overflow::run,
        "renew-files" => || renewal::run(Source::Files),
        "renew-network" => || renewal::run(Source::Network),
        "retention" => retention::run,
        "withdraw-network" => withdrawal::run,
        "settings" => || crate::descriptor_trial::settings(inspect, after_exit),
        _ => return Ok(None),
    };

    quiet();

    trial().map(Some)
}

/// Runs the trial of `job` in the process launchd started for it.
pub(super) fn run_job(socket: &Path) -> std::io::Result<()> {
    quiet();
    job::answer(socket)
}

fn quiet() {
    crate::render_evidence::silence();
    log::set_max_level(log::LevelFilter::Error);
}

fn inspect(session: &mut Session<'_>) -> Result<Observed, String> {
    let mut pages = open(session)?;
    let (initial, enabled) = inspect_enable(&mut pages, session)?;

    let saved = minute(&mut pages, session)?;
    let mut report = saved.check(session)?;
    drop(pages);

    let mut pages = open(session)?;
    if choose(&mut pages, "settings")? != enabled {
        return Err("permissions changed on restart".into());
    }
    let mut reopened = saved.check(session)?;
    if reopened != report {
        return Err("process histories changed on restart".into());
    }

    let remaining = withdraw_files(&mut pages, session, saved.first.second, &enabled)?;
    // Let the new network-only session collect several ordinary samples.
    // Shutdown publishes the final partial minute.
    advance(&mut pages, 5)?;
    let last = session.completed()?;
    if last <= saved.later.second {
        return Err("missing network-only second after restart".into());
    }
    drop(pages);
    let deleted = session.published()?[0] == 0;
    report["initial"] = initial;
    report["enabled"] = enabled;
    report["reopened"] = reopened["live"].take();
    report["remaining"] = remaining;
    report["deleted"] = deleted.into();

    Ok(Observed {
        first: saved.first.second,
        last,
        report,
    })
}

fn inspect_enable(pages: &mut Pages, session: &Session<'_>) -> Result<(Value, Value), String> {
    if pages
        .ask("process-history files on")
        .starts_with(r#"{"ok":true"#)
    {
        return Err("enabled a source outside Settings".into());
    }

    let initial = choose(pages, "settings")?;
    if session.published()? != [0, 0] {
        return Err("published without consent".into());
    }

    choose(pages, "process-history files on")?;
    let enabled = choose(pages, "process-history network on")?;

    Ok((initial, enabled))
}

impl Minute {
    // Each lookup opens the saved recording in a fresh dashboard.
    fn check(&self, session: &Session<'_>) -> Result<Value, String> {
        let [after, steady] = &session.children;
        let cards = |child, hold: &Hold, pairs| -> Result<Value, String> {
            Ok(json!([hold.card(child, pairs)?, hold.card(steady, 4)?]))
        };
        let live = cards(&self.before_reuse, &self.first, 0)?;
        trial_absent_at(&self.between, self.first.second)?;
        // The steady child's sample clock must follow the control's reap.
        self.following.card(steady, 4)?;
        between_sweeps(&self.between, self.following.second)?;
        trial_absent_at(&self.child, self.first.second)?;
        let during = cards(&self.before_reuse, &self.during, 1)?;
        let short = self.during.card(&self.child, 2)?;
        let later = cards(after, &self.later, 1)?;
        trial_absent_at(&self.child, self.later.second)?;
        Ok(json!({
            "live": live, "during": during, "short_lived": short, "later": later,
            "between_sweeps": "no observation"
        }))
    }
}

impl Hold {
    fn card(&self, child: &Recorded, pairs: usize) -> Result<Value, String> {
        self.card_after(child, pairs, self.ready_ns)
    }

    fn card_after(
        &self,
        child: &Recorded,
        pairs: usize,
        scanned_after_ns: u64,
    ) -> Result<Value, String> {
        let mut pages = super::trial_checked(child, self.second, pairs)?;
        let (sampled, scan) = pages
            .context
            .read(|cx| {
                super::super::install_window(cx)?
                    .read(cx)
                    .ok()?
                    .descriptor_scan()
            })
            .ok_or("missing shared file and socket scan interval")?;
        if !(self.ready_ns <= sampled
            && sampled <= scan.first_ns
            && scan.first_ns <= scan.last_ns
            && scanned_after_ns < scan.last_ns
            && scan.last_ns <= self.until_ns)
        {
            return Err("sample or scan outside the child's confirmed hold".into());
        }
        trial_counts(&mut pages)
    }
}

fn now_ns() -> Result<u64, String> {
    current_time()
        .map(|time| time.continuous_ns)
        .map_err(|error| error.to_string())
}

// An exit may still appear in search. It must not supply a descriptor list.
fn between_sweeps(child: &Recorded, second: u64) -> Result<(), String> {
    let mut pages = super::trial_search(child, second)?;
    let page: Value =
        serde_json::from_str(&pages.answer("page")).map_err(|_| "invalid process page")?;
    if page["ok"] != true || page["result"]["shown_second"] != second {
        return Err("incomplete search after the child exited".into());
    }
    let reply = pages.answer(&format!("process open {}", child.key));
    if reply == failure(&format!("the search lists no process {}", child.key)) {
        return super::trial_absent(&page["result"]["process"], &child.key);
    }
    if !reply.starts_with(r#"{"ok":true"#) {
        return Err("could not open the child's exit card".into());
    }
    let page: Value =
        serde_json::from_str(&pages.answer("page")).map_err(|_| "invalid exit card")?;
    let detail = &page["result"]["process"]["detail"];
    if page["result"]["shown_second"] != second
        || !detail["title"].is_string()
        || !detail["notice"].is_null()
    {
        return Err("unavailable exit card".into());
    }
    let lists = &detail["descriptors"];
    if !lists.is_null()
        && ["files", "network"]
            .iter()
            .any(|source| lists[source]["status"] != "No observation")
    {
        return Err("unexpected descriptor report for a child between sweeps".into());
    }
    Ok(())
}

// Leave room for both short lifetimes and their surrounding sweeps.
fn minute(pages: &mut Pages, session: &mut Session<'_>) -> Result<Minute, String> {
    let ready_ns = now_ns()?;
    advance(pages, 5)?;
    let mut first = session.latest()?;
    for _ in 0..9 {
        if (EARLIER_SAVES_END..=41).contains(&(first % 60)) {
            break;
        }
        advance(pages, 4)?;
        first = session.latest()?;
    }
    let before = session.published()?;
    // The first sample was already appended before this spawn.
    let (between, ()) = session.short_lived(|| Ok(()))?;
    let reaped_ns = now_ns()?;
    advance(pages, 2)?;
    let following = session.following(first)?;
    let until_ns = now_ns()?;
    session.add_first_pair()?;
    session.finish_changes(1)?;
    let (child, during) = session.short_lived(|| hold(pages, session))?;

    let before_reuse = session.replace_first_pair()?;
    let later = hold(pages, session)?;
    if !(first < following && following < during.second && during.second < later.second)
        || later.second / 60 != first / 60
        || session.published()? != before
    {
        return Err(format!(
            "expected seconds {first}, {following}, {} and {} in one minute, saved after them",
            during.second, later.second
        ));
    }

    minute_wait(pages, session, first, before)?;

    Ok(Minute {
        first: Hold {
            second: first,
            ready_ns,
            until_ns,
        },
        following: Hold {
            second: following,
            ready_ns: reaped_ns,
            until_ns,
        },
        between,
        during,
        later,
        child,
        before_reuse,
    })
}

fn hold(pages: &mut Pages, session: &Session<'_>) -> Result<Hold, String> {
    let ready_ns = now_ns()?;
    advance(pages, 4)?;
    Ok(Hold {
        second: session.completed()?,
        ready_ns,
        until_ns: now_ns()?,
    })
}

fn minute_wait(
    pages: &mut Pages,
    session: &Session<'_>,
    first: u64,
    before: [usize; 2],
) -> Result<(), String> {
    for _ in 0..280 {
        std::thread::sleep(Duration::from_millis(250));
        pages.context.update(live_launch::history_tick);
        let published = session.published()?;
        if published != before {
            if session.latest()? / 60 <= first / 60 {
                return Err("process histories appeared before the minute ended".into());
            }
            if published == before.map(|count| count + 1) {
                return Ok(());
            }
        }
    }
    Err("both sources did not publish the same minute".into())
}

fn withdraw_files(
    pages: &mut Pages,
    session: &Session<'_>,
    first: u64,
    enabled: &Value,
) -> Result<Value, String> {
    let mut held = trial_open(&session.children[0], first)?;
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
    Ok(remaining)
}

fn after_exit(children: &[Recorded; 2], observed: Observed) -> Result<String, String> {
    let mut report = observed.report;
    for (time, key, pairs) in [
        (observed.first, "prior", 0),
        (observed.last, "continued", 1),
    ] {
        let mut sockets = Vec::with_capacity(children.len());
        for (child, count) in children.iter().zip([pairs, 4]) {
            let mut detail = remaining_history(child, time, count, Source::Network)?;
            if detail["files"] != json!({"status":"Denied"}) {
                return Err("revoked file history still available".into());
            }
            sockets.push(detail["network"].take());
        }
        report[key] = Value::Array(sockets);
    }
    Ok(success(&report))
}

fn source_name(source: Source) -> &'static str {
    match source {
        Source::Files => "files",
        Source::Network => "network",
    }
}

fn remaining_history(
    child: &Recorded,
    time: u64,
    pairs: usize,
    remaining: Source,
) -> Result<Value, String> {
    let source = source_name(remaining);
    let mut pages = trial_open(child, time)?;
    let detail = trial_counts(&mut pages)?;
    if detail[source]["status"] != "Observed" {
        return Err(format!("{source} history is {}", detail[source]["status"]));
    }
    if let Some(opened) = &child.opened {
        super::descriptors::after_deletion(&mut pages, opened, pairs, remaining)
            .map_err(|error| error.to_string())?;
    }
    Ok(detail)
}

fn open(session: &Session<'_>) -> Result<Pages, String> {
    open_with(session, None)
}

fn open_with(
    session: &Session<'_>,
    cpu: Option<(collector::benchmark::Workload, u64)>,
) -> Result<Pages, String> {
    let context = TestAppContext::single();
    let (commands, receiver) = command_channel();
    let recording = session.children[0].path.clone();
    context.update(|cx| live_launch::install_history_trial(&recording, session.parent, cpu, cx))?;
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
    advance(&mut pages, 1)?;
    Ok(pages)
}

fn restart(session: &Session<'_>, expected: &Value) -> Result<u64, String> {
    let _pages = reopen(session, expected)?;
    session.completed()
}

fn reopen(session: &Session<'_>, expected: &Value) -> Result<Pages, String> {
    let mut pages = open(session)?;
    let restored = choose(&mut pages, "settings")?;
    if restored != *expected {
        return Err(format!(
            "process history permissions before restart {expected}, after {restored}"
        ));
    }

    advance(&mut pages, 4)?;
    Ok(pages)
}

fn advance(pages: &mut Pages, ticks: u64) -> Result<(), String> {
    let through = pages.context.update(live_launch::history_tick) + ticks;
    for _ in 0..200 {
        if pages.context.update(live_launch::history_tick) >= through {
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
