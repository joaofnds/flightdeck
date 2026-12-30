//! The members of each process group in each second, and what they read together
//! (docs/recording-format.md, The members of a group, The sums of a group). A group's members are
//! its processes and the coalitions whose totals count for its App. Most groups keep the same
//! members through a minute and each reads everything, so a file says how many there are where
//! that changes, and which could not be read.
use std::io;
use std::ops::Range;

use super::change::{Before, Push};
use super::status::RowStatus;
use super::values::{Layout, ValuesReader, ValuesWriter};
use crate::Refusal;
use crate::apps::AppGrouping;
use crate::bounds::{
    MEMBER_ROWS_MAX, MINUTE_SUM_MAX, PROGRAMS_MAX, SECOND_MEMBERS_MAX, SECONDS_MAX,
};
use crate::convert::{u16_from_usize, u32_from_usize, u64_from_usize, usize_from_u32};
use crate::machine::Kind;
use crate::read::Evidence;
use crate::second::{
    Absence, Attribution, COALITION_GAUGE_FIRST, COALITION_READINGS, PROCESS_READINGS,
    ProgramUnavailable,
};
use crate::sparse::Codes;
use crate::steps::{MEASURE_STEPS, gauge_kept, sum_kept};
use crate::summary::{AppSecond, AppSummary, LATER_MEMBERS, MEASURES, Measure, Name};

#[cfg(test)]
mod tests;

/// What an App's second makes of one member under one measure, the graver verdict later.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Member {
    Measured,
    Missing,
    Refused,
    Dropped,
}

impl Member {
    fn of_code(code: u32) -> Self {
        match code {
            0 => Self::Measured,
            1 => Self::Missing,
            2 => Self::Refused,
            _ => Self::Dropped,
        }
    }

    fn code(self) -> u32 {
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
    ) -> Self {
        if measure.has_ended(absences) {
            return Self::Measured;
        }
        let readings = Self::of_readings(measure.readings, absences);
        if measure.kind == Kind::Counter {
            readings.max(Self::of_attribution(attribution))
        } else {
            readings
        }
    }

    /// The verdict on a coalition, none where it has no reading of `measure` and so is no member. A
    /// gauge needs no reading before it, so one without a baseline is of a version of Flightdeck
    /// that did not record it.
    pub(crate) fn of_coalition(
        measure: &Measure,
        absences: &[Option<Absence>; COALITION_READINGS],
    ) -> Option<Self> {
        let unrecorded = |&reading: &usize| {
            reading >= COALITION_GAUGE_FIRST && absences[reading] == Some(Absence::NoBaseline)
        };
        if measure.coalition_readings.iter().all(unrecorded) {
            return None;
        }
        Some(Self::of_readings(measure.coalition_readings, absences))
    }

    fn of_readings(readings: &[usize], absences: &[Option<Absence>]) -> Self {
        let mut member = Self::Measured;
        for &reading in readings {
            member = member.max(match absences[reading] {
                None => Self::Measured,
                Some(Absence::Overflow) => Self::Dropped,
                Some(Absence::Refused) => Self::Refused,
                Some(
                    Absence::Gone
                    | Absence::OtherCreation
                    | Absence::NoBaseline
                    | Absence::WentBack
                    | Absence::ExitUnknown,
                ) => Self::Missing,
            });
        }
        member
    }

    fn of_attribution(attribution: Attribution) -> Self {
        match attribution {
            Attribution::App => Self::Measured,
            Attribution::ProgramUnread(ProgramUnavailable::Exhausted) => Self::Dropped,
            Attribution::ProgramUnread(ProgramUnavailable::Refused) => Self::Refused,
            Attribution::WithheldAcrossExec
            | Attribution::ProgramUnread(
                ProgramUnavailable::Gone
                | ProgramUnavailable::Unsupported
                | ProgramUnavailable::Changed
                | ProgramUnavailable::Invalid,
            ) => Self::Missing,
        }
    }
}

/// What one second says of an App or a process group under one measure: what its members read
/// together, and how many of those it could not read were refused or dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    pub second: AppSecond,
    pub refused: u32,
    pub dropped: u32,
}

