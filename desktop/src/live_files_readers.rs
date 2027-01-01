//! The readers of the recording's files behind a page. Each keeps the files of its last read
//! decoded, so what the user looks at again is not decoded again.
use std::sync::Weak;
use std::time::{Duration, SystemTime};

use recording_files::level::Level;

use super::{OpenFilesDecoded, Reader};

/// How long a page keeps the files of the last range it left for another, counted at its reads. A
/// user who compares two ranges comes back sooner, and one who comes back later waits for the files
/// to be decoded again. It keeps no range left before that one, since going through them all would
/// hold a few tens of megabytes of each.
const LEFT_KEPT: Duration = Duration::from_secs(30);

/// The readers of one page.
pub(super) struct Readers {
    /// Read the charts.
    pub(super) levels: LevelCaches,
    /// Reads exact seconds for the readouts when a chart uses summaries or a second is chosen,
    /// without evicting the charts' cached files.
    pub(super) seconds: Cache,
    /// Finds when the newest reading was taken where the page shows another second, which `seconds`
    /// then keeps the file of.
    pub(super) newest: Cache,
    /// Ranks whom the board's graphs that ask for themselves draw apart, over longer spans than
    /// the charts' own readers keep.
    pub(super) owners: Cache,
    /// Reads the spans the range begins and ends in, whose files a ranking of the range would
    /// otherwise have to read again.
    pub(super) ends: Cache,
    /// Lists every process of the range, which takes the longest, so it can end before the others.
    pub(super) list: Cache,
}

impl Readers {
    pub(super) fn new() -> Self {
        Self::sharing(&OpenFilesDecoded::default())
    }

    fn sharing(opens: &OpenFilesDecoded) -> Self {
        Self {
            levels: LevelCaches::sharing(opens),
            seconds: Cache::sharing(opens),
            newest: Cache::sharing(opens),
            owners: Cache::sharing(opens),
            ends: Cache::sharing(opens),
            list: Cache::sharing(opens),
        }
    }

    /// The readers of another page of the same recording, which start with what these keep.
    pub(super) fn apart(&self) -> Self {
        Self {
            levels: self.levels.apart(),
            seconds: self.seconds.apart(),
            newest: self.newest.apart(),
            owners: self.owners.apart(),
            ends: self.ends.apart(),
            list: self.list.apart(),
        }
    }

    /// The readers for the read that begins at `now`, which leaves these empty until it ends, of a
    /// page that draws the levels `drawn` until then.
    pub(super) fn lend(&mut self, now: SystemTime, drawn: &[Level]) -> Self {
        Self {
            levels: self.levels.lend(now, drawn),
            seconds: self.seconds.lend(),
            newest: self.newest.lend(),
            owners: self.owners.lend(),
            ends: self.ends.lend(),
            list: self.list.lend(),
        }
    }

    pub(super) fn owned_by(&mut self, owner: Weak<()>) {
        self.levels.owned_by(&owner);
        self.seconds.owned_by(owner.clone());
        self.newest.owned_by(owner.clone());
        self.owners.owned_by(owner.clone());
        self.ends.owned_by(owner.clone());
        self.list.owned_by(owner);
    }

    /// A reader that shares what these decoded of the open files and no other file.
    pub(super) fn beside(&self) -> Reader {
        self.seconds.beside()
    }

    pub(super) fn discard_open_parts(&mut self) {
        self.levels.discard_open_parts();
        self.seconds.discard_open_parts();
        self.newest.discard_open_parts();
        self.owners.discard_open_parts();
        self.ends.discard_open_parts();
        self.list.discard_open_parts();
    }

    #[cfg(test)]
    pub(super) fn files_read(&self) -> u64 {
        let caches = [
            &self.seconds,
            &self.newest,
            &self.owners,
            &self.ends,
            &self.list,
        ];
        self.levels.files_read() + caches.map(Cache::files_read).iter().sum::<u64>()
    }
}

/// Keep the published revisions available while the worker owns the reader.
pub(super) struct Cache {
    reader: Option<Box<Reader>>,
    /// What the page's readers decoded of the open files, which each of them keeps in here.
    opens: OpenFilesDecoded,
    owner: Option<Weak<()>>,
    files: u64,
}

impl Cache {
    fn sharing(opens: &OpenFilesDecoded) -> Self {
        Self {
            reader: None,
            opens: opens.clone(),
            owner: None,
            files: 0,
        }
    }

    /// Ends its reads from now on once `owner` drops.
    pub(super) fn owned_by(&mut self, owner: Weak<()>) {
        self.owner = Some(owner);
    }

    fn lend(&mut self) -> Self {
        self.files = self.files_revision();
        Self {
            reader: self.reader.take(),
            ..Self::sharing(&self.opens)
        }
    }

    /// The same readings' cache for another page, which starts with what this one keeps, or with
    /// what was decoded of the open files alone while a read has its reader.
    fn apart(&self) -> Self {
        let reader = self.reader.as_deref().map(Reader::starting_from);
        Self {
            reader: reader.map(Box::new),
            ..Self::sharing(&self.opens)
        }
    }

