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
use recording_files::read::recording_check;
use serde_json::json;

use super::{
    CommandSender, HELP, LINE_LIMIT, READING_POLL, command_channel, failure, install, success,
};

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
    "drag-range",
    "help",
    "hold",
    "hold-highest",
    "hover",
    "hovers",
    "inspect",
    "line",
    "live",
    "navigate",
    "open-app",
    "open-ranked-app",
    "page",
    "pick-process-group",
    "picker",
    "process",
    "range",
    "resize",
    "reveal",
    "rows",
    "search-apps",
    "section",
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

pub(crate) struct DescriptorAccess(pub Arc<crate::descriptor_trial::Trial>);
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
    let trial = Arc::new(crate::descriptor_trial::create(mode)?);
    let answer = trial_page(&trial);
    std::fs::remove_dir_all(&trial.root)
        .map_err(|error| format!("trial cleanup failed: {}", error.kind()))?;
    writeln!(io::stdout().lock(), "{}", answer?).map_err(|error| error.to_string())
}

fn trial_page(trial: &Arc<crate::descriptor_trial::Trial>) -> Result<String, String> {
    let mut pages = open_pages(&trial.recording)?;
    pages
        .context
        .update(|cx| cx.set_global(DescriptorAccess(Arc::clone(trial))));
    trial_command(&mut pages, "navigate apps")?;
    trial_inspect(&mut pages, trial.history.seconds[0], &trial.processes[0])?;
    if trial.processes.len() == 1 {
        return Ok(pages.answer("page"));
    }
    trial_history(&mut pages, trial)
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
    pages: &mut Pages,
    trial: &crate::descriptor_trial::Trial,
) -> Result<String, String> {
    use recording_files::lifecycle::sensitive::descriptors::{Source, Store};
    use recording_files::retention::RetentionPeriod;

    let [first, second] = trial.processes.as_slice() else {
        unreachable!()
    };
    let [_, before, gap, after, race, exit, later, continued] = trial.history.seconds.as_slice()
    else {
        unreachable!()
    };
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

    // Keep the card open. The next page must recheck the original grant.
    let now = (trial.clock)().map_err(|_| "cannot read trial clock")?;
    Store::open_minutes(
        &trial.root,
        Source::Files,
        trial.files?,
        &now,
        RetentionPeriod::DEFAULT,
    )
    .and_then(|mut store| store.revoke())
    .map_err(|_| "cannot withdraw trial file access")?;
    history["withdrawn"] = trial_counts(pages)?;
    Ok(success(&history))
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
    /// Opens the Overview of the recording at `recording`, or says why it holds none to read.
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
                        "overview".into(),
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
