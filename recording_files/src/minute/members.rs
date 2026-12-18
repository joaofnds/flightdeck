//! One observation per process row. The seal already keeps these absences and
//! attributions, so it need not read process counters again to explain a subtotal.
use std::ops::Range;

use super::{MinuteFile, SPANS};
use crate::bounds::{PROCESS_ROWS_MAX, PROGRAMS_MAX, SECONDS_MAX};
use crate::column::FORM_NAMES;
use crate::convert::{u16_from_usize, usize_from_u32, usize_from_u64};
use crate::machine::Kind;
use crate::read::Evidence;
use crate::second::{Absence, Attribution, PROCESS_READINGS, ProgramUnavailable};
use crate::summary::{MEASURES, Measure};
use crate::varint::Cursor;
use crate::{ReadAt, ReadError, Refusal};

pub(crate) const MEMBERS: u64 = (3 << 56) | (2 << 32);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Member {
    Measured,
    Missing,
    Refused,
    Dropped,
}

impl Member {
    fn code(self) -> u64 {
        match self {
            Self::Measured => 0,
            Self::Missing => 1,
            Self::Refused => 2,
            Self::Dropped => 3,
        }
    }

    /// A combined measure counts a member once even when both inputs failed.
    pub(crate) fn of(
        measure: &Measure,
        absences: &[Option<Absence>; PROCESS_READINGS],
        attribution: Attribution,
        baseline: bool,
    ) -> Self {
        let counter = measure.kind == Kind::Counter;
        let has = |reason| {
            measure
                .readings
                .iter()
                .any(|&reading| absences[reading] == Some(reason))
        };
        if has(Absence::Overflow)
            || counter && attribution == Attribution::ProgramUnread(ProgramUnavailable::Exhausted)
        {
            Self::Dropped
        } else if has(Absence::Refused)
            || counter && attribution == Attribution::ProgramUnread(ProgramUnavailable::Refused)
        {
            Self::Refused
        } else if counter && (attribution != Attribution::App || baseline)
            || measure
                .readings
                .iter()
                .any(|&reading| absences[reading].is_some())
        {
            Self::Missing
        } else {
            Self::Measured
        }
    }

    pub(crate) fn add(self, evidence: &mut Evidence) {
        let count = match self {
            Self::Measured => &mut evidence.measured,
            Self::Missing => &mut evidence.missing,
            Self::Refused => &mut evidence.refused,
            Self::Dropped => &mut evidence.dropped,
        };
        *count = count.strict_add(1);
    }
}

const STATUS_BITS: usize = MEASURES.len() * 2 + 3;
const _: () = assert!(STATUS_BITS < 32);

fn shift(measure: usize) -> usize {
    measure.strict_mul(2).strict_add(3)
}
const _: () = assert!(SPANS <= 8);

/// The low three bits give the span. Each measure uses two more bits.
pub(super) fn status(
    span: u32,
    absences: &[Option<Absence>; PROCESS_READINGS],
    attribution: Attribution,
    baseline: bool,
) -> u64 {
    let mut value = u64::from(span);
    for (index, measure) in MEASURES.iter().enumerate() {
        let member = Member::of(measure, absences, attribution, baseline);
        value |= member.code() << shift(index);
    }
    value
}

/// One member's status as the members column holds it, checked: a span below `SPANS` and no bit
/// past the measures' bits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct MemberStatus(u32);

impl MemberStatus {
    fn checked(status: u32) -> Result<Self, ReadError> {
        if usize_from_u32(status & 7) >= SPANS || status >> STATUS_BITS != 0 {
            return Err(ReadError::Refused);
        }
        Ok(Self(status))
    }

    pub(crate) fn span(self) -> usize {
        usize_from_u32(self.0 & 7)
    }

    pub(crate) fn member(self, measure: usize) -> Member {
        assert!(measure < MEASURES.len());
        match (self.0 >> shift(measure)) & 3 {
            0 => Member::Measured,
            1 => Member::Missing,
            2 => Member::Refused,
            _ => Member::Dropped,
        }
    }
}

