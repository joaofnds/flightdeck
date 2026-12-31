//! The names of many readings, each in 16 bytes rather than the 40 of a `ReadingName`, since the
//! readings of a range are of few runs and a chart of a day names one for each minute of each line.
use super::ReadingName;
use crate::convert::{u32_from_usize, usize_from_u32};

/// What the names packed with it count from.
#[derive(Clone, Debug, Default)]
pub struct NameSources(Vec<Source>);

/// The first reading that names of one run count from. A run goes on to another part about every
/// minute, so a name keeps its own.
#[derive(Clone, Copy, Debug)]
struct Source {
    run: [u8; 16],
    second: u64,
    tick: u64,
}

/// A name that the `NameSources` it was packed with reads.
#[derive(Clone, Copy, Debug)]
pub struct PackedName {
    /// The place of its source.
    source: u32,
    part: u32,
    /// Its seconds and ticks past that source's.
    second: u32,
    tick: u32,
}

const _: () = assert!(size_of::<PackedName>() == 16);

/// How many of the last sources a name is looked for in. Readings come a file at a time, and a file
/// is of few runs.
const SOURCES_SOUGHT_MAX: usize = 32;

impl PackedName {
    /// The name of no reading.
    pub const NONE: Self = Self {
        source: u32::MAX,
        part: 0,
        second: 0,
        tick: 0,
    };
}

impl NameSources {
    /// `name`, which `name_of` gives back.
    pub fn pack(&mut self, name: &ReadingName) -> PackedName {
        let last = self.0.iter().enumerate().rev().take(SOURCES_SOUGHT_MAX);
        let mut found = last.filter_map(|(place, source)| source.pack(place, name));
        if let Some(packed) = found.next() {
            return packed;
        }

        let source = Source::around(name);
        let place = self.0.len();
        self.0.push(source);
        let Some(packed) = source.pack(place, name) else {
            unreachable!("a source names the reading it was made around");
        };
        packed
    }

    /// The name packed as `packed`, none of `PackedName::NONE`.
    #[must_use]
    pub fn name_of(&self, packed: PackedName) -> Option<ReadingName> {
        if packed.source == PackedName::NONE.source {
            return None;
        }
        let source = &self.0[usize_from_u32(packed.source)];
        Some(ReadingName {
            wall_second: source.second.strict_add(u64::from(packed.second)),
            run: source.run,
            part: packed.part,
            tick: source.tick.strict_add(u64::from(packed.tick)),
        })
    }

    #[must_use]
    pub fn kept_bytes(&self) -> usize {
        size_of_val(self.0.as_slice())
    }
}

impl Source {
    /// A source that names about as many readings before `name` as after it, since files come in no
    /// order.
    fn around(name: &ReadingName) -> Self {
        const BEFORE: u64 = 1 << 31;
        Self {
            run: name.run,
            second: name.wall_second.saturating_sub(BEFORE),
            tick: name.tick.saturating_sub(BEFORE),
        }
    }

    /// `name` as it counts from this source, which stands at `place`, none where it cannot.
    fn pack(&self, place: usize, name: &ReadingName) -> Option<PackedName> {
        if self.run != name.run {
            return None;
        }
        let second = name.wall_second.checked_sub(self.second)?;
        let tick = name.tick.checked_sub(self.tick)?;
        Some(PackedName {
            source: u32_from_usize(place),
            part: name.part,
            second: u32::try_from(second).ok()?,
            tick: u32::try_from(tick).ok()?,
        })
    }
}

#[cfg(test)]
#[path = "name_sources_tests.rs"]
mod tests;
