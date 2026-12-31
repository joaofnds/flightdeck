//! The owners of an hour or day file, packed in the one pass that decodes them. The file hands an
//! owner's spans oldest first and one owner after another, so a row is checked, folded into the
//! span a chart draws and packed as it arrives, and a read never holds the file's rows unpacked. A
//! busy Mac's hour of ten-second rows takes over a hundred megabytes that way.
use std::fs::File;
use std::ops::Range;
use std::sync::Arc;

use super::packed::{self, Keys, Rows};
use super::programs::Programs;
use super::{
    AskedRows, FileOwners, FilePoint, FileReadings, Owners, OwnersTotal, Ranking, Whole,
    check_span, owners_asked, read_apps_span_start,
};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::period::PeriodFile;
use crate::summary::{AppSummary, Name};
use crate::{ReadError, Refusal};

#[cfg(test)]
mod tests;

/// The owners `asked`, which `ranking` ranks, of the hour or day file `file`, which `reader` last
/// read, a point for each span of `drawn` that holds a second, from the file's spans of `level`,
/// which are as long or shorter. Keeps no owner's reading in a point outside `kept`. Refuses a row
/// whose peak `named` finds in no reading, and what `FileOwners::spans` refuses.
pub(in super::super) fn read_apps_spans_period(
    reader: &mut PeriodFile,
    file: &File,
    (level, drawn, kept): (Level, Level, &Range<u64>),
    (ranking, asked): (Ranking<'_>, Owners<'_>),
    named: impl Fn(Name) -> bool,
) -> Result<FileOwners, ReadError> {
    let apps = reader.apps(file)?;
    let AskedRows { keys, rows } = owners_asked(apps, asked, |_| reader.groups(file))?;
    let period = reader.period();
    let start = reader.header().start.strict_mul(period.seconds());
    let totals = reader.header().totals(period, level).to_vec();
    let groups = matches!(asked, Owners::GroupsOf(_));

    let left_out = keys.iter().map(|key| ranking.question.leaves_out(key));
    let kind = ranking.kind();
    let mut packing = Packing::new(
        kind,
        (start, level, &totals),
        (drawn, kept),
        left_out.collect(),
    )?;
    let mut packed = Ok(());
    reader.owner_summaries_rows(
        file,
        level,
        (ranking.measure, groups),
        rows.clone(),
        |owner, span, summary| {
            if packed.is_ok() {
                packed = packing.add(owner.strict_sub(rows.start), span, summary, &named);
            }
        },
    )?;
    packed?;
    packing.finish(ranking, Keys::Owned(keys))
}

/// The programs `programs` of the file under `ranking`, as `read_apps_spans_period` reads the
/// owners of another kind.
pub(in super::super) fn read_programs_spans_period(
    reader: &mut PeriodFile,
    file: &File,
    (level, drawn): (Level, Level),
    (ranking, programs): (Ranking<'_>, &Programs),
    named: impl Fn(Name) -> bool,
) -> Result<FileOwners, ReadError> {
    let period = reader.period();
    let start = reader.header().start.strict_mul(period.seconds());
    let totals = reader.header().totals(period, level).to_vec();
    let owners = programs.spans(ranking, (start, level, &totals), drawn, named, |each| {
        let (measure, groups) = ((ranking.measure, true), 0..programs.owner_of.len());
        reader.owner_summaries_rows(file, level, measure, groups, each)
    })?;
    Ok(owners.packed(None, None)?.unwrap_or(owners))
}

/// The rows packed so far of a file's owners.
pub(super) struct Packing<'totals> {
    kind: Kind,
    /// The totals of each span of the file.
    totals: &'totals [SpanTotals],
    /// The wall seconds of the points whose rows it keeps. The others count in the points' totals
    /// alone.
    kept: &'totals Range<u64>,
    /// The point each span of the file counts for, none for a span the file holds no second of, as
    /// where a run stopped, which is no point.
    indexes: Vec<Option<u32>>,
    points: Vec<FilePoint>,
    /// Whether the question leaves out each owner, whose rows count in the points' totals alone.
    left_out: Vec<bool>,
    starts: Vec<u32>,
    bytes: Vec<u8>,
    /// The owner and point of the last span added and their summary so far.
    folding: Option<(usize, u32, AppSummary)>,
    /// The summary of the owner being added over the points before that one, which proves that its
    /// sum over the file fits a ranking.
    whole: AppSummary,
}

