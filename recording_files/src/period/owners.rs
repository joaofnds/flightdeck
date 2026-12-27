//! The column of a measure of a period's Apps, or process groups (docs/recording-format.md, An
//! owner's row): for each owner, over each span of a level, what it read, the counts behind that,
//! and its highest. A row holds each of these over every span together, so like values lie side by
//! side, and most of a row is zeros that take no room.
use super::Period;
use super::ticks::{Ticks, elapsed_kept};
use crate::Refusal;
use crate::bounds::{
    COLUMN_BYTES_MAX, DAY_INPUTS_MAX, HOUR_INPUTS_MAX, MEMBER_ROWS_MAX, OWNERS_MAX,
};
use crate::convert::u64_from_usize;
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::read::Evidence;
use crate::sparse::{sparse_read, sparse_write};
use crate::steps::{MEASURE_STEPS, SOME};
use crate::summary::{AppSummary, MEASURES, Named, Reading};
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer, zigzag, zigzag_decode};

#[cfg(test)]
mod tests;

const _: () = assert!(MEMBER_ROWS_MAX == 262_144);
const MEMBERS_MAX: u64 = 262_144 * HOUR_INPUTS_MAX * DAY_INPUTS_MAX;
const _: () = assert!(MEMBERS_MAX < 1 << 32);

/// The most spans a level of a period has, the ten-second spans of an hour.
pub(super) const ROW_SPANS_MAX: usize = 360;
/// The owners' spans one column holds at most: 512 owners at the level of the most spans, and as
/// many more as have as many spans at a level of fewer.
pub(super) const COLUMN_CELLS_MAX: usize = 512 * ROW_SPANS_MAX;

/// What a row keeps over every span: the members measured, missing, refused and dropped, those of
/// them that made no value partial, and the time withheld.
const EVERY_SPAN: usize = 6;
/// What it keeps of each span that measured a member: its sum, its highest and that one's place.
const MEASURED: usize = 3;
const PARTS: usize = EVERY_SPAN + MEASURED;
/// The most bytes a part takes of one span, the zeros before it and its value, and of a row, the
/// count of its values.
const CELL_BYTES_MAX: usize = PARTS * (2 + VARINT_BYTES_MAX);
const ROW_BYTES_MAX: usize = PARTS * 2 + 1;
const _: () =
    assert!(COLUMN_CELLS_MAX * CELL_BYTES_MAX + OWNERS_MAX * ROW_BYTES_MAX <= COLUMN_BYTES_MAX);
const _: () = assert!(ROW_SPANS_MAX < 1 << 14);

/// An App's or a process group's summary over one span, and whether any input gave one.
#[derive(Clone, Copy, Default)]
pub(super) struct OwnerSpan {
    pub summary: AppSummary,
    pub present: bool,
}

/// What the rows of a column share: its measure, its level's spans and the period's ticks.
#[derive(Clone, Copy)]
pub(super) struct RowShape<'file> {
    pub period: Period,
    pub level: Level,
    pub measure: usize,
    pub totals: &'file [SpanTotals],
    pub ticks: &'file Ticks,
}

impl RowShape<'_> {
    fn kind(self) -> Kind {
        MEASURES[self.measure].kind
    }

    /// The step the values of a counter are kept to, none for a measure whose values are exact.
    fn step(self) -> Option<u64> {
        let step = MEASURE_STEPS[self.measure];
        (self.kind() == Kind::Counter && step > 1).then(|| step.cast_unsigned())
    }

    /// What a span's mean divides by before the time withheld is taken off.
    fn whole(self, span: usize) -> u64 {
        match self.kind() {
            Kind::Counter => self.totals[span].elapsed_ns,
            Kind::Gauge | Kind::Float => self.totals[span].seconds,
        }
    }
}

/// How a row's values are written: in steps, with a value that is under one apart from both none
/// and one, or as they are, less the zero bits every one of them ends in.
#[derive(Clone, Copy)]
enum Scale {
    Step(u64),
    Bits(u32),
}

impl Scale {
    fn code(self, value: i64) -> Result<u64, Refusal> {
        let value = u64::try_from(value).map_err(|_| Refusal)?;
        Ok(match self {
            Self::Step(_) if value == 0 => 0,
            Self::Step(step) => value.strict_div(step).strict_add(1),
            Self::Bits(bits) => value.strict_shr(bits),
        })
    }

    fn value(self, code: u64) -> Result<i64, Refusal> {
        let value = match self {
            Self::Step(_) if code == 0 => Some(0),
            Self::Step(_) if code == 1 => Some(SOME.cast_unsigned()),
            Self::Step(step) => code.strict_sub(1).checked_mul(step),
            Self::Bits(bits) => code.checked_mul(1_u64.strict_shl(bits)),
        };
        i64::try_from(value.ok_or(Refusal)?).map_err(|_| Refusal)
    }

