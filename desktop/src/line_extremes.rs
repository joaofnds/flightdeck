use std::ops::Range;

use recording_files::read::{NameSources, PackedName};

use super::LineReach;

/// The highest reading each value of a line stands for, where it names it. A page of a day holds
/// one for each minute of a hundred lines or more, so each is kept in half the size of a
/// `LineReach`.
#[derive(Clone, Debug, Default)]
pub struct LineExtremes {
    reaches: Vec<PackedReach>,
    /// What the names in `reaches` count from.
    names: NameSources,
}

#[derive(Clone, Copy, Debug)]
struct PackedReach {
    high: f64,
    /// The reading that read `high`, or the name of none where the value names no reading.
    peak: PackedName,
}

const _: () = assert!(size_of::<PackedReach>() * 2 <= size_of::<LineReach>());

impl LineExtremes {
    /// What the value at `index` stands for, none where it names no reading or the line has no such
    /// value.
    #[must_use]
    pub fn at(&self, index: usize) -> Option<LineReach> {
        self.reaches.get(index).and_then(|reach| self.read(*reach))
    }

    fn iter(&self) -> impl Iterator<Item = Option<LineReach>> {
        self.reaches.iter().map(|reach| self.read(*reach))
    }

    fn read(&self, reach: PackedReach) -> Option<LineReach> {
        Some(LineReach {
            high: reach.high,
            peak: self.names.name_of(reach.peak)?,
        })
    }

    /// Those of the values at `places` alone, none where none of them names a reading.
    pub(crate) fn cut(&self, places: &Range<usize>) -> Option<Self> {
        let cut = Self {
            reaches: self.reaches[places.clone()].to_vec(),
            names: self.names.clone(),
        };
        cut.names_any().then_some(cut)
    }

    /// Whether any value names the reading it stands for.
    pub(crate) fn names_any(&self) -> bool {
        self.iter().any(|reach| reach.is_some())
    }
}

impl FromIterator<Option<LineReach>> for LineExtremes {
    fn from_iter<Each: IntoIterator<Item = Option<LineReach>>>(reaches: Each) -> Self {
        let mut names = NameSources::default();
        let packed = reaches.into_iter().map(|reach| match reach {
            Some(reach) => PackedReach {
                high: reach.high,
                peak: names.pack(&reach.peak),
            },
            None => PackedReach {
                high: 0.0,
                peak: PackedName::NONE,
            },
        });
        Self {
            reaches: packed.collect(),
            names,
        }
    }
}

impl From<Vec<Option<LineReach>>> for LineExtremes {
    fn from(reaches: Vec<Option<LineReach>>) -> Self {
        reaches.into_iter().collect()
    }
}

/// Two lines reach the same where their values stand for the same readings, whatever the names are
/// counted from.
impl PartialEq for LineExtremes {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

#[cfg(test)]
#[path = "line_extremes_tests.rs"]
mod tests;