    fn beside(&self) -> Reader {
        Reader::sharing(&self.opens)
    }

    pub(super) fn files_revision(&self) -> u64 {
        self.reader
            .as_deref()
            .map_or(self.files, Reader::files_revision)
    }

    fn discard_open_parts(&mut self) {
        if let Some(reader) = &mut self.reader {
            reader.discard_open_parts();
        }
    }

    #[cfg(test)]
    pub(super) fn files_read(&self) -> u64 {
        self.reader.as_deref().map_or(0, Reader::files_read)
    }

    pub(super) fn get(&mut self) -> &mut Reader {
        let reader = self
            .reader
            .get_or_insert_with(|| Box::new(Reader::sharing(&self.opens)));
        if let Some(owner) = self.owner.take() {
            reader.cancel_with(owner);
        }
        reader
    }
}

/// A reader for each level the charts read, since a reader keeps the files of its last read alone.
/// A range moved, or shown again soon, then finds what was decoded for it, whatever other level the
/// charts read in between.
pub(super) struct LevelCaches([LevelCache; Level::ALL.len()]);

struct LevelCache {
    cache: Cache,
    /// When the first read after the page drew the level last began, none while it draws it. The
    /// charts of a long range can go minutes between two reads of the level they draw.
    left: Option<SystemTime>,
    /// Whether anything asked for its reader since the last read began. The charts of an old range
    /// draw spans because its seconds are gone, which each read of it tells by reading them first.
    read: bool,
}

impl LevelCache {
    fn new(cache: Cache) -> Self {
        Self {
            cache,
            left: None,
            read: false,
        }
    }

    /// The level's cache for a read that begins at `now`, of a page that draws the level until then
    /// where `drawn`, and keeps what it left before now for `kept`.
    fn lend(&mut self, now: SystemTime, drawn: bool, kept: Duration) -> Self {
        let before = self.left.filter(|_| !self.read);
        let left = (!drawn).then(|| before.unwrap_or(now));
        // A clock set back says nothing of how long ago the page left the level.
        let soon = |left| left == now || now.duration_since(left).is_ok_and(|away| away < kept);
        let mut cache = self.cache.lend();
        if !left.is_none_or(soon) {
            cache.reader = None;
        }
        Self {
            cache,
            left,
            read: false,
        }
    }
}

impl LevelCaches {
    fn sharing(opens: &OpenFilesDecoded) -> Self {
        Self(Level::ALL.map(|_| LevelCache::new(Cache::sharing(opens))))
    }

    fn apart(&self) -> Self {
        let apart = |level: &LevelCache| LevelCache::new(level.cache.apart());
        Self(self.0.each_ref().map(apart))
    }

    fn lend(&mut self, now: SystemTime, drawn: &[Level]) -> Self {
        let drawn = Level::ALL.map(|level| drawn.contains(&level));
        let range_left =
            (self.0.iter().zip(drawn)).any(|(level, drawn)| level.left.is_none() && !drawn);
        let kept = if range_left {
            Duration::ZERO
        } else {
            LEFT_KEPT
        };
        Self(std::array::from_fn(|index| {
            self.0[index].lend(now, drawn[index], kept)
        }))
    }

    /// Lets go of the files of every level but those `drawn`.
    pub(super) fn keep(&mut self, drawn: &[Level]) {
        for (level, kept) in Level::ALL.into_iter().zip(&mut self.0) {
            if !drawn.contains(&level) {
                kept.cache.reader = None;
            }
        }
    }

    pub(super) fn owned_by(&mut self, owner: &Weak<()>) {
        for level in &mut self.0 {
            level.cache.owned_by(owner.clone());
        }
    }

    pub(super) fn files_revision(&self, level: Level) -> u64 {
        self.0[level_index(level)].cache.files_revision()
    }

    fn discard_open_parts(&mut self) {
        for level in &mut self.0 {
            level.cache.discard_open_parts();
        }
    }

    #[cfg(test)]
    pub(super) fn files_read(&self) -> u64 {
        self.0.iter().map(|level| level.cache.files_read()).sum()
    }

    /// Whether anything read at `level` is kept.
    #[cfg(test)]
    pub(super) fn keeps(&self, level: Level) -> bool {
        self.0[level_index(level)].cache.reader.is_some()
    }

    pub(super) fn get(&mut self, level: Level) -> &mut Reader {
        let level = &mut self.0[level_index(level)];
        level.read = true;
        level.cache.get()
    }
}

/// The place of `level` among `Level::ALL`.
fn level_index(level: Level) -> usize {
    let index = Level::ALL.into_iter().position(|each| each == level);
    let Some(index) = index else {
        unreachable!("every level is among them all");
    };
    index
}

#[cfg(test)]
#[path = "live_files_readers_tests.rs"]
mod tests;