impl Observed {
    pub(crate) fn has_member(&self) -> bool {
        self.second.known > 0 || self.second.unknown > 0
    }

    pub(crate) fn observe(&mut self, member: Member) {
        match member {
            Member::Refused => self.refused = self.refused.strict_add(1),
            Member::Dropped => self.dropped = self.dropped.strict_add(1),
            Member::Measured | Member::Missing => {}
        }
    }

    /// Takes in the same second of another process group of the App. Refuses a sum past an `i64`,
    /// which only a file a hand or a fault made reaches.
    pub(crate) fn add(&mut self, other: &Self) -> Result<(), Refusal> {
        let (second, more) = (&mut self.second, &other.second);
        second.known_sum = (second.known_sum)
            .checked_add(more.known_sum)
            .ok_or(Refusal)?;
        second.known = second.known.checked_add(more.known).ok_or(Refusal)?;
        second.unknown = second.unknown.checked_add(more.unknown).ok_or(Refusal)?;
        self.refused = self.refused.checked_add(other.refused).ok_or(Refusal)?;
        self.dropped = self.dropped.checked_add(other.dropped).ok_or(Refusal)?;
        Ok(())
    }

    /// Adds this second, `elapsed_ns` after the tick before it, to the summary of its span.
    pub(crate) fn summary_add(
        &self,
        summary: &mut AppSummary,
        kind: Kind,
        elapsed_ns: Option<u64>,
        name: Name,
    ) -> Result<(), Refusal> {
        let AppSecond {
            known_sum,
            known,
            unknown,
        } = self.second;
        // Most Apps are at rest in most seconds, and such a second takes no comparing: it adds
        // nothing to a sum and is no higher than a highest that is not below zero.
        if kind == Kind::Counter
            && (known_sum, unknown) == (0, 0)
            && elapsed_ns.is_some()
            && summary.high.is_some_and(|high| high.reading.value >= 0)
        {
            let measured = &mut summary.evidence.measured;
            *measured = measured.checked_add(u64::from(known)).ok_or(Refusal)?;
            return Ok(());
        }
        summary.add(kind, self.second, elapsed_ns, name)?;
        let evidence = self.evidence(kind == Kind::Counter && elapsed_ns.is_none())?;
        summary.evidence.merge(&evidence)
    }

    /// How many members were measured and how many were not, by why. A counter with no tick
    /// before it gives no rate, so on such a `baseline` a member it read is missing.
    pub(crate) fn evidence(&self, baseline: bool) -> Result<Evidence, Refusal> {
        let measured = u64::from(self.second.known);
        let unknown = u64::from(self.second.unknown);
        let refused = u64::from(self.refused);
        let dropped = u64::from(self.dropped);
        let missing = unknown
            .checked_sub(refused.strict_add(dropped))
            .ok_or(Refusal)?;
        Ok(Evidence {
            measured: if baseline { 0 } else { measured },
            missing: if baseline {
                missing.strict_add(measured)
            } else {
                missing
            },
            refused,
            dropped,
        })
    }
}

/// The bits each measure takes of what a member withholds.
const VERDICT_BITS: u32 = 2;
const _: () = assert!(MEASURES.len() * 2 < 32);

/// What a row of status `status` withholds from its group under each measure, zero where it
/// withholds nothing from any.
fn withheld(status: RowStatus, coalition: bool) -> u32 {
    let mut withheld = 0;
    let absences = std::array::from_fn(|reading| status.absence(reading));
    let of_coalition = std::array::from_fn(|reading| status.absence(reading));
    for measure in MEASURES.iter().rev() {
        let member = if coalition {
            Member::of_coalition(measure, &of_coalition).unwrap_or(Member::Measured)
        } else {
            Member::of(measure, &absences, status.attribution())
        };
        withheld = (withheld << VERDICT_BITS) | member.code();
    }
    withheld
}

/// What a member that withheld `withheld` is under measure `measure`.
fn verdict(withheld: u32, measure: usize) -> Member {
    let shift = VERDICT_BITS.strict_mul(u32_from_usize(measure));
    Member::of_code(withheld.strict_shr(shift) & 3)
}

