//! The pages of a saved recording, read with no app running. A window over the recording opens on
//! GPUI's test platform, which has no screen and asks macOS for no window, and takes the commands
//! a window takes from its control socket, so a check reads a recording's pages wherever the
//! binary runs. Only the commands that read a page or change what it shows are taken, since the
//! others need the app.
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::sync::{Arc, mpsc};

use gpui::{TestAppContext, WindowOptions};
use recording_files::ReadError;
use recording_files::lifecycle::sensitive::descriptors::{Source, Store};
use recording_files::read::recording_check;
use serde_json::json;

use super::{
    CommandSender, HELP, LINE_LIMIT, READING_POLL, command_channel, failure, install, success,
};
use crate::descriptor_trial::{Children, Recorded, Recorder, Replay, Trial};

#[path = "control_descriptors.rs"]
mod descriptors;
#[path = "control_history.rs"]
mod history;
pub(crate) use descriptors::descriptor_row;

#[cfg(test)]
#[path = "control_apps_over_mac_tests.rs"]
mod apps_over_mac_tests;
#[cfg(test)]
#[path = "control_dashboard_tests.rs"]
mod dashboard_tests;
#[cfg(test)]
#[path = "control_flow_tests.rs"]
mod flow_tests;
#[cfg(test)]
#[path = "control_headless_tests.rs"]
mod tests;

/// How many times the pages look for a command's answer, each after `READING_POLL` of the
/// window's own clock, so a command no page answers is refused rather than waited on.
const ANSWER_POLLS_MAX: u32 = 200;

/// The commands the pages take, by their first word: those that read a page or change what it
/// shows. The others need the app, its window on a screen, its preferences or its recording
/// process, and a command added to the window is refused here until this list names it.
const COMMANDS: &[&str] = &[
    "chart",
    "condense",
    "dashboard",
    "drag-range",
    "flow",
    "happened",
    "help",
    "hold",
    "hold-highest",
    "hover",
    "hovers",
    "inspect",
    "list",
    "live",
    "navigate",
    "open-app",
    "open-program",
    "page",
    "part",
    "process",
    "range",
    "repeats",
    "resize",
    "search-apps",
    "single-out",
    "sort-apps",
    "state",
    "step",
    "table",
];

/// The commands one run answers, which bounds its work.
const LINES_MAX: usize = 4096;

/// Answers the commands of the standard input about the recording at `recording`, one a line,
/// each with one line of the standard output, until the input ends.
pub fn run(recording: &Path) -> Result<(), String> {
    let mut pages = open_pages(recording)?;
    converse(&mut pages, io::stdin().lock(), io::stdout().lock())
}

fn open_pages(recording: &Path) -> Result<Pages, String> {
    // The standard output carries the answers and nothing else.
    crate::render_evidence::silence();
    log::set_max_level(log::LevelFilter::Error);
    Pages::open(recording)
}

pub(crate) struct DescriptorAccess(pub Arc<Trial>);
impl gpui::Global for DescriptorAccess {}

// Read the single request before capture and discard all files before writing
// the reply. A stalled client cannot keep the controlled history alive.
pub fn run_trial(mode: &str) -> Result<(), String> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(LINE_LIMIT)
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    if line.trim() != "page" {
        return Err("a descriptor trial takes one page command".into());
    }
    if let Some(recorder) = match mode {
        "recorder" => Some(Recorder::Both),
        "recorder-live" => Some(Recorder::Live { flush_ticks: 2 }),
        "recorder-files" => Some(Recorder::Only(Source::Files)),
        "recorder-network" => Some(Recorder::Only(Source::Network)),
        _ => None,
    } {
        let (during, stopped) = crate::descriptor_trial::recorded(recorder, trial_recorded)?;
        let answer = match during {
            Some(counts) => success(&json!({"live":counts, "stopped":stopped})),
            None => success(&stopped),
        };
        return writeln!(io::stdout().lock(), "{answer}").map_err(|error| error.to_string());
    }
    if let Some(answer) = history::run(mode)? {
        return writeln!(io::stdout().lock(), "{answer}").map_err(|error| error.to_string());
    }
    if mode == "recorder-children" {
        let answer = crate::descriptor_trial::recorded_children(trial_overlap, trial_reopened)?;
        return writeln!(io::stdout().lock(), "{answer}").map_err(|error| error.to_string());
    }
    if mode == "during" {
        let answer = trial_during()?;
        return writeln!(io::stdout().lock(), "{answer}").map_err(|error| error.to_string());
    }

    let (trial, replay) = crate::descriptor_trial::create(mode)?;
    let trial = Arc::new(trial);
    let answer = trial_page(&trial, replay);
    std::fs::remove_dir_all(&trial.root)
        .map_err(|error| format!("trial cleanup failed: {}", error.kind()))?;
    writeln!(io::stdout().lock(), "{}", answer?).map_err(|error| error.to_string())
}

