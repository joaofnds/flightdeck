//! Each process group's seconds (docs/recording-format.md, The minute file): staged a measure of
//! a group at a time in the seal's value staging, then written as one column a measure, each
//! group's seconds together.
use std::io;
use std::ops::Range;

use super::{
    MinuteRows, Owners, Plan, ReadingsStaged, STAGED_VALUES_MAX, StagingRoom, second_next,
    second_of,
};
use crate::Refusal;
use crate::apps::AppGrouping;
use crate::bounds::{MINUTE_SUM_MAX, SECONDS_MAX};
use crate::column::Segments;
use crate::convert::{u32_from_u64, usize_from_u32};
use crate::minute::{SECONDS_BITMAP_WORDS, coalition_add, member_add};
use crate::open_file::{DecodedCoalition, DecodedProcess, Visit};
use crate::second::Tick;
use crate::summary::{AppSecond, MEASURES, Measure};
use crate::varint::{VARINT_BYTES_MAX, Writer};

/// The values the staging keeps of one second of one group under one measure: its known sum,
/// then its known and unknown members as one value.
const SECOND_VALUES: usize = 2;

// Every second of one group fits the staging, so every pass stages one at least.
const _: () = assert!(SECOND_VALUES * SECONDS_MAX <= STAGED_VALUES_MAX);

/// What the columns of the groups' seconds read their values from: the minute's `rows`, which a
/// pass stages into `values` where `plan` leaves room, checking each row against the census's
/// `processes` and `coalitions`, the groups by `grouping`, `groups` of them, over `seconds`
/// seconds. A unit is one measure of one group, measure by measure, and `staged` holds the units a
/// pass staged, each as `SECOND_VALUES` values for each second.
pub(super) struct GroupSecondsStaging<'pass, Rows: MinuteRows> {
    pub(super) rows: &'pass mut Rows,
    pub(super) plan: &'pass mut Plan,
    pub(super) staged: ReadingsStaged,
    pub(super) values: &'pass mut Vec<i64>,
    pub(super) processes: &'pass Owners,
    pub(super) coalitions: &'pass Owners,
    pub(super) grouping: &'pass AppGrouping,
    pub(super) groups: usize,
    pub(super) seconds: usize,
}

impl<Rows: MinuteRows> GroupSecondsStaging<'_, Rows> {
    /// The units from `first` a pass stages: every unit left, after what the plan holds, where
    /// they fit there, and otherwise as many as fit the whole staging, which the plan then
    /// gives up.
    fn fitting(&self, first: usize) -> ReadingsStaged {
        let units = MEASURES.len().strict_mul(self.groups);
        let unit_values = SECOND_VALUES.strict_mul(self.seconds);
        let after = self.plan.end_at();
        let left = units.strict_sub(first);
        let at = if left.strict_mul(unit_values) <= STAGED_VALUES_MAX.strict_sub(after) {
            after
        } else {
            0
        };
        ReadingsStaged::fitting(StagingRoom {
            first,
            readings: units,
            rows: unit_values,
            at,
            room: STAGED_VALUES_MAX.strict_sub(at),
        })
    }

    /// Stages the units from `first` that fit, by a pass of the minute's rows.
    fn stage(&mut self, first: usize) -> io::Result<()> {
        let staged = self.fitting(first);
        assert!(
            staged.end > first,
            "every second of one group fits the staging"
        );
        if staged.at == 0 {
            *self.plan = Plan::default();
        }
        let end_at = staged.end_at();
        assert!(end_at <= STAGED_VALUES_MAX);
        if self.values.len() < end_at {
            self.values.resize(end_at, 0);
        }
        self.values[staged.at..end_at].fill(0);
        self.staged = staged;
        let mut stage = GroupSecondsStage {
            second: None,
            staged,
            groups: self.groups,
            processes: self.processes,
            coalitions: self.coalitions,
            grouping: self.grouping,
            values: self.values,
        };
        self.rows.pass(&mut stage)
    }
}

/// A pass's visitor that adds each process row, and each row of a coalition that counts for an
/// App, to its group's staged seconds.
struct GroupSecondsStage<'pass> {
    second: Option<usize>,
    staged: ReadingsStaged,
    groups: usize,
    processes: &'pass Owners,
    coalitions: &'pass Owners,
    grouping: &'pass AppGrouping,
    values: &'pass mut [i64],
}

