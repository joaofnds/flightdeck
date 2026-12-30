//! Owners over longer spans, those of one file or of several of one hour together.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::highs::Origin;
use super::{FileOwners, FileReadings, OwnersTotal, packed};
use crate::ReadError;
use crate::convert::u32_from_usize;
use crate::level::Level;
use crate::minute::SpanTotals;
use crate::summary::AppSummary;

impl FileOwners {
    /// Adds up what `owners` hold of each ranking, from files of one hour, over the spans of
    /// `level`, and what was lost to each in one of those spans, and packs both as a read keeps
    /// them.
    pub(in super::super) fn together(
        owners: &mut Vec<Arc<Self>>,
        level: Level,
    ) -> Result<(), ReadError> {
        let mut rankings: Vec<Vec<Arc<Self>>> = Vec::new();
        let mut together = Vec::new();
        for file in std::mem::take(owners) {
            if file.lost().is_some() {
                together.push(file);
                continue;
            }
            let ranking = file.ranking();
            match rankings.iter_mut().find(|files| files[0].holds(ranking)) {
                Some(files) => files.push(file),
                None => rankings.push(vec![file]),
            }
        }
        for files in rankings {
            let files: Vec<&Self> = files.iter().map(Arc::as_ref).collect();
            let merged = Self::over(&files, level)?;
            let named = together.iter().rfind(|owners| owners.has_shared_keys());
            let packed = merged.packed(None, named.map(Arc::as_ref))?;
            together.push(Arc::new(packed.unwrap_or(merged)));
        }
        let width = level.span_seconds();
        Self::fold_losses(&mut together, |second, _| {
            Some(second.strict_sub(second.strict_rem(width)))
        })?;
        *owners = together;
        Ok(())
    }

    /// These owners of an hour file over the spans of `level`, none for a loss, which names no
    /// owner and keeps its place in the hour.
    pub(in super::super) fn reduced_hour(&self, level: Level) -> Result<Option<Self>, ReadError> {
        match self.readings {
            FileReadings::Loss { .. } => Ok(None),
            FileReadings::Seconds { .. } => unreachable!("an hour file keeps no ticks"),
            FileReadings::Packed(_) | FileReadings::Spans { .. } => {
                Self::over(&[self], level).map(Some)
            }
        }
    }

    /// The owners of `files`, all of one ranking, over the spans of `level`, each holding whole
    /// points of theirs.
    pub(super) fn over(files: &[&Self], level: Level) -> Result<Self, ReadError> {
        let width = level.span_seconds();
        let start = |second: u64| second.strict_sub(second.strict_rem(width));
        let ranking = files[0].ranking();
        let kind = ranking.kind();
        let origin = Origin::over(files.iter().filter_map(|file| file.origin.as_ref()));
        let mut keys: Vec<&packed::Key> = files.iter().flat_map(|file| file.keys.iter()).collect();
        keys.sort_unstable();
        keys.dedup();

        let mut totals = BTreeMap::<u64, SpanTotals>::new();
        // These may have let go of the rows of the owners the question leaves out.
        let mut owners_totals = BTreeMap::<u64, OwnersTotal>::new();
        let mut readings = Vec::<(u32, u64, AppSummary)>::new();
        for file in files {
            assert!(file.holds(ranking));
            // Owners added up from rows name no reading across files, so none of these does.
            assert_eq!(file.origin.is_some(), origin.is_some());
            for point in &file.points {
                let second = start(point.second);
                totals.entry(second).or_default().add(point.totals)?;
                let owners_total = owners_totals.entry(second).or_default();
                owners_total.merge(&point.owners_total)?;
            }
            for (owner, key) in file.keys.iter().enumerate() {
                let Ok(place) = keys.binary_search(&key) else {
                    unreachable!("the keys are those of every file");
                };
                let place = u32_from_usize(place);
                let mut last = None;
                file.owner_readings(owner, 0..file.points.len(), None, |index, summary| {
                    let second = start(file.points[index].second);
                    let summary = match (&file.origin, &origin) {
                        (Some(from), Some(to)) => {
                            summary.high_named(|name| to.name_in(&from.name_of(name)?))
                        }
                        _ => *summary,
                    };
                    if last == Some(second)
                        && let Some((.., held)) = readings.last_mut()
                    {
                        return held.merge(kind, &summary);
                    }
                    last = Some(second);
                    readings.push((place, second, summary));
                    Ok(())
                })?;
            }
        }

        let keys = keys.into_iter().cloned().collect();
        let mut over = Self::spans(ranking, keys, totals, readings)?;
        for point in &mut over.points {
            point.owners_total = owners_totals[&point.second];
        }
        over.origin = origin;
        Ok(over)
    }
}