impl MinuteFile {
    /// Hands the requested owner, tick, span and status to the reader once for
    /// each member.
    pub(crate) fn members(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        (measure, groups): (usize, bool),
        owners: usize,
        mut each: impl FnMut(usize, usize, usize, Member),
    ) -> Result<(), ReadError> {
        assert!(measure < MEASURES.len());
        self.member_statuses(file, groups, owners, |owner, tick, status| {
            each(owner, tick, status.span(), status.member(measure));
        })
    }

    /// Hands the requested owner, tick and checked status of every measure to the reader once
    /// for each member, so a reader of several measures parses and checks the column once.
    pub(crate) fn member_statuses(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        groups: bool,
        owners: usize,
        mut each: impl FnMut(usize, usize, MemberStatus),
    ) -> Result<(), ReadError> {
        let seconds = self.header.seconds;
        // Tick indices follow wall time within a part. The checked header
        // partitions those indices even when spans are empty or ticks repeat
        // a wall second. A member must name the span of its own tick.
        let mut spans = [0; SECONDS_MAX];
        let mut start = 0_usize;
        for (span, total) in self.header.spans[..SPANS].iter().enumerate() {
            let end = start.strict_add(usize_from_u64(total.seconds));
            spans[start..end].fill(span);
            start = end;
        }
        assert_eq!(start, seconds);
        let (entry, bytes) = self.column(file, MEMBERS)?;
        let rows = usize_from_u32(entry.value_count);
        if entry.form != FORM_NAMES || rows > PROCESS_ROWS_MAX || owners > PROGRAMS_MAX + 1 {
            return Err(ReadError::Refused);
        }
        let mut cursor = Cursor::new(bytes);
        let mut read = 0_usize;
        while read < rows {
            let app = cursor.index(PROGRAMS_MAX + 1)?;
            let group = cursor.index(PROGRAMS_MAX + 1)?;
            let owner = if groups { group } else { app };
            let count = cursor.index(seconds.strict_add(1))?;
            if owner >= owners || count == 0 || count > rows.strict_sub(read) {
                return Err(ReadError::Refused);
            }
            read = read.strict_add(count);
            for _ in 0..count {
                let tick = cursor.index(seconds)?;
                let status = MemberStatus::checked(cursor.unsigned_u32()?)?;
                if status.span() != spans[tick] {
                    return Err(ReadError::Refused);
                }
                each(owner, tick, status);
            }
        }
        if !cursor.is_empty() {
            return Err(ReadError::Refused);
        }
        Ok(())
    }
}

/// One minute's checked statuses for one selection of App or group rows. Each
/// measure counts its own evidence from the same rows. At most one eight-byte
/// entry per process row survives until the last measure of this table.
#[derive(Default)]
pub(crate) struct SelectedStatuses {
    /// Whether the statuses were gathered or the column refused, none before the first read.
    gathered: Option<Result<(), Refusal>>,
    statuses: Vec<(u16, u16, MemberStatus)>,
}

const _: () = assert!(PROGRAMS_MAX < 1 << 16);
const _: () = assert!(SECONDS_MAX < 1 << 16);
const _: () = assert!(size_of::<(u16, u16, MemberStatus)>() == 8);

impl SelectedStatuses {
    /// Gather the statuses of `rows` on the first call. A refused column
    /// stays refused for every measure.
    pub(crate) fn gather(
        &mut self,
        minute: &mut MinuteFile,
        file: &(impl ReadAt + ?Sized),
        groups: bool,
        rows: &Range<usize>,
        kept: usize,
    ) -> Result<&[(u16, u16, MemberStatus)], ReadError> {
        if self.gathered.is_none() {
            let statuses = &mut self.statuses;
            let read = minute.member_statuses(file, groups, kept, |owner, tick, status| {
                if rows.contains(&owner) {
                    let row = u16_from_usize(owner.strict_sub(rows.start));
                    statuses.push((row, u16_from_usize(tick), status));
                }
            });
            assert!(self.statuses.len() <= PROCESS_ROWS_MAX);
            self.gathered = Some(match read {
                Ok(()) => Ok(()),
                Err(ReadError::Refused) => Err(Refusal),
                Err(error) => return Err(error),
            });
        }
        match self.gathered {
            Some(Ok(())) => Ok(&self.statuses),
            Some(Err(refusal)) => Err(refusal.into()),
            None => unreachable!("the statuses are gathered above"),
        }
    }
}