/// The part of the CPU trial that launchd runs. It reports an error and still ends well, since
/// launchd starts a job that fails again.
pub fn run_trial_job(socket: &Path) {
    if let Err(error) = history::run_job(socket) {
        eprintln!("flightdeck: {error}");
    }
}

fn trial_overlap(children: &Children) -> Result<serde_json::Value, String> {
    Ok(json!({
        "first":trial_recorded(&children.first, children.overlap, 1)?,
        "second":trial_recorded(&children.second, children.overlap, 4)?
    }))
}

fn trial_reopened(
    children: &Children,
    times: &[u64],
    live: &serde_json::Value,
) -> Result<String, String> {
    let &[before, ref middle @ .., last] = times else {
        return Err("missing trial boundaries".into());
    };
    for excluded in [&children.recorder, &children.controller] {
        let counts = trial_recorded(excluded, children.overlap, 0)?;
        let missing = json!({"status":"No observation"});
        if counts != json!({"files":missing, "network":missing}) {
            return Err("unexpected observation outside the controlled children".into());
        }
    }

    for time in [before, last] {
        trial_absent_at(&children.second, time)?;
    }

    // The first worker stays alive throughout. A good first and last
    // card alone cannot tell us whether either stream missed a sweep.
    for &time in middle {
        let counts = trial_counts(&mut trial_open(&children.first, time)?)?;
        for source in ["files", "network"] {
            if counts[source]["status"] != "Observed" {
                return Err(format!("missing {source} during continuous recording"));
            }
        }
    }

    Ok(success(&json!({
        "verified_ticks":times.len(),
        "before":trial_recorded(&children.first, before, 0)?,
        "live":live,
        "continued":trial_recorded(&children.first, last, 1)?,
        "reopened":trial_overlap(children)?
    })))
}

fn trial_absent_at(child: &Recorded, time: u64) -> Result<(), String> {
    let mut pages = trial_search(child, time)?;
    let page: serde_json::Value =
        serde_json::from_str(&pages.answer("page")).map_err(|_| "invalid process page")?;
    if page["ok"] != true || page["result"]["shown_second"] != time {
        return Err("process search missed the held second".into());
    }

    let key = &child.key;
    trial_absent(&page["result"]["process"], key)?;
    if pages.answer(&format!("process open {key}"))
        != failure(&format!("the search lists no process {key}"))
    {
        return Err("the child appeared outside its lifetime".into());
    }

    Ok(())
}

// A failed or pending search also refuses to open a key. Require the
// completed results first. Another lifetime can reuse the child's PID.
fn trial_absent(search: &serde_json::Value, key: &str) -> Result<(), String> {
    let results = search["results"]
        .as_array()
        .filter(|_| search["caption"].is_string() && search["notice"].is_null())
        .ok_or("incomplete search outside the child's lifetime")?;
    if results.iter().any(|row| row["process"] == key) {
        return Err("the child appeared outside its lifetime".into());
    }
    Ok(())
}

fn trial_search(trial: &Recorded, time: u64) -> Result<Pages, String> {
    let mut pages = open_pages(&trial.path).map_err(|_| "cannot open trial recording")?;
    trial_command(&mut pages, "navigate apps-dashboard")?;
    trial_command(&mut pages, &format!("inspect {time}"))?;
    trial_command(&mut pages, "process find")?;
    // The unfiltered list contains only the busiest processes. Narrow by
    // PID, then require the exact boot and kernel identity from the child.
    trial_command(&mut pages, &format!("process search {}", trial.pid))?;
    Ok(pages)
}

