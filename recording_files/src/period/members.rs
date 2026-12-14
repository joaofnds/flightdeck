//! An optional column following each set of owner frames. One count with
//! three flags costs one byte for a typical span of a small, fully measured App.
use super::{Detail, Part, PeriodFile, Rank, ids};
use crate::bounds::{
    COLUMN_BYTES_MAX, DAY_INPUTS_MAX, HOUR_INPUTS_MAX, OWNERS_MAX, PROCESS_ROWS_MAX,
};
use crate::column::FORM_NAMES;
use crate::level::Level;
use crate::read::Evidence;
use crate::summary::AppSummary;
use crate::varint::{Cursor, Writer};
use crate::{ReadAt, ReadError, Refusal};

const _: () = assert!(PROCESS_ROWS_MAX == 131_072);
const MEMBERS_MAX: u64 = 131_072 * HOUR_INPUTS_MAX * DAY_INPUTS_MAX;
const _: () = assert!(MEMBERS_MAX < 1 << 30);
/// Up to five bytes per count, even with three flags in the low bits.
pub(super) const BYTES_MAX: usize = 4 * 5;
const _: () = assert!(BYTES_MAX * OWNERS_MAX * 360 <= COLUMN_BYTES_MAX);

pub(super) fn append(bytes: &mut Vec<u8>, counts: &Evidence) -> Result<(), Refusal> {
    let mut buffer = [0; BYTES_MAX];
    let mut writer = Writer::new(&mut buffer);
    let first = (counts.measured << 3)
        | (u64::from(counts.missing > 0) << 2)
        | (u64::from(counts.refused > 0) << 1)
        | u64::from(counts.dropped > 0);
    writer.unsigned(first)?;
    for loss in [counts.missing, counts.refused, counts.dropped] {
        if loss > 0 {
            writer.unsigned(loss)?;
        }
    }
    let written = writer.length();
    bytes.extend_from_slice(&buffer[..written]);
    Ok(())
}

pub(super) fn decode(cursor: &mut Cursor<'_>) -> Result<Evidence, Refusal> {
    let first = cursor.unsigned()?;
    let mut read = |flag| {
        if first & flag == 0 {
            Ok(0)
        } else {
            cursor.unsigned()
        }
    };
    let counts = Evidence {
        measured: first >> 3,
        missing: read(4)?,
        refused: read(2)?,
        dropped: read(1)?,
    };
    let total = counts
        .measured
        .checked_add(counts.missing)
        .and_then(|total| total.checked_add(counts.refused))
        .and_then(|total| total.checked_add(counts.dropped))
        .ok_or(Refusal)?;
    if total > MEMBERS_MAX {
        return Err(Refusal);
    }
    Ok(counts)
}

impl PeriodFile {
    pub(super) fn members_read(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        level: Level,
        (measure, groups): (usize, bool),
    ) -> Result<bool, ReadError> {
        let id = ids::owner(level, groups, measure, Part::Evidence);
        if self.columns.entry(id).is_none() {
            return Ok(false);
        }
        let count = self
            .owners_kept(groups)
            .strict_mul(self.period.spans(level));
        let (entry, _) = self.column(source, id)?;
        if entry.form != FORM_NAMES || usize::try_from(entry.value_count) != Ok(count) {
            return Err(ReadError::Refused);
        }
        Ok(true)
    }
}

pub(super) fn read_row(
    ranks: &[Rank],
    details: &[Detail],
    counts: &mut Option<Cursor<'_>>,
    mut each: impl FnMut(usize, &AppSummary),
) -> Result<(), Refusal> {
    for (span, (rank, detail)) in ranks.iter().zip(details).enumerate() {
        let evidence = counts.as_mut().map(decode).transpose()?.unwrap_or_default();
        if detail.present {
            let summary = AppSummary {
                evidence,
                sum: rank.sum,
                withheld: rank.withheld,
                partial: detail.partial,
                high: detail.high,
            };
            if counts.is_some() {
                summary.check_evidence()?;
            }
            each(span, &summary);
        } else if *rank != Rank::default() || evidence != Evidence::default() {
            return Err(Refusal);
        }
    }
    Ok(())
}
