//! An hour uses each minute's member counts both to check its summaries and to merge them
//! at two levels. Keep counts by input and owner table for this build only. A larger table
//! or count than fits here still goes through the ordinary full-width reader.
use super::members::Member;
use super::{MinuteFile, SPANS};
use crate::bounds::HOUR_INPUTS_MAX;
use crate::convert::usize_from_u64;
use crate::read::Evidence;
use crate::summary::MEASURES;
use crate::{ReadAt, ReadError};

type Counts = [[u16; 4]; SPANS];
const BYTES: usize = 16 * 1024 * 1024;
const ROWS: usize = BYTES / size_of::<Counts>();

#[derive(Clone, Copy)]
enum Table {
    Unread,
    Stream,
    Kept(usize),
}

#[derive(Default)]
pub(super) struct HourMembers {
    counts: Vec<Counts>,
    /// First row of each input's Apps and groups. Their tables have independent bounds.
    tables: Vec<[Table; 2]>,
}

impl HourMembers {
    pub(super) fn new() -> Self {
        Self {
            counts: Vec::with_capacity(ROWS),
            tables: vec![[Table::Unread; 2]; usize_from_u64(HOUR_INPUTS_MAX)],
        }
    }

    pub(super) fn clear(&mut self) {
        self.counts.clear();
        self.tables.fill([Table::Unread; 2]);
    }

    /// The first visit is the whole column check. A refused or incomplete pass must never
    /// leave partial counts for another measure to use.
    pub(super) fn count(
        &mut self,
        minute: &mut MinuteFile,
        source: &(impl ReadAt + ?Sized),
        index: usize,
        (measure, groups): (usize, bool),
        owners: usize,
    ) -> Result<Option<&[Counts]>, ReadError> {
        let table = &mut self.tables[index][usize::from(groups)];
        if matches!(table, Table::Unread) {
            // A table that overflows stays on the full-width path for every later visit.
            *table = Table::Stream;
            let start = self.counts.len();
            let end = start.strict_add(owners.strict_mul(MEASURES.len()));
            if end > ROWS {
                return Ok(None);
            }
            self.counts.resize(end, Counts::default());
            let mut fits = true;
            let read = minute.member_statuses(source, groups, owners, |owner, _, status| {
                let mut row = start.strict_add(owner);
                for measure in 0..MEASURES.len() {
                    let category = match status.member(measure) {
                        Member::Measured => 0,
                        Member::Missing => 1,
                        Member::Refused => 2,
                        Member::Dropped => 3,
                    };
                    let count = &mut self.counts[row][status.span()][category];
                    let (next, overflow) = count.overflowing_add(1);
                    fits &= !overflow;
                    *count = next;
                    row = row.strict_add(owners);
                }
            });
            if read != Ok(true) || !fits {
                self.counts.truncate(start);
                read?;
                return Ok(None);
            }
            *table = Table::Kept(start);
        }
        let Table::Kept(start) = *table else {
            return Ok(None);
        };
        let first = start.strict_add(measure.strict_mul(owners));
        Ok(Some(&self.counts[first..first.strict_add(owners)]))
    }
}

pub(super) fn expanded(counts: &Counts) -> [Evidence; SPANS] {
    counts.map(|[measured, missing, refused, dropped]| Evidence {
        measured: u64::from(measured),
        missing: u64::from(missing),
        refused: u64::from(refused),
        dropped: u64::from(dropped),
    })
}