/// The rows of one kind of member: each owner's seconds by its bitmap, the places its rows take
/// among all of them, and what each row withholds.
#[derive(Clone, Copy)]
pub(super) struct MemberRows<'seal> {
    pub(super) presence: &'seal [u128],
    pub(super) statuses: &'seal [RowStatus],
    pub(super) coalition: bool,
}

/// Room to list each group's members, taken once.
pub(super) struct MembersRoom {
    /// Each process and coalition with a row, by its group: where its bitmap lies, and where its
    /// rows start.
    processes: Vec<(u32, u32, u32)>,
    coalitions: Vec<(u32, u32, u32)>,
    /// The odd members of one group: the second of each and what it withheld.
    odd: Vec<(u32, u32)>,
}

impl MembersRoom {
    pub(super) fn new(owners_max: usize) -> Self {
        Self {
            processes: Vec::with_capacity(owners_max),
            coalitions: Vec::with_capacity(owners_max),
            odd: Vec::with_capacity(MEMBER_ROWS_MAX),
        }
    }

    /// Lists the members of each process group of `grouping`: the rows of the processes, whose
    /// bitmaps lie in the order `order` gives the tables' processes, and those of the coalitions.
    pub(super) fn list(
        &mut self,
        grouping: &AppGrouping,
        order: &[u32],
        [processes, coalitions]: [&[u128]; 2],
    ) {
        let of_process = |&process: &u32| Some(grouping.process_group[usize_from_u32(process)]);
        members_list(&mut self.processes, order.iter().map(of_process), processes);
        let of_coalition = grouping.coalition_group.iter().copied();
        members_list(&mut self.coalitions, of_coalition, coalitions);
    }
}

/// Lists each owner of a row by its group, `groups` giving each one's.
fn members_list(
    members: &mut Vec<(u32, u32, u32)>,
    groups: impl Iterator<Item = Option<u32>>,
    presence: &[u128],
) {
    members.clear();
    let mut rows = 0_u32;
    for (owner, (group, &bitmap)) in groups.zip(presence).enumerate() {
        if let Some(group) = group
            && bitmap != 0
        {
            members.push((group, u32_from_usize(owner), rows));
        }
        rows = rows.strict_add(bitmap.count_ones());
    }
    members.sort_unstable();
}

/// For each of `groups` groups, how many processes it had in each of a file's `seconds` seconds and
/// then how many coalitions, each as its change from the second before, then its odd members: how
/// many ways they are odd in, and for each its second's change from the one before, what it
/// withholds from each measure and how many more members do the same.
pub(super) fn members_codes(
    groups: usize,
    rows: [MemberRows<'_>; 2],
    seconds: usize,
    room: &mut MembersRoom,
    push: &mut Push<'_>,
) -> io::Result<()> {
    let MembersRoom {
        processes,
        coalitions,
        odd,
    } = room;
    let mut left = [processes.as_slice(), coalitions.as_slice()];
    for group in 0..groups {
        odd.clear();
        for (members, rows) in left.iter_mut().zip(rows) {
            let own = members.partition_point(|&(of, ..)| usize_from_u32(of) <= group);
            let (own, rest) = members.split_at(own);
            *members = rest;
            let mut counts = [0_u64; SECONDS_MAX];
            for &(_, owner, start) in own {
                members_count(rows, (owner, start), &mut counts, odd);
            }
            let mut before = Before::default();
            for &count in &counts[..seconds] {
                push(before.code(count, 0))?;
            }
        }
        odd.sort_unstable();
        push(u64_from_usize(odd.chunk_by(|a, b| a == b).count()))?;
        let mut before = Before::default();
        for alike in odd.chunk_by(|left, right| left == right) {
            let (second, withheld) = alike[0];
            push(before.code(u64::from(second), 0))?;
            push(u64::from(withheld))?;
            push(u64_from_usize(alike.len().strict_sub(1)))?;
        }
    }
    Ok(())
}

/// Counts the rows of `owner`, which start at `start`, in the second of each, and adds each that
/// withholds a measure to `odd`.
fn members_count(
    rows: MemberRows<'_>,
    (owner, start): (u32, u32),
    counts: &mut [u64; SECONDS_MAX],
    odd: &mut Vec<(u32, u32)>,
) {
    let mut left = rows.presence[usize_from_u32(owner)];
    let mut place = usize_from_u32(start);
    while left != 0 {
        let second = left.trailing_zeros();
        left &= left.strict_sub(1);
        let count = &mut counts[usize_from_u32(second)];
        *count = count.strict_add(1);
        let status = rows.statuses[place];
        place = place.strict_add(1);
        if !status.whole() {
            let withheld = withheld(status, rows.coalition);
            if withheld != 0 {
                odd.push((second, withheld));
            }
        }
    }
}

/// How a column of the sums of measure `measure` keeps them, in the measure's step.
pub(super) fn sums_layout(measure: usize) -> Layout {
    let step = MEASURE_STEPS[measure];
    match MEASURES[measure].kind {
        Kind::Counter => Layout::Steps(step),
        Kind::Gauge | Kind::Float => Layout::Changes(step),
    }
}

/// The sums of measure `measure` of one process group, `sums`, one a second. Refuses a sum past
/// what a minute's summary holds, which only an open file a hand or a fault made holds.
pub(super) fn sums_codes(
    measure: usize,
    sums: &[i64],
    writer: &mut ValuesWriter,
    push: &mut Push<'_>,
) -> io::Result<()> {
    writer.owner();
    let step = MEASURE_STEPS[measure];
    for &sum in sums {
        if sum.unsigned_abs() > MINUTE_SUM_MAX {
            return Err(Refusal.into());
        }
        let kept = match MEASURES[measure].kind {
            Kind::Counter => sum_kept(sum, step),
            Kind::Gauge | Kind::Float => gauge_kept(sum, step),
        };
        push(writer.code(kept)?)?;
    }
    Ok(())
}

/// Members of one group in one second that withheld the same.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Odd {
    /// The group's second among every group's, group by group.
    at: u32,
    withheld: u32,
    count: u32,
}