impl GroupSecondsStage<'_> {
    /// Adds a member of group `group` in second `second` under each staged measure.
    fn group_add(
        &mut self,
        group: u32,
        second: usize,
        add: impl Fn(&mut AppSecond, &Measure) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        for (index, measure) in MEASURES.iter().enumerate() {
            let unit = index
                .strict_mul(self.groups)
                .strict_add(usize_from_u32(group));
            if self.staged.holds(unit) {
                let at = self
                    .staged
                    .values_of(unit)
                    .start
                    .strict_add(second.strict_mul(SECOND_VALUES));
                let staged = &mut self.values[at..at.strict_add(SECOND_VALUES)];
                let mut sum = unpacked(staged);
                add(&mut sum, measure)?;
                packed(sum, staged);
            }
        }
        Ok(())
    }
}

impl Visit for GroupSecondsStage<'_> {
    fn second(&mut self, _tick: Tick) -> Result<(), Refusal> {
        self.second = Some(second_next(self.second));
        Ok(())
    }

    fn process_row(&mut self, row: &DecodedProcess) -> Result<(), Refusal> {
        // A row the census did not count means the open file changed since, which fails the
        // seal (docs/recording-format.md, How a seal transposes).
        let second = second_of(self.second);
        self.processes.place(row.process, second)?;
        let group = self.grouping.process_group[usize_from_u32(row.process)];
        self.group_add(group, second, |sum, measure| {
            member_add(sum, &row.usage, row.attribution, *measure)
        })
    }

    fn coalition_row(&mut self, row: &DecodedCoalition) -> Result<(), Refusal> {
        let second = second_of(self.second);
        self.coalitions.place(row.coalition, second)?;
        let Some(group) = self.grouping.coalition_group[usize_from_u32(row.coalition)] else {
            return Ok(());
        };
        self.group_add(group, second, |sum, measure| {
            coalition_add(sum, &row.usage, measure)
        })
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

/// The members a group had in its second `one`, known or not.
fn members(one: AppSecond) -> u32 {
    one.known.strict_add(one.unknown)
}

/// The segments of the units `units`, one a group, each staged where an earlier pass did not
/// stage it.
pub(super) fn group_seconds_segments<Rows: MinuteRows>(
    staging: &mut GroupSecondsStaging<'_, Rows>,
    units: Range<usize>,
    segments: &mut impl Segments,
) -> io::Result<()> {
    // The bitmap's words, then at most three values a second.
    let values_max = staging
        .seconds
        .strict_mul(3)
        .strict_add(SECONDS_BITMAP_WORDS);
    let bytes_max = VARINT_BYTES_MAX.strict_mul(values_max);
    let mut unit = units.start;
    while unit < units.end {
        if !staging.staged.holds(unit) {
            staging.stage(unit)?;
        }
        let staged = staging.staged;
        let end = staged.end.min(units.end);
        for one in unit..end {
            let values = &staging.values[staged.values_of(one)];
            segments.segment(bytes_max, |writer| group_seconds_encode(values, writer))?;
        }
        unit = end;
    }
    Ok(())
}

/// Writes a group's seconds, from its staged `values`: its bitmap of the seconds it had a member
/// in, as two varints, low bits first, then for each of those seconds its known and unknown
/// members and, where any is known, its known sum's change from the last such second's.
/// Refuses a sum past what a minute's summary holds, which only an open file a hand or a fault
/// made holds.
fn group_seconds_encode(values: &[i64], writer: &mut Writer<'_>) -> Result<usize, Refusal> {
    let seconds = values.as_chunks::<SECOND_VALUES>().0;
    let mut present = [0_u64; SECONDS_BITMAP_WORDS];
    for (second, staged) in seconds.iter().enumerate() {
        if members(unpacked(staged)) > 0 {
            present[second / 64] |= 1 << (second % 64);
        }
    }
    for word in present {
        writer.unsigned(word)?;
    }
    let mut written = SECONDS_BITMAP_WORDS;
    let mut before = 0_i64;
    for staged in seconds {
        let one = unpacked(staged);
        if members(one) == 0 {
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
