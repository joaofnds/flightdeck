//! How a word in a plot or under it comes and goes, such as the name of a state or a time. It
//! stands whole but for a short way at each end of its room, where all of it fades, so that no end
//! cuts it. What is left of a cut one reads as another word: "Not in use" as "use".
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fade {
    /// How far from an end of its room it is whole again, in the screen's pixels.
    pub over: f64,
    /// The color it stands on.
    pub ground: u32,
}

impl Fade {
    /// How much of a word that takes `word` shows in `room`, both in the screen's pixels.
    pub(crate) fn opacity(self, word: &Range<f64>, room: &Range<f64>) -> f64 {
        assert!(self.over > 0.0);
        assert!(word.start <= word.end);
        let nearest = (word.start - room.start).min(room.end - word.end);
        (nearest / self.over).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
#[path = "live_plot_fade_tests.rs"]
mod tests;