const _: () = assert!((PROGRAMS_MAX + 1) * SECONDS_MAX < 1 << 32);
const _: () = assert!(SECOND_MEMBERS_MAX < 1 << 16);

/// The members of every process group of one minute, read once for all the measures.
#[derive(Default)]
pub(crate) struct GroupMembers {
    groups: usize,
    seconds: usize,
    /// How many processes and how many coalitions each group had in each second, group by group.
    counts: Vec<[u16; 2]>,
    odd: Vec<Odd>,
    /// Whether a coalition is a member under a gauge, which it is in no file of a version that kept
    /// none of its gauges.
    coalition_gauges: bool,
}

impl GroupMembers {
    /// Room for the members of any minute.
    pub(super) fn with_room() -> Self {
        Self {
            counts: Vec::with_capacity((PROGRAMS_MAX + 1) * SECONDS_MAX),
            odd: Vec::with_capacity(MEMBER_ROWS_MAX),
            ..Self::default()
        }
    }

    pub(super) fn clear(&mut self, groups: usize, seconds: usize) {
        assert!(groups <= PROGRAMS_MAX + 1);
        assert!(seconds <= SECONDS_MAX);
        self.groups = groups;
        self.seconds = seconds;
        self.counts.clear();
        self.counts.resize(groups.strict_mul(seconds), [0; 2]);
        self.odd.clear();
    }

    pub(super) fn groups(&self) -> usize {
        self.groups
    }

    /// Says whether the file the members were read of holds the gauges of its coalitions.
    pub(super) fn coalition_gauges_held(&mut self, held: bool) {
        self.coalition_gauges = held;
    }

    pub(super) fn seconds(&self) -> usize {
        self.seconds
    }

    /// Reads the members of `groups` groups in `seconds` seconds.
    pub(super) fn read(
        &mut self,
        mut codes: Codes<'_>,
        groups: usize,
        seconds: usize,
    ) -> Result<(), Refusal> {
        self.clear(groups, seconds);
        let mut members = 0_usize;
        for group in 0..groups {
            let start = group.strict_mul(seconds);
            for kind in 0..2 {
                let counts = &mut self.counts[start..start.strict_add(seconds)];
                members = members.strict_add(counts_read(&mut codes, counts, kind)?);
                if members > MEMBER_ROWS_MAX {
                    return Err(Refusal);
                }
            }
            self.read_odd(&mut codes, start)?;
        }
        codes.end()
    }

