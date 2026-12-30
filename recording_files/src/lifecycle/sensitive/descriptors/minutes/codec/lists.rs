//! The lists written so far, by ordinal. A process seldom has more than one in a minute, so a list
//! is found by its process and its rows are compared, never hashed.
use std::collections::HashMap;

use super::{Error, OWNER, Observation, Report, Source, owner};
use crate::convert::{u32_from_usize, usize_from_u32};

#[derive(Default)]
pub(super) struct Lists<'a> {
    lists: Vec<List<'a>>,
    /// The ordinal of each process's newest list.
    newest: HashMap<[u8; OWNER], u32>,
}

struct List<'a> {
    rows: &'a [u8],
    count: u32,
    /// The ordinal of the same process's list before this one.
    earlier: Option<u32>,
}

impl<'a> Lists<'a> {
    pub(super) fn next(&self) -> u32 {
        u32_from_usize(self.lists.len())
    }

    /// The ordinal of `process`'s list, which is the next one where no tick held these rows of it
    /// before.
    pub(super) fn ordinal(
        &mut self,
        source: Source,
        process: &Observation<'a>,
        report: &Report,
    ) -> Result<u32, Error> {
        report.validate_counts()?;
        let owner = owner(&process.identity);
        let earlier = self.newest.get(&owner).copied();
        let mut known = earlier;
        for _ in 0..self.lists.len() {
            let Some(ordinal) = known else { break };
            let list = &self.lists[usize_from_u32(ordinal)];
            // The ticks of a decoded minute borrow the same rows, so a trim need not read them.
            if std::ptr::eq(list.rows, process.rows) || list.rows == process.rows {
                if list.count != process.count {
                    return Err(Error::Damaged);
                }
                return Ok(ordinal);
            }
            known = list.earlier;
        }

        report.validate_rows(source, process.rows)?;
        let next = self.next();
        self.newest.insert(owner, next);
        self.lists.push(List {
            rows: process.rows,
            count: process.count,
            earlier,
        });
        Ok(next)
    }
}
