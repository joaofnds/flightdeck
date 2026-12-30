//! What started the program the Simple page's headline names, and the reads that answer it and the
//! cards under the pointer. They are read beside the page, since a page asks it of one name at a
//! time and the charts' own read takes all it holds of every App.
use std::time::Duration;

use gpui::{Context, Task};
use recording_files::ReadError;

use super::LiveDashboard;
use super::files_chart::FilesError;
use crate::live_graphs::shipped;
use crate::live_projection::{AppKeyed, measure_index};
use crate::live_simple::Part;
use crate::live_started::{Started, StartedAsked, Subject, Time};
use crate::live_week::DAY;

/// The longest a frame waits for the answer, which over an hour takes a tenth of this.
const WAIT_MAX: Duration = Duration::from_millis(100);
/// How far a range moves on before the page asks again, since what starts a program seldom changes.
const FRESH_SECONDS: u64 = 60;
/// How far it may have moved on for the last answer to stand while the next is read.
const NEAR_SECONDS: u64 = 5 * 60;

/// What a read of it gives.
type StartedRead = Task<Result<Started, ReadError>>;

/// What the Simple page holds of what started the program its headline names.
#[derive(Default)]
pub(crate) struct StartedState {
    /// The last question answered, with no answer where its read failed.
    answered: Option<(StartedAsked, Option<Started>)>,
    reading: Option<(StartedAsked, Task<()>)>,
}

impl StartedState {
    fn takes(&mut self, asked: StartedAsked, read: Result<Started, ReadError>) {
        let answer = match read {
            Ok(started) => Some(started),
            Err(error) => {
                eprintln!("what started a program: {}", FilesError::Read(error));
                None
            }
        };
        self.reading = None;
        self.answered = Some((asked, answer));
    }

    /// The answer to a question like `asked`, none where the last was of anything else.
    fn answer(&self, asked: &StartedAsked) -> Option<&Started> {
        let (answered, answer) = self.answered.as_ref()?;
        answer
            .as_ref()
            .filter(|_| alike(answered, asked, NEAR_SECONDS))
    }
}

/// Whether both ask about one program, at the same second or over ranges whose ends lie less than
/// `apart` seconds from each other.
fn alike(one: &StartedAsked, other: &StartedAsked, apart: u64) -> bool {
    if one.subject != other.subject || one.measure != other.measure {
        return false;
    }
    match (&one.time, &other.time) {
        (Time::Range(one), Time::Range(other)) => {
            one.start.abs_diff(other.start) < apart && one.end.abs_diff(other.end) < apart
        }
        (one, other) => one == other,
    }
}

impl LiveDashboard {
    /// The question what started `subject`, by the work of `measure` over the time the page speaks
    /// of, none before the page has one.
    fn started_asked(&self, subject: Subject, measure: usize) -> Option<StartedAsked> {
        let time = if let Some(second) = self.pinned_second() {
            let hold = self.hold.as_ref();
            let name = hold.and_then(|hold| hold.reading.target.name());
            Time::Second(second, name.filter(|name| name.wall_second == second))
        } else if self.board_shown() && !self.board_follows_range() {
            // The page counts over days of its own, of which the recording says who started what
            // for the last.
            let end = self.files_newest_second()? + 1;
            Time::Range(end.saturating_sub(DAY)..end)
        } else {
            let window = self.view_window()?;
            let newest = self.files_newest_second()?;
            let end = (window.first + window.span).min(newest + 1);
            if end <= window.first {
                return None;
            }
            Time::Range(window.first..end)
        };
        Some(StartedAsked {
            subject,
            measure,
            time,
        })
    }

    /// Reads what started `subject` over the time the page speaks of, by who used the processor.
    pub(crate) fn started_read(
        &self,
        subject: Subject,
        cx: &mut Context<Self>,
    ) -> Option<StartedRead> {
        let asked = self.started_asked(subject, measure_index("cpu_ns"))?;
        self.started_read_begin(asked, cx)
    }

    fn started_read_begin(&self, asked: StartedAsked, cx: &Context<Self>) -> Option<StartedRead> {
        let (recording, mut reader) = self.files_reader_beside()?;
        let executor = cx.background_executor();
        Some(executor.spawn(async move { asked.read(&mut reader, &recording) }))
    }

    fn started_headline_asked(&self) -> Option<StartedAsked> {
        let (part, app) = self.simple_leader()?;
        let measure = shipped().graphs.split(part.chart())?.measure;
        self.started_asked(Subject::of(&app)?, measure)
    }

    /// Has the Simple page know what started the program its headline names. A frame that names
    /// another waits a moment for it, since a sentence that came later would push those after it
    /// aside. While the pointer drags the range past other programs it asks of none, and waits for
    /// none while it holds the range, so that the charts keep up with it.
    pub(super) fn started_ready(&mut self, cx: &mut Context<Self>) {
        if self.strip_moves() {
            return;
        }
        let Some(asked) = self.started_headline_asked() else {
            return;
        };
        let state = &self.board.started;
        let known = |apart| {
            let answered = state.answered.as_ref();
            answered.is_some_and(|(answered, _)| alike(answered, &asked, apart))
        };
        let reading = state.reading.as_ref();
        if known(FRESH_SECONDS)
            || reading.is_some_and(|(reading, _)| alike(reading, &asked, FRESH_SECONDS))
        {
            return;
        }
        let wait = if known(NEAR_SECONDS) || self.strip_stretch().is_some() {
            Duration::ZERO
        } else {
            WAIT_MAX
        };
        let Some(read) = self.started_read_begin(asked.clone(), cx) else {
            return;
        };
        match cx.foreground_executor().block_with_timeout(wait, read) {
            Ok(read) => self.board.started.takes(asked, read),
            Err(read) => {
                let of = asked.clone();
                let task = cx.spawn(async move |view, cx| {
                    let read = read.await;
                    if let Some(view) = view.upgrade() {
                        view.update(cx, |page, cx| {
                            page.board.started.takes(of, read);
                            cx.notify();
                        });
                    }
                });
                self.board.started.reading = Some((asked, task));
            }
        }
    }

    /// What the Simple page says started `app`, which leads `part`, none while that is not known.
    pub(crate) fn started_sentence(&self, (part, app): (Part, &AppKeyed)) -> Option<String> {
        let subject = Subject::of(app)?;
        let measure = shipped().graphs.split(part.chart())?.measure;
        let asked = self.started_asked(subject, measure)?;
        self.board.started.answer(&asked)?.sentence(&asked.subject)
    }
}
