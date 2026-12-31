//! The card under the pointer. It says what a program is and what started it, wherever its name
//! stands, what a reading is, and what a button of the bar does.
use std::ffi::OsStr;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyView, Context, Div, Entity, IntoElement, Render, SharedString, Task, WeakEntity, Window,
    div, prelude::*, px, rgb,
};

use super::{Purpose, place, purpose};
use crate::live_bar_control::BarControl;
use crate::live_board::{MODULE_RADIUS, ink};
use crate::live_dashboard::{LiveDashboard, PAGE_FONT};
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
    place: Option<String>,
    started: Option<String>,
    /// The read of what started it, none once it ended.
    reading: Option<Task<()>>,
}

impl PurposeCard {
    /// The card of `app`, which asks `page` what started `subject`.
    fn new(
        (app, subject): (&AppKeyed, Option<&Subject>),
        page: &Entity<LiveDashboard>,
        cx: &mut Context<Self>,
    ) -> Self {
        let home = std::env::var_os("HOME");
        let mut card = Self {
            name: owner_name(app.0, &app.1),
            purpose: purpose(app),
            place: place(app, home.as_deref().and_then(OsStr::to_str)),
            started: None,
            reading: None,
        };
        let read = subject.and_then(|subject| {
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
        let place = self.place.clone();
        purpose.into_iter().chain(place).chain(started).collect()
    }
}

impl Render for PurposeCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let lines = self.lines();
        if lines.iter().all(String::is_empty) {
            return div(); // A card with nothing but the name would only cover the list.
        }

        card(self.name.clone(), None, lines)
    }
}

/// The card of the name of a reading, which a person may not know.
struct WordCard {
    name: SharedString,
    says: &'static str,
}

impl Render for WordCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        card(self.name.to_string(), None, vec![self.says.into()])
    }
}

/// The card of a button of the bar.
struct ControlCard {
    name: &'static str,
    key: Option<&'static str>,
}

impl Render for ControlCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        card(self.name.into(), self.key, Vec::new())
    }
}

/// The card under the pointer, with `name` over its `lines`, and beside it the `key` that does what
/// a press on it does.
fn card(name: String, key: Option<&'static str>, lines: Vec<String>) -> Div {
    #[cfg(feature = "automation")]
    let painted = {
        let said = lines.iter().filter(|line| !line.is_empty()).cloned();
        let key = key.into_iter().map(str::to_owned);
        card_painted(
            std::iter::once(name.clone())
                .chain(key)
                .chain(said)
                .collect(),
        )
    };
    let selector = format!("purpose:{name}");
    let card = div()
        .debug_selector(move || selector)
        .max_w(px(CARD_WIDTH_MAX))
        .p(px(10.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .rounded(px(MODULE_RADIUS))
        .shadow_md()
        .bg(rgb(ink::RAISED))
        .border_1()
        .border_color(rgb(ink::EDGE))
        // It draws outside the page, whose letters it would take otherwise.
        .font_family(PAGE_FONT)
        .text_size(px(13.0))
        .child(
            div()
                .flex()
                .gap(px(10.0))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(ink::TEXT))
                        .child(name),
                )
                .children(key.map(|key| {
                    div()
                        .debug_selector(move || format!("purpose-key:{key}"))
                        .flex_shrink_0()
                        .text_color(rgb(ink::LABEL))
                        .child(key)
                })),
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

/// What a card is about.
#[derive(PartialEq)]
pub(crate) enum Named {
    /// An App, and whose start is asked about where that is known.
    App(AppKeyed, Option<Subject>),
    Control(BarControl),
}

impl Named {
    /// Its card, none for a button whose press led to what the window shows already.
    fn card(
        &self,
        page: &Entity<LiveDashboard>,
        window: &Window,
        cx: &mut gpui::App,
    ) -> Option<AnyView> {
        let control = match self {
            Self::App(app, subject) => {
                let card = cx.new(|cx| PurposeCard::new((app, subject.as_ref()), page, cx));
                return Some(card.into());
            }
            Self::Control(control) => *control,
        };

        let page = page.read(cx);
        if page.bar_control_open(control) {
            return None;
        }
        let name = page.bar_control_name(control);
        let key = page.bar_control_key(control, window, cx);
        Some(cx.new(|_| ControlCard { name, key }).into())
    }
}

/// What the user pressed last that has a card. It stays away until the pointer has left what was
/// pressed, since it would cover what the press led to.
pub(crate) struct NamePressed {
    named: Rc<Named>,
    /// Whether the pointer's last move was over it.
    under: bool,
}

impl LiveDashboard {
    /// Follows the pointer after it moved, which each name it moved over has heard of by now.
    pub(crate) fn name_pressed_follow(&mut self) {
        let pressed = self.name_pressed.as_mut();
        if !pressed.is_some_and(|pressed| std::mem::take(&mut pressed.under)) {
            self.name_pressed = None;
        }
    }

    fn name_pressed_mut(&mut self, named: &Named) -> Option<&mut NamePressed> {
        let pressed = self.name_pressed.as_mut();
        pressed.filter(|pressed| *pressed.named == *named)
    }
}

/// What names something and says what it is once the pointer rests on it.
pub(crate) trait Explained: gpui::StatefulInteractiveElement {
    /// Has a card say what the reading called `name` is, none where its name says it all.
    fn explained_in(self, name: SharedString, says: Option<&'static str>) -> Self {
        let Some(says) = says else {
            return self;
        };
        self.tooltip(move |_, cx| {
            let name = name.clone();
            cx.new(|_| WordCard { name, says }).into()
        })
    }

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
        self.explained_until_pressed(Named::App(app.clone(), subject), page)
    }

    /// Has a card name `control` and the key that does the same.
    fn explained_control(self, control: BarControl, page: WeakEntity<LiveDashboard>) -> Self {
        self.explained_until_pressed(Named::Control(control), page)
    }

    /// Has a card say what `named` is, but after a press on it only once the pointer comes back.
    fn explained_until_pressed(self, named: Named, page: WeakEntity<LiveDashboard>) -> Self {
        let named = Rc::new(named);
        let (pressed, moved) = (Rc::clone(&named), Rc::clone(&named));
        let (pressed_page, moved_page) = (page.clone(), page.clone());
        self.capture_any_mouse_down(move |_, _, cx| {
            if let Some(page) = pressed_page.upgrade() {
                let named = Rc::clone(&pressed);
                page.update(cx, |page, _| {
                    page.name_pressed = Some(NamePressed {
                        named,
                        under: false,
                    });
                });
            }
        })
        .on_mouse_move(move |_, _, cx| {
            if let Some(page) = moved_page.upgrade() {
                page.update(cx, |page, _| {
                    if let Some(pressed) = page.name_pressed_mut(&moved) {
                        pressed.under = true;
                    }
                });
            }
        })
        .tooltip(move |window, cx| {
            let shown = page
                .upgrade()
                .filter(|page| page.update(cx, |page, _| page.name_pressed_mut(&named).is_none()));
            let card = shown.and_then(|page| named.card(&page, window, cx));
            // gpui takes back no card that was on its way at a press, so an empty one comes.
            card.unwrap_or_else(|| cx.new(|_| gpui::Empty).into())
        })
    }
}

impl<Element: gpui::StatefulInteractiveElement> Explained for Element {}
