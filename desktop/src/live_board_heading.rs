//! The reading beside the title of a graph.

/// A reading in words, and what a heading with room for it says after that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HeadingText {
    pub(super) said: String,
    pub(super) more: Option<String>,
}

impl HeadingText {
    /// Both parts where they have `room`, or the first alone.
    pub(super) fn within(self, room: impl Fn(&str) -> bool) -> Self {
        let more = if room(&self.whole()) { self.more } else { None };
        Self { more, ..self }
    }

    pub(super) fn whole(&self) -> String {
        match &self.more {
            Some(more) => format!("{}, {more}", self.said),
            None => self.said.clone(),
        }
    }
}