fn trial_open(trial: &Recorded, time: u64) -> Result<Pages, String> {
    let mut pages = trial_search(trial, time)?;
    trial_command(&mut pages, &format!("process open {}", trial.key))?;
    Ok(pages)
}

fn trial_recorded(trial: &Recorded, time: u64, pairs: usize) -> Result<serde_json::Value, String> {
    trial_counts(&mut trial_checked(trial, time, pairs)?)
}

fn trial_checked(trial: &Recorded, time: u64, pairs: usize) -> Result<Pages, String> {
    let mut pages = trial_open(trial, time)?;
    if let Some(opened) = &trial.opened {
        descriptors::during(&mut pages, time, &trial.key, opened, pairs)
            .map_err(|error| error.to_string())?;
    }
    Ok(pages)
}

fn trial_during() -> Result<String, String> {
    crate::descriptor_trial::during(|active| {
        let open = |path: &Path, time, process: &str| {
            let mut pages = open_pages(path)?;
            trial_command(&mut pages, "navigate apps-dashboard")?;
            trial_inspect(&mut pages, time, process)?;
            Ok::<_, String>(pages)
        };
        let before = active.sample()?;
        active.publish(Source::Files)?;
        active.publish(Source::Network)?;
        let mut held = open(&active.recording, before, &active.process)?;
        let first = trial_counts(&mut held)?;

        let after = active.sample()?;
        active.publish(Source::Files)?;
        let partial = trial_counts(&mut open(&active.recording, after, &active.process)?)?;
        active.publish(Source::Network)?;
        let mut latest = open(&active.recording, after, &active.process)?;
        let second = trial_counts(&mut latest)?;
        if cfg!(debug_assertions) {
            let opened = active.opened()?;
            descriptors::during(&mut latest, after, &active.process, &opened, 1)
                .map_err(|error| error.to_string())?;
            descriptors::during(&mut held, before, &active.process, &opened, 0)
                .map_err(|error| error.to_string())?;
        }
        let earlier = trial_counts(&mut held)?;
        active.withdraw_files()?;

        Ok(success(&json!({
            "first":first, "partial":partial, "second":second,
            "held":earlier, "withdrawn":trial_counts(&mut held)?,
        })))
    })
}

fn trial_page(trial: &Arc<Trial>, replay: Replay) -> Result<String, String> {
    let mut pages = trial_pages(trial)?;
    trial_inspect(&mut pages, trial.history.seconds[0], &trial.processes[0])?;

    match replay {
        Replay::Only(_) | Replay::Both => Ok(pages.answer("page")),
        Replay::Coverage => {
            descriptors::coverage(&mut pages, trial).map_err(|error| error.to_string())
        }
        Replay::History { withdraw } => trial_history(pages, trial, withdraw),
        Replay::Details => {
            descriptors::verify(&mut pages, trial).map_err(|error| error.to_string())
        }
    }
}

fn trial_pages(trial: &Arc<Trial>) -> Result<Pages, String> {
    let mut pages = open_pages(&trial.recording)?;
    // Only capture diagnostics need the harness. All successful scans use
    // the same opener as --recording, even when checking the rendered rows.
    if trial.files.is_err() || trial.network.is_err() {
        pages
            .context
            .update(|cx| cx.set_global(DescriptorAccess(Arc::clone(trial))));
    }
    trial_command(&mut pages, "navigate apps-dashboard")?;

    Ok(pages)
}

fn trial_command(pages: &mut Pages, command: &str) -> Result<(), String> {
    if !pages.answer(command).starts_with(r#"{"ok":true"#) {
        let action = command.split_whitespace().next().unwrap_or_default();
        return Err(format!("descriptor trial failed at {action}"));
    }
    Ok(())
}

fn trial_inspect(pages: &mut Pages, second: u64, process: &str) -> Result<(), String> {
    trial_command(pages, &format!("inspect {second}"))?;
    trial_command(pages, "process find")?;
    trial_command(pages, &format!("process open {process}"))
}

