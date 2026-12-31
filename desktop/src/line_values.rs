use std::ops::{Deref, DerefMut, Range};
use std::sync::Arc;

use serde::Deserialize;

/// The values of a line, which its copies and its cuts share until one of them changes its own. A
/// plot draws past both ends of its chart's range, and the chart over the range alone is cut from
/// what the plot draws, so each would otherwise hold nearly every value again.
#[derive(Clone, Debug, Default, Deserialize)]
#[cfg_attr(test, derive(serde::Serialize))]
#[serde(from = "Vec<Option<f32>>")]
#[cfg_attr(test, serde(into = "Vec<Option<f32>>"))]
pub struct LineValues {
    values: Arc<Vec<Option<f32>>>,
    /// Those of `values` that the line draws.
    places: Range<usize>,
}

impl LineValues {
    /// The values at `places` alone.
    pub(crate) fn cut(&self, places: &Range<usize>) -> Self {
        assert!(places.start <= places.end);
        assert!(places.end <= self.places.len());
        let start = self.places.start;
        Self {
            values: Arc::clone(&self.values),
            places: start + places.start..start + places.end,
        }
    }
}

impl From<Vec<Option<f32>>> for LineValues {
    fn from(values: Vec<Option<f32>>) -> Self {
        Self {
            places: 0..values.len(),
            values: Arc::new(values),
        }
    }
}

impl From<LineValues> for Vec<Option<f32>> {
    fn from(values: LineValues) -> Self {
        values.to_vec()
    }
}

impl FromIterator<Option<f32>> for LineValues {
    fn from_iter<Each: IntoIterator<Item = Option<f32>>>(values: Each) -> Self {
        Self::from(values.into_iter().collect::<Vec<_>>())
    }
}

impl Deref for LineValues {
    type Target = [Option<f32>];

    fn deref(&self) -> &Self::Target {
        &self.values[self.places.clone()]
    }
}

impl DerefMut for LineValues {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut Arc::make_mut(&mut self.values)[self.places.clone()]
    }
}

impl<'values> IntoIterator for &'values LineValues {
    type Item = &'values Option<f32>;
    type IntoIter = std::slice::Iter<'values, Option<f32>>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Two lines draw the same where the values they draw are the same, whatever they were cut from.
impl PartialEq for LineValues {
    fn eq(&self, other: &Self) -> bool {
        self[..] == other[..]
    }
}

#[cfg(test)]
impl<const COUNT: usize> PartialEq<[Option<f32>; COUNT]> for LineValues {
    fn eq(&self, other: &[Option<f32>; COUNT]) -> bool {
        self[..] == other[..]
    }
}

#[cfg(test)]
#[path = "line_values_tests.rs"]
mod tests;
