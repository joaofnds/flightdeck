//! What draws the content of a plot. A page that shows other seconds draws all its graphs again in
//! one frame, and a stack of Apps takes some milliseconds, so each plot is drawn on a thread of its
//! own while the frame lays out the rest of the page.
use std::sync::Arc;
use std::thread::JoinHandle;

use gpui::Pixels;

use super::fade::Fade;
use super::{Area, Sprite, Track};
use crate::charts;
use crate::charts::content::Content;
use crate::charts::picture::{self, Bitmap, DrawingSpaces, Print};
use crate::live_board::ink;

/// How long a word that passes takes to come and to go. One that took a part of its way instead
/// would stand half drawn for a minute over a range of hours, as if it were a fault.
const WORD_FADES_SECONDS: f64 = 0.5;

/// How far the drawing of a content has come.
pub(super) enum Drawn {
    /// It waits for what first shows it. It then keeps what stays of the drawing of the content
    /// before.
    Waits(Option<Drawing>),
    /// A thread draws its plot, which what first shows it waits for. One that nothing shows ends
    /// with the plot it draws.
    Begun(JoinHandle<Option<Bitmap>>),
    Whole(Drawing),
}

impl Default for Drawn {
    fn default() -> Self {
        Self::Waits(None)
    }
}

impl Drawn {
    /// What the drawing of the next content waits with. None is left here.
    pub(super) fn handed_on(&mut self) -> Self {
        match std::mem::take(self) {
            Self::Whole(drawing) => Self::Waits(Some(drawing)),
            Self::Begun(_) => Self::Waits(None),
            waits @ Self::Waits(_) => waits,
        }
    }

    pub(super) const fn is_whole(&self) -> bool {
        matches!(self, Self::Whole(_))
    }

    /// Has a thread draw the plot of `content`, unless it keeps a part of the drawing before, which
    /// takes about as long to copy as a thread does to start. Where macOS has no thread for it, it
    /// goes on to wait.
    pub(super) fn begin(&mut self, content: &Arc<Content>, spaces: &DrawingSpaces) {
        let Self::Waits(last) = self else {
            unreachable!("a content is begun once");
        };
        let last = last.as_ref().and_then(Drawing::print);
        if last.is_some_and(|last| picture::plot_keeps(content, last)) {
            return;
        }

        let (content, spaces) = (Arc::clone(content), spaces.clone());
        let draw = move || picture::plot_picture(&content, None, &spaces);
        if let Ok(thread) = std::thread::Builder::new().spawn(draw) {
            *self = Self::Begun(thread);
        }
    }

    /// The drawing of `content`, drawn or waited for where it is not whole yet.
    pub(super) fn whole(&mut self, content: &Arc<Content>, spaces: &DrawingSpaces) -> &Drawing {
        let drawing = match std::mem::take(self) {
            Self::Whole(drawing) => drawing,
            Self::Waits(last) => {
                let last = last.as_ref().and_then(Drawing::print);
                let plot = picture::plot_picture(content, last, spaces);
                Drawing::of(content, plot, spaces)
            }
            Self::Begun(thread) => {
                let plot = thread.join();
                let plot = plot.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                Drawing::of(content, plot, spaces)
            }
        };
        assert!(Arc::ptr_eq(&drawing.content, content));
        *self = Self::Whole(drawing);
        let Self::Whole(drawing) = self else {
            unreachable!("it was just made whole");
        };
        drawing
    }
}

/// What a content was drawn as.
pub(super) struct Drawing {
    content: Arc<Content>,
    /// None where macOS had no memory for it.
    plot: Option<Sprite<Bitmap>>,
    /// The times under the plot and the names of its states.
    pub(super) words: Vec<Sprite<Bitmap>>,
}

impl Drawing {
    /// That of `content`, whose plot was drawn as `plot`.
    pub(super) fn of(content: &Arc<Content>, plot: Option<Bitmap>, spaces: &DrawingSpaces) -> Self {
        let strip = content.strip;
        let plot = Sprite::of(plot, (Area::Plot, Pixels::ZERO), |_| {
            (Track::Time(strip.origin()), None)
        });

        let fade = |ground: u32| {
            let over = WORD_FADES_SECONDS * strip.pixels_per_second;
            Some(Fade { over, ground })
        };
        let labels = content.labels.iter().filter_map(|(second, label)| {
            Sprite::of(
                picture::label_picture(label, strip.scale, spaces),
                (Area::Labels, Pixels::ZERO),
                |width| {
                    let track = Track::Time(strip.centered(*second, width));
                    (track, fade(ink::MODULE))
                },
            )
        });
        let scale = f64::from(strip.scale);
        let at = |place: Pixels| strip.origin() + f64::from(f32::from(place)) * scale;
        let names = content.names.iter().filter_map(|name| {
            let track = Track::Within {
                start: at(name.room.start),
                end: at(name.room.end - name.width),
                padding: f64::from(charts::states::NAME_PADDING) * scale,
            };
            Sprite::of(
                picture::name_picture(name, strip.scale, spaces),
                (Area::Plot, name.top),
                |_| (track, fade(name.ground)),
            )
        });
        let words = labels.chain(names).collect();
        Self {
            content: Arc::clone(content),
            plot,
            words,
        }
    }

    /// Its content and the picture of its plot, none where macOS had no memory for it.
    fn print(&self) -> Option<Print<'_>> {
        let plot = self.plot.as_ref()?;
        Some((&*self.content, &plot.picture))
    }

    /// Its pictures as `hand` gives them over.
    pub(super) fn sprites<Picture>(
        &self,
        hand: impl Fn(&Bitmap) -> Option<Picture>,
    ) -> Vec<Sprite<Picture>> {
        let sprites = self.plot.iter().chain(&self.words);
        sprites.filter_map(|sprite| sprite.handed(&hand)).collect()
    }
}

impl Sprite<Bitmap> {
    /// A `bitmap` in its `area`, `top` below its top, which goes the way `goes` gives for its
    /// width. None where macOS had no memory for it.
    fn of(
        bitmap: Option<Bitmap>,
        (area, top): (Area, Pixels),
        goes: impl FnOnce(usize) -> (Track, Option<Fade>),
    ) -> Option<Self> {
        let Some(picture) = bitmap else {
            eprintln!("macOS gave no memory for a chart's picture");
            return None;
        };
        let (track, fade) = goes(picture.width);
        Some(Self {
            width: picture.width,
            height: picture.height,
            picture,
            area,
            top,
            track,
            fade,
        })
    }

    /// The same with its picture as `hand` gives it over, none where that gives none.
    fn handed<Picture>(
        &self,
        hand: impl Fn(&Bitmap) -> Option<Picture>,
    ) -> Option<Sprite<Picture>> {
        let Some(picture) = hand(&self.picture) else {
            eprintln!("macOS gave no memory to show a chart's picture");
            return None;
        };
        Some(Sprite {
            picture,
            width: self.width,
            height: self.height,
            area: self.area,
            top: self.top,
            track: self.track,
            fade: self.fade,
        })
    }
}

#[cfg(test)]
#[path = "live_plot_drawing_tests.rs"]
mod tests;