fn trial_counts(pages: &mut Pages) -> Result<serde_json::Value, String> {
    let mut page: serde_json::Value =
        serde_json::from_str(&pages.answer("page")).map_err(|_| "invalid process page")?;
    let counts = page["result"]["process"]["detail"]["descriptors"].take();
    if !counts.is_object() {
        return Err("the held process has no descriptor report".into());
    }
    Ok(counts)
}

fn trial_history_first_only(pages: &mut Pages, second: &str) -> Result<serde_json::Value, String> {
    let first = trial_counts(pages)?;
    trial_command(pages, "process results")?;
    let page: serde_json::Value =
        serde_json::from_str(&pages.answer("page")).map_err(|_| "invalid process page")?;
    let results = page["result"]["process"]["results"]
        .as_array()
        .ok_or("missing process results")?;

    // A key saved from another hold must not reopen an unlisted process.
    let reply = pages.answer(&format!("process open {second}"));
    if reply != failure(&format!("the search lists no process {second}")) {
        return Err("the search did not refuse the absent child".into());
    }

    Ok(json!({
        "first": first,
        "listed": results.len(),
        "second_present": results.iter().any(|row| row["process"] == second),
    }))
}

fn trial_history_exit(pages: &mut Pages, first: &str) -> Result<serde_json::Value, String> {
    let page: serde_json::Value =
        serde_json::from_str(&pages.answer("page")).map_err(|_| "invalid process page")?;
    let detail = &page["result"]["process"]["detail"];
    let rate = detail["rate"].as_str().ok_or("missing process rate")?;

    trial_command(pages, "process results")?;
    trial_command(pages, &format!("process open {first}"))?;

    Ok(json!({
        "exited": rate.starts_with("Exited · "),
        "descriptors": detail.get("descriptors"),
        "first": trial_counts(pages)?,
    }))
}

fn trial_history(
    mut session: Pages,
    trial: &Arc<Trial>,
    withdraw: Source,
) -> Result<String, String> {
    let [first, second] = trial.processes.as_slice() else {
        unreachable!()
    };
    let [_, before, gap, after, race, exit, later, continued] = trial.history.seconds.as_slice()
    else {
        unreachable!()
    };

    let pages = &mut session;
    let mut history = json!({
        "second_start_ticks": trial.history.second_start_ticks,
        "second_exit_ticks": trial.history.second_exit_ticks,
        "before_start": trial_history_first_only(pages, second)?,
    });
    trial_command(pages, "process apps")?;
    trial_inspect(pages, *before, first)?;
    history["first_before"] = trial_counts(pages)?;
    trial_command(pages, "process results")?;
    trial_command(pages, &format!("process open {second}"))?;
    history["second_before"] = trial_counts(pages)?;
    trial_command(pages, "process apps")?;
    trial_inspect(pages, *after, second)?;
    history["second_after"] = trial_counts(pages)?;
    trial_command(pages, "process results")?;
    trial_command(pages, &format!("process open {first}"))?;
    history["first_after"] = trial_counts(pages)?;
    for (name, time) in [("before_scan", race), ("at_exit", exit)] {
        trial_command(pages, "process apps")?;
        trial_inspect(pages, *time, second)?;
        history[name] = trial_history_exit(pages, first)?;
    }
    for (name, time) in [("after_exit", later), ("continued", continued)] {
        trial_command(pages, "process apps")?;
        trial_inspect(pages, *time, first)?;
        history[name] = trial_history_first_only(pages, second)?;
    }
    for (name, time, process) in [
        ("second_revisited", after, second),
        ("gap", gap, first),
        ("revisited", before, first),
    ] {
        trial_command(pages, "process apps")?;
        trial_inspect(pages, *time, process)?;
        history[name] = trial_counts(pages)?;
    }

    // The open card must lose access without another search.
    trial_history_withdraw(trial, withdraw)?;
    history["withdrawn"] = trial_counts(pages)?;
    trial_command(pages, "process apps")?;
    trial_inspect(pages, *after, second)?;
    history["second_withdrawn"] = trial_counts(pages)?;
    drop(session);

    // A fresh desktop must restore only the surviving permission from disk.
    let mut reopened = trial_pages(trial)?;
    trial_inspect(&mut reopened, *before, first)?;
    history["reopened"]["first_before"] = trial_counts(&mut reopened)?;
    trial_command(&mut reopened, "process apps")?;
    trial_inspect(&mut reopened, *after, second)?;
    history["reopened"]["second_after"] = trial_counts(&mut reopened)?;

    Ok(success(&history))
}

