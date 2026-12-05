//! Each App's seconds under the measures a page of its newest sixteen minutes draws
//! (docs/recording-format.md, The minute file): staged a measure of an App at a time in the
//! seal's value staging, then written as one column a measure, each App's seconds together.
use std::io;
use std::ops::Range;

use super::{MinuteRows, Plan, STAGED_VALUES_MAX, second_next, second_of};
use crate::Refusal;
use crate::bounds::{MINUTE_SUM_MAX, SECONDS_MAX};
use crate::column::Segments;
use crate::convert::{u32_from_u64, usize_from_u32};
use crate::minute::{SECOND_MEASURES, member_add};
use crate::open_file::{DecodedProcess, Visit};
use crate::second::Tick;
use crate::summary::{AppSecond, MEASURES};
use crate::varint::{VARINT_BYTES_MAX, Writer};

/// The values the staging keeps of one second of one App under one measure: its known sum,
/// then its known and unknown members as one value.
const SECOND_VALUES: usize = 2;

// Every second of one App fits the staging, so every pass stages one at least.
const _: () = assert!(SECOND_VALUES * SECONDS_MAX <= STAGED_VALUES_MAX);
// An App's seconds fit the two varints of its bitmap.
const _: () = assert!(SECONDS_MAX <= 128);

/// The Apps' seconds a pass staged: those of units `first` to `end`, a unit being one measure of
/// `SECOND_MEASURES` of one App, measure by measure, each as `SECOND_VALUES` values for each of
/// the file's `seconds` seconds, from `at` in the staging.
#[derive(Clone, Copy, Default)]
pub(super) struct AppSecondsStaged {
    first: usize,
    end: usize,
    seconds: usize,
    at: usize,
}

impl AppSecondsStaged {
    fn holds(self, unit: usize) -> bool {
        (self.first..self.end).contains(&unit)
    }

    /// Where `unit`'s values lie in the staging.
    fn values_of(self, unit: usize) -> Range<usize> {
        assert!(self.holds(unit));
        let length = SECOND_VALUES.strict_mul(self.seconds);
        let start = self
            .at
            .strict_add(unit.strict_sub(self.first).strict_mul(length));
        start..start.strict_add(length)
    }

    /// Where the staged seconds end in the staging.
    pub(super) fn end_at(self) -> usize {
        self.at.strict_add(
            self.end
                .strict_sub(self.first)
                .strict_mul(SECOND_VALUES)
                .strict_mul(self.seconds),
        )
    }
}

/// What a column of the Apps' seconds reads its values from: the minute's `rows`, which a pass
/// stages into `values` as `plan` says, its Apps by `process_app`, `apps` of them, over
/// `seconds` seconds.
pub(super) struct AppSecondsStaging<'pass, Rows: MinuteRows> {
    pub(super) rows: &'pass mut Rows,
    pub(super) plan: &'pass mut Plan,
    pub(super) values: &'pass mut Vec<i64>,
    pub(super) process_app: &'pass [u32],
    pub(super) apps: usize,
    pub(super) seconds: usize,
}

impl<Rows: MinuteRows> AppSecondsStaging<'_, Rows> {
    /// The units from `first` a pass stages: every unit left, after what the plan holds, where
    /// they fit there, and otherwise as many as fit the whole staging, which the plan then
    /// gives up.
    fn fitting(&self, first: usize) -> AppSecondsStaged {
        let units = SECOND_MEASURES.len().strict_mul(self.apps);
        let unit_values = SECOND_VALUES.strict_mul(self.seconds);
        let after = self.plan.end_at();
        let left = units.strict_sub(first);
        let (at, room) = if left.strict_mul(unit_values) <= STAGED_VALUES_MAX.strict_sub(after) {
            (after, STAGED_VALUES_MAX.strict_sub(after))
        } else {
            (0, STAGED_VALUES_MAX)
        };
        AppSecondsStaged {
            first,
            // The division floors, so the units staged fit the room.
            end: first.strict_add(left.min(room.strict_div(unit_values))),
            seconds: self.seconds,
            at,
        }
    }

    /// Stages the units from `first` that fit, by a pass of the minute's rows.
    fn stage(&mut self, first: usize) -> io::Result<()> {
        let staged = self.fitting(first);
        assert!(
            staged.end > first,
            "every second of one App fits the staging"
        );
        if staged.at == 0 {
            *self.plan = Plan::default();
        }
        let end_at = staged.end_at();
        if self.values.len() < end_at {
            self.values.resize(end_at, 0);
        }
        self.values[staged.at..end_at].fill(0);
        self.plan.app_seconds = staged;
        let mut stage = AppSecondsStage {
            second: None,
            staged,
            apps: self.apps,
            process_app: self.process_app,
            values: self.values,
        };
        self.rows.pass(&mut stage)
    }
}

