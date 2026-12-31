//! A day can have only its minute files, and an hour file holds every App's
//! minutes. Keep each checked App summary in the recording's integer encoding,
//! together with the member counts used by the reader. This buffer lives only
//! in memory. An owner's offsets let a plot read its own rows without decoding
//! every other App again.
use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

use super::{FileOwners, FilePoint, FileReadings, OwnersTotal, Question, Whole};
use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32, usize_from_u64};
use crate::minute::SpanTotals;
use crate::read::open_cache::allocated;
use crate::summary::{APP_SUMMARY_VALUES_MAX, AppSummary, app_summary_decode, app_summary_encode};
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer};
use crate::{ReadError, Refusal};

pub(super) type Key = (KeyKind, Vec<u8>);

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(super) enum Keys {
    Owned(Vec<Key>),
    Shared(Vec<Arc<Key>>),
}

impl Keys {
    pub(super) fn shared(keys: Vec<Key>) -> Self {
        Self::Shared(keys.into_iter().map(Arc::new).collect())
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Owned(keys) => keys.len(),
            Self::Shared(keys) => keys.len(),
        }
    }

    pub(super) fn iter(&self) -> impl ExactSizeIterator<Item = &Key> {
        (0..self.len()).map(|index| match self {
            Self::Owned(keys) => &keys[index],
            Self::Shared(keys) => keys[index].as_ref(),
        })
    }

    /// The names other files can share, none where these are not shared yet.
    fn shared_names(&self) -> SharedNames<'_> {
        SharedNames(match self {
            Self::Owned(_) => &[],
            Self::Shared(keys) => keys,
        })
    }

    fn share(&self, previous: Option<&Self>) -> Self {
        let mut held = previous.map_or(SharedNames(&[]), Self::shared_names);
        Self::Shared(match self {
            Self::Owned(keys) => (keys.iter())
                .map(|key| {
                    held.find(key)
                        .map_or_else(|| Arc::new(key.clone()), Arc::clone)
                })
                .collect(),
            Self::Shared(keys) => (keys.iter())
                .map(|key| Arc::clone(held.find(key).unwrap_or(key)))
                .collect(),
        })
    }

    /// A cached minute can now follow a different file. Reuse its rows and
    /// replace just those names for which the new neighbor already paid.
    fn shared_again(&self, previous: &Self) -> Option<Self> {
        let Self::Shared(keys) = self else {
            return None;
        };
        let mut held = previous.shared_names();
        let mut changed = None;
        for (index, key) in keys.iter().enumerate() {
            if let Some(last) = held.find(key)
                && !Arc::ptr_eq(last, key)
            {
                changed.get_or_insert_with(|| keys.clone())[index] = Arc::clone(last);
            }
        }
        changed.map(Self::Shared)
    }

    pub(super) fn kept_after(&self, previous: Option<&Self>) -> usize {
        match self {
            Self::Owned(keys) => {
                allocated(keys).strict_add(keys.iter().map(|(_, key)| key.capacity()).sum())
            }
            Self::Shared(keys) => {
                let mut held = previous.map_or(SharedNames(&[]), Self::shared_names);
                let mut bytes = allocated(keys);
                for key in keys {
                    let last = held.find(key);
                    if !last.is_some_and(|last| Arc::ptr_eq(last, key)) {
                        // Each shared key has strong and weak reference counts.
                        let block = size_of::<Key>().strict_add(size_of::<[usize; 2]>());
                        bytes = bytes.strict_add(block).strict_add(key.1.capacity());
                    }
                }
                bytes
            }
        }
    }
}

/// The names of a file from the one last found, in their order, by kind and bytes.
struct SharedNames<'a>(&'a [Arc<Key>]);

