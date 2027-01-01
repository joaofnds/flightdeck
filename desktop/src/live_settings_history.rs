//! Permissions for this live recording only. The durable grant, never a preference
//! or a cached switch, is what authorizes the worker and the process card.
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use gpui::{App, Context, IntoElement, prelude::*};
use recording_files::directory::Directory;
use recording_files::lifecycle::sensitive::descriptors::{Choice as Grant, Store};
use recording_files::lifecycle::sensitive::{Error, Source};
use recording_files::names::Name;
use recording_files::retention::RetentionPeriod;
#[cfg(feature = "automation")]
use serde_json::{Value, json};

use crate::live_dashboard::LiveDashboard;
use crate::live_settings::{
    Picked, settings_control, settings_group, settings_row, settings_value,
};
use crate::live_settings_space::settings_space_text;
use crate::live_source_mode::SourceMode;

#[derive(Default)]
pub(crate) struct Permissions {
    files: Choice,
    network: Choice,
}

impl Permissions {
    fn choice(&mut self, source: Source) -> &mut Choice {
        match source {
            Source::Files => &mut self.files,
            Source::Network => &mut self.network,
        }
    }
}

#[derive(Default)]
struct Choice {
    state: State,
    task: Option<gpui::Task<()>>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Reading,
    On(Grant),
    Off((u64, u64)),
    Confirm(Grant),
    Saving((u64, u64)),
    Deleting(Option<Grant>),
    Pending,
    Failed,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            Self::Reading => "reading",
            Self::On(_) => "on",
            Self::Off(_) => "off",
            Self::Confirm(_) => "confirm",
            Self::Saving(_) => "saving",
            Self::Deleting(_) => "deleting",
            Self::Pending => "pending",
            Self::Failed => "failed",
        }
    }

    fn controls(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::On(_) | Self::Off(_) => &[("off", "Off"), ("on", "On")],
            Self::Confirm(_) => &[("keep", "Keep"), ("delete", "Delete")],
            Self::Pending => &[("delete", "Retry deletion")],
            Self::Failed => &[("retry", "Retry")],
            _ => &[],
        }
    }
}

impl LiveDashboard {
    fn history_available(&self, cx: &App) -> bool {
        self.settings.open
            && self.source() == SourceMode::Live
            && !self.native.busy()
            && crate::live_launch::process_history_enabled(cx)
    }

    pub(crate) fn open_settings_history(&mut self, cx: &mut Context<Self>) {
        if self.history_available(cx) {
            for source in [Source::Files, Source::Network] {
                let choice = self.settings.history.choice(source);
                if choice.task.is_none() {
                    self.history_start(source, State::Reading, cx);
                }
            }
        }
    }

    #[cfg(feature = "automation")]
    pub(crate) fn history_report(&self, cx: &App) -> Option<Value> {
        let history = &self.settings.history;
        self.history_available(cx).then(|| {
            json!({
                "files":history.files.state.word(),
                "network":history.network.state.word(),
            })
        })
    }

    /// What the page says under each choice, for a check of what the user reads before opting in.
    #[cfg(feature = "automation")]
    pub(crate) fn history_report_says(&self, cx: &App) -> Option<Value> {
        let history = &self.settings.history;
        self.history_available(cx).then(|| {
            json!({
                "files":history_description(Source::Files, history.files.state),
                "network":history_description(Source::Network, history.network.state),
            })
        })
    }

    #[cfg(feature = "automation")]
    pub(crate) fn history_command(
        &mut self,
        words: &[&str],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let source = match words {
            [_, "files", _] => Source::Files,
            [_, "network", _] => Source::Network,
            _ => return Err("process-history takes a source and a choice".into()),
        };
        if !self.history_press(source, words[2], cx) {
            return Err("that history control is unavailable".into());
        }
        Ok(())
    }