    /// Reads the odd members of the group whose seconds start at `start`.
    fn read_odd(&mut self, codes: &mut Codes<'_>, start: usize) -> Result<(), Refusal> {
        let ways = usize::try_from(codes.next()?).map_err(|_| Refusal)?;
        if self.odd.len().saturating_add(ways) > MEMBER_ROWS_MAX {
            return Err(Refusal);
        }
        let mut before = Before::default();
        for _ in 0..ways {
            let second = before.index(codes.next()?, self.seconds)?;
            let odd = Odd {
                at: u32_from_usize(start.strict_add(second)),
                withheld: u32::try_from(codes.next()?).map_err(|_| Refusal)?,
                count: u32::try_from(codes.next()?)
                    .ok()
                    .and_then(|more| more.checked_add(1))
                    .ok_or(Refusal)?,
            };
            let measures = VERDICT_BITS.strict_mul(u32_from_usize(MEASURES.len()));
            let last = self.odd.last();
            let later = last.is_none_or(|last| (last.at, last.withheld) < (odd.at, odd.withheld));
            if odd.withheld == 0 || odd.withheld.strict_shr(measures) != 0 || !later {
                return Err(Refusal);
            }
            self.odd.push(odd);
        }
        Ok(())
    }

    /// Adds one member of group `group` in second `second`, for a file that holds each by itself.
    pub(super) fn member_add(
        &mut self,
        (group, second): (usize, usize),
        coalition: bool,
        withheld: u32,
    ) -> Result<(), Refusal> {
        let at = group.strict_mul(self.seconds).strict_add(second);
        let count = &mut self.counts[at][usize::from(coalition)];
        *count = count.checked_add(1).ok_or(Refusal)?;
        if withheld != 0 {
            self.odd.push(Odd {
                at: u32_from_usize(at),
                withheld,
                count: 1,
            });
        }
        Ok(())
    }

    /// Puts the odd members `member_add` added in the order `each` reads them in.
    pub(super) fn members_added(&mut self) {
        self.odd.sort_unstable();
    }

    /// Reads the members of measure `measure` of each group from group `first` on, second by
    /// second.
    pub(super) fn under(&self, measure: usize, first: usize) -> MembersUnder<'_> {
        let at = first.strict_mul(self.seconds);
        let odd = self.odd.partition_point(|odd| usize_from_u32(odd.at) < at);
        MembersUnder {
            measure,
            coalitions: !MEASURES[measure].coalition_readings.is_empty()
                && (MEASURES[measure].kind == Kind::Counter || self.coalition_gauges),
            counts: self.counts[at..].iter(),
            at,
            odd: self.odd[odd..].iter().peekable(),
        }
    }
}

/// Reads how many members of kind `kind` one group had in each second into `counts`, and returns
/// how many that is over all of them. A count most often stays what it was.
fn counts_read(
    codes: &mut Codes<'_>,
    counts: &mut [[u16; 2]],
    kind: usize,
) -> Result<usize, Refusal> {
    let mut before = Before::default();
    let (mut count, mut members, mut second) = (0_usize, 0_usize, 0_usize);
    while second < counts.len() {
        let still = codes.zeros(counts.len().strict_sub(second))?;
        let end = second.strict_add(still);
        for held in &mut counts[second..end] {
            held[kind] = u16_from_usize(count);
        }
        members = members.strict_add(count.strict_mul(still));
        second = end;
        if let Some(held) = counts.get_mut(second) {
            count = before.index(codes.next()?, SECOND_MEMBERS_MAX.strict_add(1))?;
            held[kind] = u16_from_usize(count);
            members = members.strict_add(count);
            second = second.strict_add(1);
        }
    }
    Ok(members)
}

/// The members of each group in each second under one measure, in their order.
pub(super) struct MembersUnder<'members> {
    measure: usize,
    /// Whether a coalition is a member, since macOS totals only some of what a process reads.
    coalitions: bool,
    counts: std::slice::Iter<'members, [u16; 2]>,
    at: usize,
    odd: std::iter::Peekable<std::slice::Iter<'members, Odd>>,
}

