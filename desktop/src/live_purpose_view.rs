//! The card that says under the pointer what a program is and what started it, wherever its name
//! stands.
use std::time::Duration;

use gpui::{Context, IntoElement, Render, Task, WeakEntity, Window, div, prelude::*, px, rgb};

use super::{Purpose, purpose};
use crate::live_board::ink;
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::{AppKeyed, owner_name};
use crate::live_started::Subject;

/// The widest a line of it grows, past which the eye loses its place at the next.
const CARD_WIDTH_MAX: f32 = 300.0;
/// How far under the pointer it stands, so that the name it explains stays readable.
const CARD_DROP: f32 = 14.0;
/// The longest it waits for what started the program before it shows with a blank line for that,
/// which over an hour takes a tenth of this.
const WAIT_MAX: Duration = Duration::from_millis(100);

/// What the card of the window's last frame says, its name first, none where the frame has none.
/// gpui also renders a card that it then finds the pointer gone from, so only painting one tells
/// that it shows.
#[cfg(feature = "automation")]
struct CardShown(Option<Vec<String>>);

#[cfg(feature = "automation")]
impl gpui::Global for CardShown {}

/// Forgets the card of the last frame as the page begins another, before gpui draws its card.
#[cfg(feature = "automation")]
pub(crate) fn frame_begins(cx: &mut gpui::App) {
    cx.set_global(CardShown(None));
}

/// What the card under the pointer says, its name first, none where none shows.
#[cfg(feature = "automation")]
pub(crate) fn card_shown(cx: &gpui::App) -> Option<Vec<String>> {
    cx.try_global::<CardShown>()?.0.clone()
}

/// Takes no room, and notes that the card it is in, which `says` that, was painted.
#[cfg(feature = "automation")]
fn card_painted(says: Vec<String>) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |_, (), _, cx| cx.set_global(CardShown(Some(says))),
    )
    .absolute()
}

struct PurposeCard {
    name: String,
    purpose: Option<Purpose>,
    started: Option<String>,
    /// The read of what started it, none once it ended.
    reading: Option<Task<()>>,
}

impl PurposeCard {
    /// The card of `app`, which asks `page` what started `subject`.
    fn new(
        (app, subject): (&AppKeyed, Option<&Subject>),
        page: &WeakEntity<LiveDashboard>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut card = Self {
            name: owner_name(app.0, &app.1),
            purpose: purpose(app),
            started: None,
            reading: None,
        };
        let read = subject.zip(page.upgrade()).and_then(|(subject, page)| {
            let read = page.update(cx, |page, cx| page.started_read(subject.clone(), cx))?;
            Some((subject.clone(), read))
        });
        let Some((subject, read)) = read else {
            return card;
        };
        let read = async move {
            match read.await {
                Ok(started) => started.sentence(&subject),
                Err(error) => {
                    eprintln!("what started a program: {error:?}");
                    None
                }
            }
        };
        match cx.foreground_executor().block_with_timeout(WAIT_MAX, read) {
            Ok(started) => card.started = started,
            Err(read) => {
                card.reading = Some(cx.spawn(async move |card, cx| {
                    let started = read.await;
                    if let Some(card) = card.upgrade() {
                        card.update(cx, |card, cx| {
                            card.started = started;
                            card.reading = None;
                            cx.notify();
                        });
                    }
                }));
            }
        }
        card
    }

    /// What it says under the name, a line with nothing in it for what is still read.
    fn lines(&self) -> Vec<String> {
        let awaited = self.reading.as_ref().map(|_| String::new());
        let purpose = self.purpose.map(Purpose::words);
        let started = self.started.clone().or(awaited);
        purpose.into_iter().chain(started).collect()
    }
}

impl Render for PurposeCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let lines = self.lines();
        if lines.iter().all(String::is_empty) {
            return div(); // A card with nothing but the name would only cover the list.
        }

        #[cfg(feature = "automation")]
        let painted = {
            let said = lines.iter().filter(|line| !line.is_empty()).cloned();
            card_painted(std::iter::once(self.name.clone()).chain(said).collect())
        };
        let selector = format!("purpose:{}", self.name);
        let card = div()
            .debug_selector(move || selector)
            .max_w(px(CARD_WIDTH_MAX))
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .shadow_md()
            .bg(rgb(ink::RAISED))
            .border_1()
            .border_color(rgb(ink::EDGE))
            // It draws outside the page, whose letters it would take otherwise.
            .font_family(".AppleSystemUIFont")
            .text_size(px(13.0))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(ink::TEXT))
                    .child(self.name.clone()),
            )
            .children(lines.into_iter().map(|line| {
                // A line of a space stands as tall as the one to come.
                let line = if line.is_empty() { " ".into() } else { line };
                div().text_color(rgb(ink::VALUE)).child(line)
            }));
        #[cfg(feature = "automation")]
        let card = card.child(painted);
        div().pt(px(CARD_DROP)).child(card)
    }
}

/// What names an App or a process and says what it is once the pointer rests on it.
pub(crate) trait Explained: gpui::StatefulInteractiveElement {
    /// Has a card say what `app` is and what started it, over the time `page` speaks of.
    fn explained(self, app: &AppKeyed, page: WeakEntity<LiveDashboard>) -> Self {
        self.explained_as((app, Subject::of(app)), page)
    }

    /// The same of a name that stands for `subject`, such as a program of one App.
    fn explained_as(
        self,
        (app, subject): (&AppKeyed, Option<Subject>),
        page: WeakEntity<LiveDashboard>,
    ) -> Self {
        if subject.is_none() && purpose(app).is_none() {
            return self;
        }
        let app = app.clone();
        self.tooltip(move |_, cx| {
            cx.new(|cx| PurposeCard::new((&app, subject.as_ref()), &page, cx))
                .into()
        })
    }
}

impl<Named: gpui::StatefulInteractiveElement> Explained for Named {}
