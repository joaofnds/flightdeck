//! The card that says under the pointer what a program is, wherever its name stands.
use gpui::{Context, IntoElement, Render, Window, div, prelude::*, px, rgb};

use super::{Purpose, purpose};
use crate::live_board::ink;
use crate::live_projection::{AppKeyed, owner_name};

/// The widest a line of it grows, past which the eye loses its place at the next.
const CARD_WIDTH_MAX: f32 = 300.0;
/// How far under the pointer it stands, so that the name it explains stays readable.
const CARD_DROP: f32 = 14.0;

/// What the card of the window's last frame says, its name first, none where the frame has none.
/// gpui also renders a card that it then finds the pointer gone from, so only painting one tells
/// that it shows.
#[cfg(feature = "automation")]
struct CardShown(Option<[String; 2]>);

#[cfg(feature = "automation")]
impl gpui::Global for CardShown {}

/// Forgets the card of the last frame as the page begins another, before gpui draws its card.
#[cfg(feature = "automation")]
pub(crate) fn frame_begins(cx: &mut gpui::App) {
    cx.set_global(CardShown(None));
}

/// What the card under the pointer says, its name first, none where none shows.
#[cfg(feature = "automation")]
pub(crate) fn card_shown(cx: &gpui::App) -> Option<[String; 2]> {
    cx.try_global::<CardShown>()?.0.clone()
}

/// Takes no room, and notes that the card it is in, which `says` that, was painted.
#[cfg(feature = "automation")]
fn card_painted(says: [String; 2]) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |_, (), _, cx| cx.set_global(CardShown(Some(says))),
    )
    .absolute()
}

struct PurposeCard {
    name: String,
    purpose: Purpose,
}

impl Render for PurposeCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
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
            .child(
                div()
                    .text_color(rgb(ink::VALUE))
                    .child(self.purpose.words()),
            );
        #[cfg(feature = "automation")]
        let card = card.child(card_painted([self.name.clone(), self.purpose.words()]));
        div().pt(px(CARD_DROP)).child(card)
    }
}

/// What names an App or a process and says what it is once the pointer rests on it.
pub(crate) trait Explained: gpui::StatefulInteractiveElement {
    /// Leaves it as it is where this app does not know `app`.
    fn explained(self, app: &AppKeyed) -> Self {
        let Some(purpose) = purpose(app) else {
            return self;
        };
        let name = owner_name(app.0, &app.1);
        self.tooltip(move |_, cx| {
            let name = name.clone();
            cx.new(|_| PurposeCard { name, purpose }).into()
        })
    }
}

impl<Named: gpui::StatefulInteractiveElement> Explained for Named {}