impl<'totals> Packing<'totals> {
    pub(super) fn new(
        kind: Kind,
        (start, level, totals): (u64, Level, &'totals [SpanTotals]),
        (drawn, kept): (Level, &'totals Range<u64>),
        left_out: Vec<bool>,
    ) -> Result<Self, ReadError> {
        assert!(level <= drawn);
        let width = drawn.span_seconds();
        let mut points: Vec<FilePoint> = Vec::new();
        let mut indexes = Vec::with_capacity(totals.len());
        for (span, &total) in totals.iter().enumerate() {
            if total.seconds == 0 {
                indexes.push(None);
                continue;
            }
            let second = read_apps_span_start(start, level, span);
            let second = second.strict_sub(second.strict_rem(width));
            if points.last().is_none_or(|last| last.second != second) {
                points.push(FilePoint {
                    second,
                    totals: SpanTotals::default(),
                    owners_total: OwnersTotal::default(),
                });
            }
            let index = points.len().strict_sub(1);
            points[index].totals.add(total)?;
            indexes.push(Some(u32_from_usize(index)));
        }
        Ok(Self {
            kind,
            totals,
            kept,
            indexes,
            points,
            // One for each owner and the end of the last, since a read keeps the list.
            starts: Vec::with_capacity(left_out.len().strict_add(1)),
            left_out,
            bytes: Vec::new(),
            folding: None,
            whole: AppSummary::default(),
        })
    }

    /// Adds the summary of owner `owner` over span `span`, which follows every span added.
    pub(super) fn add(
        &mut self,
        owner: usize,
        span: usize,
        summary: &AppSummary,
        named: &impl Fn(Name) -> bool,
    ) -> Result<(), Refusal> {
        if summary.high.is_some_and(|high| !named(high.name)) {
            return Err(Refusal);
        }
        // Only a file a hand or a fault made counts an owner in a span that holds no second.
        let point = self.indexes[span].ok_or(Refusal)?;
        check_span(self.kind, self.totals[span], summary)?;
        if let Some((held, at, folded)) = &mut self.folding
            && (*held, *at) == (owner, point)
        {
            return folded.merge(self.kind, summary);
        }
        self.fold_end()?;
        self.folding = Some((owner, point, *summary));
        Ok(())
    }

    /// Packs the summary being folded, which no span to come adds to.
    fn fold_end(&mut self) -> Result<(), Refusal> {
        let Some((owner, point, summary)) = self.folding.take() else {
            return Ok(());
        };
        if self.starts.len() <= owner {
            self.starts
                .resize(owner.strict_add(1), u32_from_usize(self.bytes.len()));
            self.whole = AppSummary::default();
        }
        self.whole.merge(self.kind, &summary)?;
        let point = usize_from_u32(point);
        self.points[point].owners_total.add(&summary)?;
        if self.left_out[owner] || !self.kept.contains(&self.points[point].second) {
            return Ok(());
        }
        packed::write(&mut self.bytes, point, &summary)
    }

    pub(super) fn finish(
        mut self,
        ranking: Ranking<'_>,
        keys: Keys,
    ) -> Result<FileOwners, ReadError> {
        self.fold_end()?;
        assert_eq!(keys.len(), self.left_out.len());
        self.starts
            .resize(keys.len().strict_add(1), u32_from_usize(self.bytes.len()));
        self.points.shrink_to_fit();
        Ok(FileOwners {
            question: Arc::clone(ranking.question),
            measure: ranking.measure,
            keys,
            points: self.points,
            starts: self.starts,
            readings: FileReadings::Packed(Rows::new(self.bytes)),
            whole: Whole::none(),
            run_part: None,
            origin: None,
        })
    }
}
