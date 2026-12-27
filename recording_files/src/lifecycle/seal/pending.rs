//! The hours, or the days, that wait for their file (docs/recording-format.md, Which hours get a
//! file, Which days get a file), in the order they are built.
use super::TRIES_MAX;

/// An hour or day waiting for its file, and the builds it has failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Waiting {
    start: u64,
    tries: u8,
}

/// Room for a fixed number of hours or days, which drops the oldest where one more comes.
pub(super) struct Pending {
    entries: Vec<Waiting>,
    /// Whether one was dropped for want of room since the last search of the recording, so only
    /// another search finds it again.
    dropped: bool,
}

impl Pending {
    pub(super) fn new(room: usize) -> Self {
        assert!(room > 0);
        Self {
            entries: Vec::with_capacity(room),
            dropped: false,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The hours or days waiting, in the order they are built.
    pub(super) fn starts(&self) -> impl Iterator<Item = u64> + '_ {
        self.entries.iter().map(|entry| entry.start)
    }

    /// Adds `start` to the end where it is not there.
    pub(super) fn push(&mut self, start: u64) {
        if self.starts().any(|waiting| waiting == start) {
            return;
        }
        self.room_make();
        self.entries.push(Waiting { start, tries: 0 });
    }

    /// Puts `start` first, moving it where it is there and otherwise adding it, so it is built in
    /// this pass.
    pub(super) fn first(&mut self, start: u64) {
        let index = self.starts().position(|waiting| waiting == start);
        let entry = if let Some(index) = index {
            self.entries.remove(index)
        } else {
            self.room_make();
            Waiting { start, tries: 0 }
        };
        self.entries.insert(0, entry);
    }

    fn room_make(&mut self) {
        if self.entries.len() < self.entries.capacity() {
            return;
        }
        let oldest = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, entry)| entry.start)
            .map(|(index, _)| index);
        if let Some(oldest) = oldest {
            self.entries.remove(oldest);
            self.dropped = true;
        }
    }

    /// Takes out `start`, whose file is written.
    pub(super) fn remove(&mut self, start: u64) {
        self.entries.retain(|entry| entry.start != start);
    }

    /// Counts a failed build of `start`, and takes it out after its last try, giving whether it
    /// did.
    pub(super) fn failed(&mut self, start: u64) -> bool {
        for entry in &mut self.entries {
            if entry.start == start {
                entry.tries = entry.tries.saturating_add(1);
            }
        }
        let before = self.entries.len();
        self.entries.retain(|entry| entry.tries < TRIES_MAX);
        self.entries.len() < before
    }

    pub(super) fn newest_first(&mut self) {
        self.entries
            .sort_unstable_by_key(|entry| std::cmp::Reverse(entry.start));
    }

    /// Whether one was dropped for want of room since the last search.
    pub(super) fn dropped(&self) -> bool {
        self.dropped
    }

    /// Notes that a search of the recording begins, which finds again what was dropped.
    pub(super) fn search_begins(&mut self) {
        self.dropped = false;
    }
}