fn trial_history_withdraw(trial: &Trial, source: Source) -> Result<(), String> {
    Store::revoke_minutes(&trial.root, source)
        .map_err(|_| format!("cannot withdraw trial access to {source:?}"))
}

/// Answers each line of `input` with one line of `output`, until the input ends.
fn converse(
    pages: &mut Pages,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), String> {
    for _line in 0..LINES_MAX {
        let mut line = String::new();
        let read = (&mut input)
            .take(LINE_LIMIT)
            .read_line(&mut line)
            .map_err(|error| format!("the commands could not be read: {error}"))?;
        if read == 0 {
            return Ok(());
        }

        let answer = pages.answer(line.trim());
        writeln!(output, "{answer}")
            .and_then(|()| output.flush())
            .map_err(|error| format!("the answer could not be written: {error}"))?;
    }

    let rest = input
        .fill_buf()
        .map_err(|error| format!("the commands could not be read: {error}"))?;
    if rest.is_empty() {
        Ok(())
    } else {
        Err(format!("one run answers at most {LINES_MAX} commands"))
    }
}

/// A window over a saved recording, on no screen.
pub struct Pages {
    context: TestAppContext,
    commands: CommandSender,
}

impl Pages {
    /// Opens the first page of the recording at `recording`, or says why it holds none to read.
    pub fn open(recording: &Path) -> Result<Self, String> {
        match recording_check(recording) {
            Ok(()) => {}
            Err(ReadError::Unreadable(io::ErrorKind::NotFound)) => {
                return Err(format!("{} holds no recording", recording.display()));
            }
            Err(error) => return Err(format!("{}: {error:?}", recording.display())),
        }

        let context = TestAppContext::single();
        let (commands, receiver) = command_channel();
        let saved = recording.to_owned();
        context
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| {
                    crate::native_workflows::create_dashboard_from_saved(
                        crate::live_dashboards::EVERYTHING_ROUTE.into(),
                        saved,
                        cx,
                    )
                })
            })
            .map_err(|error| format!("the pages did not open: {error}"))?;
        context.update(|cx| install(receiver, cx));
        context.run_until_parked();

        Ok(Self { context, commands })
    }

    /// The reply to the command `line`, as a window's control socket gives it.
    pub fn answer(&mut self, line: &str) -> String {
        let command = line.split_whitespace().next().unwrap_or("");
        if command == "help" {
            return success(&json!(answer_help()));
        }
        if !COMMANDS.contains(&command) {
            return failure(&answer_refusal(command));
        }

        self.ask(line)
    }

    fn ask(&mut self, line: &str) -> String {
        let Some(replies) = self.commands.ask(line) else {
            return failure("the pages have closed");
        };

        for _poll in 0..ANSWER_POLLS_MAX {
            self.context.run_until_parked();
            match replies.try_recv() {
                Ok(answer) => return answer,
                Err(mpsc::TryRecvError::Empty) => {
                    self.context.executor().advance_clock(READING_POLL);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return failure("the pages have closed");
                }
            }
        }
        failure("the pages did not answer")
    }
}

/// The commands the pages take, as the window's help words them.
fn answer_help() -> Vec<&'static str> {
    let taken = |help: &&str| COMMANDS.contains(&help_command(help));

    HELP.iter().copied().filter(taken).collect()
}

/// Why the pages take no `command`: it is one of the window's that needs the app, or it is none.
fn answer_refusal(command: &str) -> String {
    if HELP.iter().any(|help| help_command(help) == command) {
        format!("{command} needs a running app; help lists what the pages take")
    } else {
        format!("unknown command {command:?}; try help")
    }
}

/// The first word of a line of the window's help, which names its command.
fn help_command(help: &str) -> &str {
    help.split_whitespace().next().unwrap_or("")
}

impl Drop for Pages {
    fn drop(&mut self) {
        self.context.quit();
    }
}
