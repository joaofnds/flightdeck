//! The column of a whole-Mac line of a period (docs/recording-format.md, A line's row): for each of
//! its instances, over each span of a level, how many seconds read it, their mean, and the highest
//! with its place among the span's ticks.
use super::ticks::Ticks;
use super::{LINE_CHUNK_INSTANCES, owners::ROW_SPANS_MAX};
use crate::Refusal;
use crate::bounds::COLUMN_BYTES_MAX;
use crate::convert::{f64_from_u64, u64_from_usize};
use crate::level::Level;
use crate::lines::LineCode;
use crate::minute::SpanTotals;
use crate::sparse::{sparse_read, sparse_write};
use crate::steps::{line_kept, line_value_kept};
use crate::summary::{High, LineSummary};
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer, zigzag, zigzag_decode};

#[cfg(test)]
mod tests;

/// The bytes a mean, and a highest, take.
const VALUE_BYTES: usize = 4;
/// The most bytes a span takes: its count and its place, each with the zeros before it, its mean
/// and its highest. A row adds its instance and the counts of its counts and places.
const CELL_BYTES_MAX: usize = 2 * (2 + VARINT_BYTES_MAX) + 2 * VALUE_BYTES;
const ROW_BYTES_MAX: usize = VARINT_BYTES_MAX + 2 * 2;
const _: () = assert!(
    LINE_CHUNK_INSTANCES * (ROW_SPANS_MAX * CELL_BYTES_MAX + ROW_BYTES_MAX) <= COLUMN_BYTES_MAX
);

/// What the rows of a line's column share.
#[derive(Clone, Copy)]
pub(super) struct LineShape<'file> {
    pub level: Level,
    pub totals: &'file [SpanTotals],
    pub ticks: &'file Ticks,
}

/// Writes the row of instance `instance`, whose spans are `spans`, through `codes`, which has room
/// for a code of each span. Refuses a highest of no tick of the period, which only an input a hand
/// or a fault made holds.
pub(super) fn line_write(
    instance: u32,
    spans: &[LineSummary],
    shape: LineShape<'_>,
    codes: &mut Vec<u64>,
    values: &mut Writer<'_>,
) -> Result<(), Refusal> {
    assert_eq!(spans.len(), shape.totals.len());
    values.unsigned(u64::from(instance))?;
    let mut last = 0_u64;
    codes.clear();
    for span in spans {
        codes.push(zigzag(span.count.wrapping_sub(last).cast_signed()));
        last = span.count;
    }
    sparse_write(codes, values)?;
    for mean in spans.iter().filter_map(LineSummary::mean) {
        values.bytes(&line_kept(mean).to_le_bytes())?;
    }
    for high in spans.iter().filter_map(|span| span.high) {
        values.bytes(&line_kept(high.value).to_le_bytes())?;
    }
    codes.clear();
    for (span, summary) in spans.iter().enumerate() {
        assert_eq!(summary.count > 0, summary.high.is_some());
        if let Some(high) = summary.high {
            let place = shape.ticks.place(shape.level, span, high.name);
            codes.push(u64_from_usize(place.ok_or(Refusal)?));
        }
    }
    sparse_write(codes, values)
}

/// The codes of one row as they are read.
pub(super) struct LineCodes {
    counts: Vec<u64>,
    places: Vec<u64>,
}

impl LineCodes {
    pub(super) fn new() -> Self {
        Self {
            counts: Vec::with_capacity(ROW_SPANS_MAX),
            places: Vec::with_capacity(ROW_SPANS_MAX),
        }
    }

    /// Reads the row of an instance of `line` past `last`, the instance of the row before it, and
    /// hands `each` the instance and its summary over each span.
    pub(super) fn read(
        &mut self,
        cursor: &mut Cursor<'_>,
        (line, last): (LineCode, &mut Option<u32>),
        shape: LineShape<'_>,
        each: &mut impl FnMut(u32, usize, &LineSummary),
    ) -> Result<(), Refusal> {
        let instance = cursor.unsigned_u32()?;
        if last.is_some_and(|last| instance <= last) || !line.has(instance) {
            return Err(Refusal);
        }
        *last = Some(instance);
        self.counts.resize(shape.totals.len(), 0);
        sparse_read(cursor, &mut self.counts)?;
        let mut count = 0_u64;
        let mut read = 0_usize;
        for (kept, totals) in self.counts.iter_mut().zip(shape.totals) {
            count = count.wrapping_add(zigzag_decode(*kept).cast_unsigned());
            if count > totals.seconds {
                return Err(Refusal);
            }
            *kept = count;
            read = read.strict_add(usize::from(count > 0));
        }
        let (means, _) = cursor.take(read.strict_mul(VALUE_BYTES))?.as_chunks();
        let (highs, _) = cursor.take(read.strict_mul(VALUE_BYTES))?.as_chunks();
        self.places.resize(read, 0);
        sparse_read(cursor, &mut self.places)?;
        let mut values = means.iter().zip(highs).zip(&self.places);
        for (span, &count) in self.counts.iter().enumerate() {
            let mut summary = LineSummary::default();
            if count > 0 {
                let ((mean, high), &place) = values.next().ok_or(Refusal)?;
                let place = usize::try_from(place).map_err(|_| Refusal)?;
                let tick = shape.ticks.at(shape.level, span, place).ok_or(Refusal)?;
                let mean = line_value_kept(u32::from_le_bytes(*mean));
                let high = line_value_kept(u32::from_le_bytes(*high));
                if !mean.is_finite() || !high.is_finite() {
                    return Err(Refusal);
                }
                summary = LineSummary {
                    count,
                    sum: (mean * f64_from_u64(count)).clamp(f64::MIN, f64::MAX),
                    high: Some(High {
                        value: high,
                        name: tick.name,
                    }),
                };
            }
            each(instance, span, &summary);
        }
        Ok(())
    }
}