    /// Whether a counter whose sum over a span has the code `sum` reads differently from second to
    /// second, so its highest is written too. A sum of nothing has none, and one under a step has
    /// one under a step.
    fn varies(self, sum: u64) -> bool {
        match self {
            Self::Step(_) => sum > 1,
            Self::Bits(_) => sum > 0,
        }
    }
}

fn measured_spans(spans: &[OwnerSpan]) -> impl Iterator<Item = (usize, i64, Named)> {
    spans.iter().enumerate().filter_map(|(span, owner)| {
        let high = owner.summary.high?;
        Some((span, owner.summary.sum, high))
    })
}

/// Writes one owner's row using space for one code per span. Refuses negative values,
/// a highest reading outside the period's ticks or a sum too large for a varint.
pub(super) fn row_write(
    spans: &[OwnerSpan],
    shape: RowShape<'_>,
    codes: &mut Vec<u64>,
    values: &mut Writer<'_>,
) -> Result<(), Refusal> {
    assert_eq!(spans.len(), shape.totals.len());
    row_write_counts(spans, shape, codes, values)?;
    let measured = || measured_spans(spans);
    let scale = if let Some(step) = shape.step() {
        Scale::Step(step)
    } else {
        let held = measured().fold(0, |held, (_, sum, high)| held | sum | high.reading.value);
        // The zero bits of nothing are all of them, and any scale writes it.
        let bits = if held == 0 { 0 } else { held.trailing_zeros() };
        values.unsigned(u64::from(bits))?;
        Scale::Bits(bits)
    };
    let mut write = |codes: &mut Vec<u64>| {
        let written = sparse_write(codes, values);
        codes.clear();
        written
    };
    codes.clear();
    match shape.kind() {
        Kind::Counter => {
            for (_, sum, _) in measured() {
                codes.push(scale.code(sum)?);
            }
            write(codes)?;
            for (_, sum, high) in measured() {
                let (sum, highest) = (scale.code(sum)?, scale.code(high.reading.value)?);
                if scale.varies(sum) {
                    codes.push(highest);
                } else if highest != sum {
                    return Err(Refusal);
                }
            }
            write(codes)?;
        }
        Kind::Gauge | Kind::Float => {
            let mut last = 0_u64;
            for (_, _, high) in measured() {
                let highest = scale.code(high.reading.value)?;
                codes.push(zigzag(highest.wrapping_sub(last).cast_signed()));
                last = highest;
            }
            write(codes)?;
            for (span, sum, high) in measured() {
                let most = scale
                    .code(high.reading.value)?
                    .wrapping_mul(shape.totals[span].seconds);
                codes.push(zigzag(most.wrapping_sub(scale.code(sum)?).cast_signed()));
            }
            write(codes)?;
        }
    }
    for (span, _, high) in measured() {
        let place = shape.ticks.place(shape.level, span, high.name);
        let place = place.ok_or(Refusal)?;
        let tick = shape.ticks.at(shape.level, span, place).ok_or(Refusal)?;
        let elapsed_ns = elapsed_kept(high.reading.elapsed);
        if shape.kind() == Kind::Counter && tick.elapsed_ns != Some(elapsed_ns) {
            return Err(Refusal);
        }
        codes.push(u64_from_usize(place));
    }
    write(codes)
}

/// Writes what a row keeps of every span.
fn row_write_counts(
    spans: &[OwnerSpan],
    shape: RowShape<'_>,
    codes: &mut Vec<u64>,
    values: &mut Writer<'_>,
) -> Result<(), Refusal> {
    let mut last = 0_u64;
    codes.clear();
    for owner in spans {
        let measured = owner.summary.evidence.measured;
        codes.push(zigzag(measured.wrapping_sub(last).cast_signed()));
        last = measured;
    }
    sparse_write(codes, values)?;
    let parts: [fn(&AppSummary) -> Option<u64>; 4] = [
        |summary| Some(summary.evidence.missing),
        |summary| Some(summary.evidence.refused),
        |summary| Some(summary.evidence.dropped),
        |summary| losses(&summary.evidence)?.checked_sub(summary.partial),
    ];
    for part in parts {
        codes.clear();
        for owner in spans {
            codes.push(part(&owner.summary).ok_or(Refusal)?);
        }
        sparse_write(codes, values)?;
    }
    codes.clear();
    for (span, owner) in spans.iter().enumerate() {
        let withheld = owner.summary.withheld;
        codes.push(if withheld == 0 {
            0
        } else if withheld == shape.whole(span) {
            1
        } else {
            withheld.checked_add(1).ok_or(Refusal)?
        });
    }
    sparse_write(codes, values)
}

/// The members that gave no value.
fn losses(evidence: &Evidence) -> Option<u64> {
    evidence
        .missing
        .checked_add(evidence.refused)?
        .checked_add(evidence.dropped)
}

/// The codes of one row as they are read.
pub(super) struct RowCodes {
    every: [Vec<u64>; EVERY_SPAN],
    measured: [Vec<u64>; MEASURED],
    scale: Scale,
}