impl<'a> SharedNames<'a> {
    /// The name that equals `key`, which sorts after the last one asked for. Neighboring files name
    /// nearly the same owners from the same allocations, so few names have their bytes compared.
    fn find(&mut self, key: &Key) -> Option<&'a Arc<Key>> {
        while let [name, later @ ..] = self.0 {
            let order = if std::ptr::eq(name.as_ref(), key) {
                Ordering::Equal
            } else {
                name.as_ref().cmp(key)
            };
            if order == Ordering::Greater {
                return None;
            }
            self.0 = later;
            if order == Ordering::Equal {
                return Some(name);
            }
        }
        None
    }
}

impl FileOwners {
    pub(in super::super) fn has_shared_keys(&self) -> bool {
        matches!(&self.keys, Keys::Shared(keys) if !keys.is_empty())
    }

    /// Takes the names `previous` holds too from it. A minute's measures rank nearly the same
    /// Apps, and half an hour of a busy Mac held 160,000 names of a few hundred of them.
    pub(in super::super) fn share_keys(&mut self, previous: Option<&Self>) {
        self.keys = self.keys.share(previous.map(|file| &file.keys));
    }

    pub(in super::super) fn share_cached(file: &mut Arc<Self>, previous: &Self) {
        let Some(keys) = file.keys.shared_again(&previous.keys) else {
            return;
        };
        if let Some(unique) = Arc::get_mut(file) {
            unique.keys = keys;
            return;
        }
        // A displayed chart can still own the old entry during a range change. Seconds a read
        // kept in place of spans are few, and keep the names they have.
        let FileReadings::Packed(rows) = &file.readings else {
            return;
        };
        *file = Arc::new(Self {
            question: Arc::clone(&file.question),
            measure: file.measure,
            keys,
            points: file.points.clone(),
            starts: file.starts.clone(),
            readings: FileReadings::Packed(Rows(rows.0.clone())),
            whole: Whole::none(),
            run_part: None,
            origin: file.origin.clone(),
        });
    }