    fn history_press(&mut self, source: Source, word: &str, cx: &mut Context<Self>) -> bool {
        if !self.history_available(cx) {
            return false;
        }
        let choice = self.settings.history.choice(source);
        match (choice.state, word) {
            (State::On(grant), "off") => choice.state = State::Confirm(grant),
            (State::Confirm(grant), "keep") => choice.state = State::On(grant),
            (State::Off(id), "on") => self.history_start(source, State::Saving(id), cx),
            (State::Confirm(grant), "delete") => {
                self.history_start(source, State::Deleting(Some(grant)), cx);
            }
            (State::Pending, "delete") => self.history_start(source, State::Deleting(None), cx),
            (State::Failed, "retry") => self.history_start(source, State::Reading, cx),
            (State::On(_), "on") | (State::Off(_), "off") => return true,
            _ => return false,
        }
        cx.notify();
        true
    }

    fn history_start(&mut self, source: Source, action: State, cx: &mut Context<Self>) {
        let recording = self.files_shown_recording().map(Path::to_owned);
        let choice = self.settings.history.choice(source);
        let Some(recording) = recording else {
            choice.state = State::Failed;
            return;
        };
        let worker = cx
            .background_executor()
            .spawn(async move { history_change(&recording, source, action) });
        choice.state = action;
        choice.task = Some(cx.spawn(async move |view, cx| {
            let result = worker.await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |page, cx| {
                    let choice = page.settings.history.choice(source);
                    choice.task = None;
                    choice.state = match result {
                        Ok(state) => state,
                        Err(Error::PendingDeletion) => State::Pending,
                        Err(_) => State::Failed,
                    };
                    cx.notify();
                });
            }
        }));
    }

    pub(crate) fn settings_view_history(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.history_available(cx).then(|| {
            let history = &self.settings.history;
            gpui::div()
                .w_full()
                .child(history_row(Source::Files, history.files.state, cx))
                .child(history_row(Source::Network, history.network.state, cx))
        })
    }
}

// A delayed click must still refer to the recording or grant the user saw.
fn history_change(recording: &Path, source: Source, action: State) -> Result<State, Error> {
    let parent = Directory::open(recording.parent().ok_or(Error::Denied)?)?;
    let root = parent.open_real_directory(&Name::text("recording"))?;
    let metadata = root.file().metadata()?;
    let id = (metadata.dev(), metadata.ino());
    match action {
        State::Reading => {}
        State::Saving(expected) => {
            if id != expected {
                return Err(Error::Denied);
            }
            let period = RetentionPeriod::read(&root)?;
            history_retry(|| {
                let now = crate::live_launch::history_clock()?;
                Store::enable_at(&parent, source, &now, period, expected)
            })?;
        }
        State::Deleting(grant) => history_delete(&parent, source, grant)?,
        _ => unreachable!(),
    }

    if let Some(grant) = Store::choice_in(&parent, source)? {
        return Ok(State::On(grant));
    }
    if Store::deletion_pending_in(&parent, source)? {
        return Err(Error::PendingDeletion);
    }
    Ok(State::Off(id))
}

fn history_delete(
    parent: &Directory,
    source: Source,
    mut grant: Option<Grant>,
) -> Result<(), Error> {
    // Withdraw once. Cleanup retries cannot withdraw a later grant.
    history_retry(|| {
        let result = Store::disable_if_in(parent, source, grant);
        if result == Err(Error::PendingDeletion) {
            grant = None;
        }
        result
    })
}

/// Tries a change again while the other choice's change or the recorder holds a lock it needs. The
/// recorder can take three ticks to release its archive.
fn history_retry(mut change: impl FnMut() -> Result<(), Error>) -> Result<(), Error> {
    for _ in 0..12 {
        match change() {
            Err(Error::Busy | Error::PendingDeletion) => {
                std::thread::sleep(Duration::from_millis(250));
            }
            result => return result,
        }
    }
    change()
}