/// A pass's visitor that adds each process row to its App's staged seconds.
struct AppSecondsStage<'pass> {
    second: Option<usize>,
    staged: AppSecondsStaged,
    apps: usize,
    process_app: &'pass [u32],
    values: &'pass mut [i64],
}

impl Visit for AppSecondsStage<'_> {
    fn second(&mut self, _tick: Tick) -> Result<(), Refusal> {
        self.second = Some(second_next(self.second));
        Ok(())
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        let process = usize_from_u32(row.process);
        let app = usize_from_u32(*self.process_app.get(process).ok_or(Refusal)?);
        let second = second_of(self.second);
        for (place, &measure) in SECOND_MEASURES.iter().enumerate() {
            let unit = place.strict_mul(self.apps).strict_add(app);
            if self.staged.holds(unit) {
                let at = self
                    .staged
                    .values_of(unit)
                    .start
                    .strict_add(second.strict_mul(SECOND_VALUES));
                let staged = &mut self.values[at..at.strict_add(SECOND_VALUES)];
                let mut sum = unpacked(staged);
                member_add(&mut sum, &row.usage, row.attribution, MEASURES[measure])?;
                packed(sum, staged);
            }
        }
        Ok(())
    }
}

fn packed(second: AppSecond, staged: &mut [i64]) {
    staged[0] = second.known_sum;
    staged[1] = ((u64::from(second.unknown) << 32) | u64::from(second.known)).cast_signed();
}

fn unpacked(staged: &[i64]) -> AppSecond {
    let counts = staged[1].cast_unsigned();
    AppSecond {
        known_sum: staged[0],
        known: u32_from_u64(counts & 0xFFFF_FFFF),
        unknown: u32_from_u64(counts >> 32),
    }
}

/// Whether an App had a member in its second `one`.
fn member_had(one: AppSecond) -> bool {
    one.known > 0 || one.unknown > 0
}

/// The segments of the units `units`, one an App, each staged where an earlier pass did not
/// stage it.
pub(super) fn app_seconds_segments<Rows: MinuteRows>(
    staging: &mut AppSecondsStaging<'_, Rows>,
    units: Range<usize>,
    segments: &mut impl Segments,
) -> io::Result<()> {
    let bytes_max = VARINT_BYTES_MAX.strict_mul(staging.seconds.strict_mul(3).strict_add(2));
    let mut unit = units.start;
    while unit < units.end {
        if !staging.plan.app_seconds.holds(unit) {
            staging.stage(unit)?;
        }
        let staged = staging.plan.app_seconds;
        let end = staged.end.min(units.end);
        for one in unit..end {
            let values = &staging.values[staged.values_of(one)];
            segments.segment(bytes_max, |writer| app_seconds_encode(values, writer))?;
        }
        unit = end;
    }
    Ok(())
}

/// Writes an App's seconds, from its staged `values`: its bitmap of the seconds it had a member
/// in, as two varints, low bits first, then for each of those seconds its known and unknown
/// members and, where any is known, its known sum's change from the last such second's.
/// Refuses a sum past what a minute's summary holds, which only an open file a hand or a fault
/// made holds.
fn app_seconds_encode(values: &[i64], writer: &mut Writer<'_>) -> Result<usize, Refusal> {
    let seconds = values.as_chunks::<SECOND_VALUES>().0;
    let mut present = [0_u64; 2];
    for (second, staged) in seconds.iter().enumerate() {
        if member_had(unpacked(staged)) {
            present[second / 64] |= 1 << (second % 64);
        }
    }
    writer.unsigned(present[0])?;
    writer.unsigned(present[1])?;
    let mut written = 2_usize;
    let mut before = 0_i64;
    for staged in seconds {
        let one = unpacked(staged);
        if !member_had(one) {
            continue;
        }
        writer.unsigned(u64::from(one.known))?;
        writer.unsigned(u64::from(one.unknown))?;
        written = written.strict_add(2);
        if one.known > 0 {
            if one.known_sum.unsigned_abs() > MINUTE_SUM_MAX {
                return Err(Refusal);
            }
            writer.signed(one.known_sum.strict_sub(before))?;
            before = one.known_sum;
            written = written.strict_add(1);
        }
    }
    Ok(written)
}