    /// The owners `question` keeps apart whose rows these let go of.
    pub(in super::super) fn lacking<'a>(
        &'a self,
        question: &'a Arc<Question>,
    ) -> impl Iterator<Item = &'a Key> {
        let alike = self.answers(question) || self.question.keeps_alike(question);
        let keys = self.keys.iter().filter(move |_| !alike);
        keys.filter(move |key| self.question.leaves_out(key) && !question.leaves_out(key))
    }

    /// The rows of owner `key` that `lacking`, of the same spans of the same files, let go of, none
    /// where these are not its alone.
    fn rows_alone(&self, key: &Key, lacking: &Self) -> Option<&[u8]> {
        let FileReadings::Packed(rows) = &self.readings else {
            return None;
        };
        if self.measure != lacking.measure || self.question.app() != Some(key) {
            return None;
        }

        // A row names its points by their places.
        assert_eq!(self.points.len(), lacking.points.len());
        Some(&rows.0)
    }

    /// These as their file answers `question`, which asks what theirs does but for whom it keeps
    /// apart. The rows these let go of come from `joining`, which are of the same spans of that
    /// file, or of the files these add up. None where they lack those of one it keeps apart.
    pub(in super::super) fn renamed(
        &self,
        question: &Arc<Question>,
        joining: &[Arc<Self>],
    ) -> Option<Self> {
        let (starts, readings) = match &self.readings {
            FileReadings::Packed(rows) => {
                let mut bytes = Vec::with_capacity(rows.0.len());
                let mut starts = Vec::with_capacity(self.starts.len());
                for (key, bounds) in self.keys.iter().zip(self.starts.windows(2)) {
                    starts.push(u32_from_usize(bytes.len()));
                    if question.leaves_out(key) {
                        continue;
                    }
                    let own = if self.question.leaves_out(key) {
                        joining
                            .iter()
                            .find_map(|joins| joins.rows_alone(key, self))?
                    } else {
                        &rows.0[usize_from_u32(bounds[0])..usize_from_u32(bounds[1])]
                    };
                    bytes.extend_from_slice(own);
                }
                starts.push(u32_from_usize(bytes.len()));
                (starts, FileReadings::Packed(Rows::new(bytes)))
            }
            &FileReadings::Loss {
                second,
                tick,
                losses,
            } => {
                let loss = FileReadings::Loss {
                    second,
                    tick,
                    losses,
                };
                (self.starts.clone(), loss)
            }
            FileReadings::Seconds { .. } | FileReadings::Spans { .. } => return None,
        };
        Some(Self {
            question: Arc::clone(question),
            measure: self.measure,
            keys: self.keys.clone(),
            points: self.points.clone(),
            starts,
            readings,
            whole: Whole::none(),
            run_part: self.run_part,
            origin: self.origin.clone(),
        })
    }

    /// Makes one loss of those each measure has in one span. `span_of` gives the start of the span
    /// a loss of a second and its tick folds into, or none for a loss that keeps its own place.
    pub(in super::super) fn fold_losses(
        owners: &mut Vec<Arc<Self>>,
        span_of: impl Fn(u64, Option<u64>) -> Option<u64>,
    ) -> Result<(), Refusal> {
        let folds = |owner: &Self| match &owner.readings {
            FileReadings::Loss {
                second,
                tick,
                losses,
            } => span_of(*second, *tick).map(|start| (start, *losses)),
            _ => None,
        };
        let mut folded: Vec<Self> = Vec::new();
        for owner in &*owners {
            let Some((start, lost)) = folds(owner) else {
                continue;
            };
            let ranking = owner.ranking();
            let of_span = folded.iter_mut().find_map(|loss| match &mut loss.readings {
                FileReadings::Loss { second, losses, .. }
                    if *second == start
                        && loss.measure == ranking.measure
                        && loss.question == *ranking.question =>
                {
                    Some(losses)
                }
                _ => None,
            });
            match of_span {
                Some(losses) => losses.merge(&lost)?,
                None => folded.push(Self::loss(ranking, start, None, &lost)),
            }
        }
        if !folded.is_empty() {
            owners.retain(|owner| folds(owner).is_none());
            owners.extend(folded.into_iter().map(Arc::new));
            owners.shrink_to_fit();
        }
        Ok(())
    }

    /// Keep a full minute as one point at `start`, or the points of a file as they
    /// are when the chart needs them. A cached set of finer points can be folded later.
    pub(in super::super) fn packed(
        &self,
        start: Option<u64>,
        previous: Option<&Self>,
    ) -> Result<Option<Self>, ReadError> {
        let fine = matches!(self.readings, FileReadings::Spans { .. });
        let cached = matches!(self.readings, FileReadings::Packed(_));
        // A minute read as one point has nothing to fold.
        let folds = start.is_some_and(|start| self.points.iter().any(|at| at.second != start));
        if self.points.is_empty() || !(fine || cached && folds) {
            return Ok(None);
        }

        let mut bytes = Vec::new();
        let mut starts = Vec::with_capacity(self.keys.len().strict_add(1));
        for (owner, key) in self.keys.iter().enumerate() {
            starts.push(u32_from_usize(bytes.len()));
            if self.question.leaves_out(key) {
                // The points' totals count its rows.
                continue;
            }
            if start.is_some() {
                if let Some(summary) = self.owner_total(owner)? {
                    write(&mut bytes, 0, &summary)?;
                }
            } else {
                self.owner_readings(owner, 0..self.points.len(), None, |point, summary| {
                    write(&mut bytes, point, summary)
                })?;
            }
        }
        starts.push(u32_from_usize(bytes.len()));
        let points = match start {
            Some(second) => vec![self.minute_point(second)?],
            None => self.points.clone(),
        };
        Ok(Some(Self {
            question: Arc::clone(&self.question),
            measure: self.measure,
            keys: self.keys.share(previous.map(|file| &file.keys)),
            points,
            starts,
            readings: FileReadings::Packed(Rows(bytes.into_boxed_slice())),
            whole: Whole::none(),
            run_part: None,
            origin: self.origin.clone(),
        }))
    }

    fn owner_total(&self, owner: usize) -> Result<Option<AppSummary>, ReadError> {
        if !self.whole.is_none() {
            return Ok(self.whole.get(owner)?);
        }

        let mut total = None;
        self.owner_readings(owner, 0..self.points.len(), None, |_, summary| {
            total
                .get_or_insert_with(AppSummary::default)
                .merge(self.ranking().kind(), summary)
        })?;
        Ok(total)
    }

    fn minute_point(&self, second: u64) -> Result<FilePoint, Refusal> {
        let mut totals = SpanTotals::default();
        let mut owners_total = OwnersTotal::default();
        for point in &self.points {
            totals.add(point.totals)?;
            owners_total.merge(&point.owners_total)?;
        }
        Ok(FilePoint {
            second,
            totals,
            owners_total,
        })
    }
}