impl MembersUnder<'_> {
    /// Steps past the members of the next `seconds` seconds.
    fn skip(&mut self, seconds: usize) {
        let at = self.at.strict_add(seconds);
        self.at = at;
        self.counts = self.counts.as_slice()[seconds..].iter();
        while self
            .odd
            .next_if(|odd| usize_from_u32(odd.at) < at)
            .is_some()
        {}
    }

    /// The next second's members, with nothing they read. Refuses more odd members than there are.
    pub(super) fn next(&mut self) -> Result<Observed, Refusal> {
        let Some(counts) = self.counts.next() else {
            unreachable!("a read takes only the groups the members were read of");
        };
        let at = self.at;
        self.at = at.strict_add(1);
        let [processes, coalitions] = counts.map(u32::from);
        let coalitions = if self.coalitions { coalitions } else { 0 };
        let mut one = Observed::default();
        let mut missing = 0_u32;
        while let Some(odd) = self.odd.next_if(|odd| usize_from_u32(odd.at) == at) {
            let count = match verdict(odd.withheld, self.measure) {
                Member::Measured => continue,
                Member::Missing => &mut missing,
                Member::Refused => &mut one.refused,
                Member::Dropped => &mut one.dropped,
            };
            *count = count.checked_add(odd.count).ok_or(Refusal)?;
        }
        one.second.unknown = missing
            .checked_add(one.refused)
            .and_then(|unknown| unknown.checked_add(one.dropped))
            .ok_or(Refusal)?;
        let members = processes.strict_add(coalitions);
        one.second.known = members.checked_sub(one.second.unknown).ok_or(Refusal)?;
        Ok(one)
    }
}

/// Hands `each` that nobody read any member of each group of the rows `rows` that `wanted` takes,
/// in each second it had one in, under a measure the file is too old to hold.
pub(super) fn members_unread(
    members: &GroupMembers,
    rows: Range<usize>,
    wanted: impl Fn(usize) -> bool,
    mut each: impl FnMut(usize, usize, &Observed) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let mut under = members.under(LATER_MEMBERS, rows.start);
    for group in rows {
        if !wanted(group) {
            under.skip(members.seconds);
            continue;
        }
        for second in 0..members.seconds {
            let mut one = under.next()?;
            if one.has_member() {
                one.second.unknown = one.second.unknown.strict_add(one.second.known);
                one.second.known = 0;
                each(group, second, &one)?;
            }
        }
    }
    Ok(())
}

/// Hands `each` what each group of the rows `rows` that `wanted` takes read under measure `measure`
/// in each second it had a member in, by the group and the second's place in the file, from the
/// column `codes` of the measure's sums, whose groups are those of `members`. It checks nothing of
/// the other groups but that their codes are there.
pub(super) fn sums_read(
    mut codes: Codes<'_>,
    members: &GroupMembers,
    (measure, rows): (usize, Range<usize>),
    wanted: impl Fn(usize) -> bool,
    mut each: impl FnMut(usize, usize, &Observed) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let mut reader = ValuesReader::read(&mut codes)?;
    codes.skip(rows.start.strict_mul(members.seconds))?;
    let mut under = members.under(measure, rows.start);
    for group in rows.clone() {
        if !wanted(group) {
            codes.skip(members.seconds)?;
            under.skip(members.seconds);
            continue;
        }
        reader.owner();
        // The seconds from here that read what the last one did.
        let mut still = 0_usize;
        for second in 0..members.seconds {
            if still == 0 {
                still = codes.zeros(members.seconds.strict_sub(second))?;
            }
            let code = if still > 0 {
                still = still.strict_sub(1);
                0
            } else {
                codes.next()?
            };
            let sum = reader.value(code)?;
            let mut one = under.next()?;
            // Nobody read a sum where no member was read.
            if sum.unsigned_abs() > MINUTE_SUM_MAX || (one.second.known == 0 && sum != 0) {
                return Err(Refusal);
            }
            one.second.known_sum = sum;
            if one.has_member() {
                each(group, second, &one)?;
            }
        }
    }
    if rows.end == members.groups {
        codes.end()?;
    }
    Ok(())
}