impl RowCodes {
    pub(super) fn new() -> Self {
        Self {
            every: std::array::from_fn(|_| Vec::with_capacity(ROW_SPANS_MAX)),
            measured: std::array::from_fn(|_| Vec::with_capacity(ROW_SPANS_MAX)),
            scale: Scale::Bits(0),
        }
    }

    /// Reads the next row of a column of the shape `shape` from `cursor`.
    pub(super) fn read(
        &mut self,
        cursor: &mut Cursor<'_>,
        shape: RowShape<'_>,
    ) -> Result<(), Refusal> {
        for part in &mut self.every {
            part.resize(shape.totals.len(), 0);
            sparse_read(cursor, part)?;
        }
        let mut last = 0_u64;
        let mut spans = 0_usize;
        for measured in &mut self.every[0] {
            last = last.wrapping_add(zigzag_decode(*measured).cast_unsigned());
            *measured = last;
            spans = spans.strict_add(usize::from(last > 0));
        }
        self.scale = match shape.step() {
            Some(step) => Scale::Step(step),
            None => Scale::Bits(u32::try_from(cursor.index(64)?).map_err(|_| Refusal)?),
        };
        let scale = self.scale;
        let [sums, highs, places] = &mut self.measured;
        sums.resize(spans, 0);
        highs.resize(spans, 0);
        places.resize(spans, 0);
        if shape.kind() == Kind::Counter {
            sparse_read(cursor, sums)?;
            highs.truncate(sums.iter().filter(|&&sum| scale.varies(sum)).count());
            sparse_read(cursor, highs)?;
        } else {
            sparse_read(cursor, highs)?;
            sparse_read(cursor, sums)?;
        }
        sparse_read(cursor, places)
    }

    /// Hands `each` the summary over each span the row holds a member in, none of whose sums
    /// passes the period's bound.
    pub(super) fn summaries(
        &self,
        shape: RowShape<'_>,
        mut each: impl FnMut(usize, &AppSummary),
    ) -> Result<(), Refusal> {
        let [measured, missing, refused, dropped, beside, withheld] = &self.every;
        let mut values = Values {
            codes: &self.measured,
            scale: self.scale,
            next: 0,
            high_next: 0,
            last: 0,
        };
        for span in 0..shape.totals.len() {
            let evidence = Evidence {
                measured: measured[span],
                missing: missing[span],
                refused: refused[span],
                dropped: dropped[span],
            };
            let lost = losses(&evidence).ok_or(Refusal)?;
            if evidence.measured.checked_add(lost).ok_or(Refusal)? > MEMBERS_MAX {
                return Err(Refusal);
            }
            let withheld = match withheld[span] {
                0 => 0,
                1 => shape.whole(span),
                more => more.strict_sub(1),
            };
            let mut summary = AppSummary {
                evidence,
                partial: lost.checked_sub(beside[span]).ok_or(Refusal)?,
                withheld,
                ..AppSummary::default()
            };
            if evidence.measured > 0 {
                let (sum, high) = values.next(shape, span)?;
                summary.sum = sum;
                summary.high = Some(high);
            } else if lost == 0 {
                if withheld > 0 {
                    return Err(Refusal);
                }
                continue;
            }
            summary.check_evidence()?;
            summary.check(shape.period.sum_max())?;
            each(span, &summary);
        }
        Ok(())
    }
}

/// The values of a row's measured spans, in order.
struct Values<'row> {
    codes: &'row [Vec<u64>; MEASURED],
    scale: Scale,
    next: usize,
    high_next: usize,
    last: u64,
}

impl Values<'_> {
    /// The sum and the highest of the next measured span, which is span `span`.
    fn next(&mut self, shape: RowShape<'_>, span: usize) -> Result<(i64, Named), Refusal> {
        let [sums, highs, places] = self.codes;
        let (sum, highest) = if shape.kind() == Kind::Counter {
            let sum = sums[self.next];
            let highest = if self.scale.varies(sum) {
                self.high_next = self.high_next.strict_add(1);
                highs[self.high_next.strict_sub(1)]
            } else {
                sum
            };
            (sum, highest)
        } else {
            let change = zigzag_decode(highs[self.next]).cast_unsigned();
            self.last = self.last.wrapping_add(change);
            let short = zigzag_decode(sums[self.next]).cast_unsigned();
            let most = self.last.wrapping_mul(shape.totals[span].seconds);
            (most.wrapping_sub(short), self.last)
        };
        let place = usize::try_from(places[self.next]).map_err(|_| Refusal)?;
        self.next = self.next.strict_add(1);
        let tick = shape.ticks.at(shape.level, span, place).ok_or(Refusal)?;
        let elapsed = match shape.kind() {
            Kind::Counter => tick.elapsed_ns.ok_or(Refusal)?,
            Kind::Gauge | Kind::Float => 1,
        };
        let high = Named {
            reading: Reading {
                value: self.scale.value(highest)?,
                elapsed,
            },
            name: tick.name,
        };
        Ok((self.scale.value(sum)?, high))
    }
}