/// The most bytes a row takes after the byte that gives its length: its point, its summary and the
/// four counts of its evidence.
const ROW_BYTES_MAX: usize = (1 + APP_SUMMARY_VALUES_MAX + 4) * VARINT_BYTES_MAX;
const _: () = assert!(ROW_BYTES_MAX <= 0xFF);

pub(super) fn write(
    bytes: &mut Vec<u8>,
    point: usize,
    summary: &AppSummary,
) -> Result<(), Refusal> {
    // The low bit of the point index says whether the three loss counts
    // follow the measured count. Most rows need only that first count.
    let mut buffer = [0; ROW_BYTES_MAX];
    let mut row = Writer::new(&mut buffer);
    let losses = summary.evidence.incomplete();
    row.unsigned(
        u64_from_usize(point)
            .strict_mul(2)
            .strict_add(u64::from(losses)),
    )?;
    app_summary_encode(summary, &mut row)?;
    row.unsigned(summary.evidence.measured)?;
    if losses {
        row.unsigned(summary.evidence.missing)?;
        row.unsigned(summary.evidence.refused)?;
        row.unsigned(summary.evidence.dropped)?;
    }
    let end = row.length();
    bytes.push(u8::try_from(end).unwrap_or_else(|_| unreachable!("a row's length fits a byte")));
    bytes.extend_from_slice(&buffer[..end]);
    Ok(())
}

#[derive(Clone)]
pub(super) struct Rows(Box<[u8]>);

impl Rows {
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes.into_boxed_slice())
    }

    pub(super) fn kept_bytes(&self) -> usize {
        self.0.len()
    }

    /// Gives `each` the summaries of `bytes`, one owner's, whose points are among `taken`. A
    /// pointer that moves along a chart takes one point of each owner at every move, so a row's
    /// length passes over it unread, and as an owner's points ascend, none past `taken` is reached.
    pub(super) fn read(
        &self,
        bytes: Range<usize>,
        taken: Range<usize>,
        mut each: impl FnMut(usize, &AppSummary) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let mut rows = Cursor::new(&self.0[bytes]);
        while !rows.is_empty() {
            let length = usize::from(rows.byte()?);
            let mut cursor = Cursor::new(rows.take(length)?);
            let tag = cursor.unsigned()?;
            let point = usize_from_u64(tag >> 1);
            if point >= taken.end {
                return Ok(());
            }
            if point < taken.start {
                continue;
            }

            let (mut summary, _) = app_summary_decode(&mut cursor)?;
            summary.evidence.measured = cursor.unsigned()?;
            if tag & 1 != 0 {
                summary.evidence.missing = cursor.unsigned()?;
                summary.evidence.refused = cursor.unsigned()?;
                summary.evidence.dropped = cursor.unsigned()?;
            }
            each(point, &summary)?;
        }
        Ok(())
    }
}