/// What Settings says under a choice. Before the user turns it on that is what it saves, where that
/// ends, and what macOS gives beside it.
fn history_description(source: Source, state: State) -> String {
    let (detail, beside) = match source {
        Source::Files => (
            "file and local socket paths",
            "A path can itself be private. macOS may also briefly give Flightdeck the addresses \
             and ports of internet sockets, which it saves only if you turn those on.",
        ),
        Source::Network => (
            "addresses and listening ports",
            "macOS may also briefly give Flightdeck the paths of local sockets, which it saves \
             only if you turn those on.",
        ),
    };
    match state {
        State::Confirm(_) => {
            format!("Stop recording these and permanently delete the saved {detail}?")
        }
        State::Pending => "Deletion is incomplete. Retry to finish turning this off.".into(),
        State::Failed => "Could not verify access. Retry to read the saved permission.".into(),
        _ => format!(
            "Save {detail} for all accessible processes on this Mac, for up to 12 hours or the \
             shorter recording period, in at most {}. {beside} Turning this off deletes what it \
             saved, and so does opening Flightdeck after this Mac restarts. Nothing is deleted \
             while Flightdeck is not running.",
            settings_space_text(source.allocated_max())
        ),
    }
}

fn history_row(source: Source, state: State, cx: &mut Context<LiveDashboard>) -> impl IntoElement {
    let (id, name) = match source {
        Source::Files => ("history-files", "Files and local sockets"),
        Source::Network => ("history-network", "Internet sockets"),
    };
    let description = history_description(source, state);
    let row = settings_row(id, name, Some(description));
    if state.controls().is_empty() {
        let text = match state {
            State::Reading => "Reading…",
            State::Deleting(_) => "Deleting…",
            _ => "Saving…",
        };
        return row.child(settings_value(text.to_owned()));
    }
    row.child(
        settings_group().children(state.controls().iter().map(|&(word, label)| {
            settings_control(format!("{id}-{word}"), format!("{name}, {label}"))
                .picked(state.word() == word)
                .child(label)
                .on_click(cx.listener(move |page, _, _, cx| {
                    if page.settings.history.choice(source).state == state {
                        page.history_press(source, word, cx);
                    }
                }))
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::PathBuf;
    use std::sync::Barrier;

    #[test]
    fn the_files_choice_says_what_it_keeps_and_what_else_macos_gives_before_it_is_on() {
        // Goal: nobody opts in without the four things the privacy policy has them told first.
        // Method: read the row of a choice that is off.
        let told = history_description(Source::Files, State::Off((1, 2)));

        assert!(told.contains("A path can itself be private."), "{told}");
        assert!(told.contains("in at most 134 MB"), "{told}");
        assert!(
            told.contains("the addresses and ports of internet sockets"),
            "{told}"
        );
        assert!(
            told.contains(
                "Turning this off deletes what it saved, and so does opening Flightdeck after \
                 this Mac restarts. Nothing is deleted while Flightdeck is not running."
            ),
            "{told}"
        );
    }

    #[test]
    fn the_sockets_choice_says_what_it_keeps_and_what_else_macos_gives_before_it_is_on() {
        // Goal and method as above, for the other choice.
        let told = history_description(Source::Network, State::Off((1, 2)));

        assert!(told.contains("in at most 67 MB"), "{told}");
        assert!(told.contains("the paths of local sockets"), "{told}");
        assert!(
            told.contains(
                "Turning this off deletes what it saved, and so does opening Flightdeck after \
                 this Mac restarts. Nothing is deleted while Flightdeck is not running."
            ),
            "{told}"
        );
    }

    /// A new recording of which both choices are off, and what names it.
    fn recording(name: &str) -> (PathBuf, (u64, u64)) {
        let path = scratch::directory().join(name).join("recording");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&path)
            .unwrap();
        let State::Off(id) = history_change(&path, Source::Files, State::Reading).unwrap() else {
            panic!("new recording must start off");
        };
        (path, id)
    }

    /// What the two choices read once both changes, started at once, have ended.
    fn changed_at_once(path: &Path, actions: [State; 2]) -> [Result<&'static str, Error>; 2] {
        let start = Barrier::new(2);
        let change = |source, action| {
            start.wait();
            history_change(path, source, action).map(State::word)
        };
        std::thread::scope(|scope| {
            let files = scope.spawn(|| change(Source::Files, actions[0]));
            let network = change(Source::Network, actions[1]);
            [files.join().unwrap(), network]
        })
    }

    #[test]
    fn both_choices_turned_on_at_once_are_both_on() {
        // Goal: a user who turns both on, one right after the other, has both on.
        // Method: start the two changes at the same moment, in a new recording each time.
        for round in 0..8 {
            let (path, id) = recording(&format!("history-both-on-{round}"));

            let changed = changed_at_once(&path, [State::Saving(id); 2]);

            assert_eq!(changed, [Ok("on"), Ok("on")]);
        }
    }

    #[test]
    fn both_choices_turned_off_at_once_are_both_off() {
        // Goal: a user who deletes both histories, one right after the other, has both deleted.
        // Method: as above, from a recording with both choices on.
        for round in 0..8 {
            let (path, id) = recording(&format!("history-both-off-{round}"));
            let confirmed = [Source::Files, Source::Network].map(|source| {
                match history_change(&path, source, State::Saving(id)).unwrap() {
                    State::On(grant) => State::Deleting(Some(grant)),
                    _ => panic!("the choice did not turn on"),
                }
            });

            let changed = changed_at_once(&path, confirmed);

            assert_eq!(changed, [Ok("off"), Ok("off")]);
        }
    }

    #[test]
    fn a_choice_turned_on_while_the_recorder_checks_its_folder_is_on() {
        // Goal: a user who turns on a choice they had before is not refused because the recorder
        // looks at its folder at that moment.
        // Method: hold the lock the recorder takes on that folder, and let go of it after the
        // change has started.
        let (path, id) = recording("history-folder-held");
        let folder = path.with_file_name("trial-peers");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&folder)
            .unwrap();
        let held = std::fs::File::open(&folder).unwrap();
        held.try_lock().unwrap();
        let recorder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
        });

        let changed = history_change(&path, Source::Network, State::Saving(id));

        recorder.join().unwrap();
        assert!(matches!(changed, Ok(State::On(_))));
    }

    #[test]
    fn deletion_applies_only_to_the_confirmed_permission() {
        // Change the grant in a second window before the old Delete reaches storage.
        let path = scratch::directory().join("history-grants/recording");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&path)
            .unwrap();
        let change = |action| history_change(&path, Source::Network, action);
        let State::Off(id) = change(State::Reading).unwrap() else {
            panic!("new recording must start off");
        };
        let State::On(old) = change(State::Saving(id)).unwrap() else {
            panic!("first grant did not open");
        };
        change(State::Deleting(Some(old))).unwrap();
        let current = change(State::Saving(id)).unwrap();

        assert!(matches!(current, State::On(_)));
        assert!(matches!(
            change(State::Deleting(Some(old))),
            Err(Error::Denied)
        ));
        assert!(matches!(change(State::Deleting(None)), Err(Error::Denied)));
        assert!(change(State::Reading).unwrap() == current);
    }

    #[test]
    fn permission_controls_cannot_follow_a_replacement_recording() {
        // Replace the folder after Settings reads Off but before the press reaches disk.
        let root = scratch::directory().join("history-replaced");
        let path = root.join("recording");
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700).recursive(true).create(&path).unwrap();
        let source = Source::Files;
        let State::Off(original) = history_change(&path, source, State::Reading).unwrap() else {
            panic!("new recording must start off");
        };
        std::fs::rename(&path, root.join("original")).unwrap();
        builder.create(&path).unwrap();

        let result = history_change(&path, source, State::Saving(original));

        assert!(matches!(result, Err(Error::Denied)));
    }
}
