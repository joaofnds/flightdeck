//! Each owner's summary over all of a file's points, kept as the rows of one point. A summary takes
//! 112 bytes in memory, and a busy Mac's minute has hundreds of owners under each measure, so over
//! a quarter hour these took more than the readings they add up.
use super::packed::{Rows, write};
use crate::Refusal;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::read::open_cache::allocated;
use crate::summary::AppSummary;

#[derive(Clone)]
pub(super) struct Whole {
    /// Where each owner's row starts in `rows`, in the order of the file's keys, then where the
    /// last owner's ends. Empty where the file keeps no summary of any owner here.
    starts: Vec<u32>,
    rows: Rows,
}

impl Whole {
    /// None of any owner.
    pub(super) fn none() -> Self {
        Self {
            starts: Vec::new(),
            rows: Rows::new(Vec::new()),
        }
    }

    /// The summaries of all of a file's owners, none for one that had no member in any point.
    pub(super) fn of(summaries: &[Option<AppSummary>]) -> Result<Self, Refusal> {
        let mut starts = Vec::with_capacity(summaries.len().strict_add(1));
        let mut rows = Vec::new();
        for summary in summaries {
            starts.push(u32_from_usize(rows.len()));
            if let Some(summary) = summary {
                write(&mut rows, 0, summary)?;
            }
        }
        starts.push(u32_from_usize(rows.len()));
        Ok(Self {
            starts,
            rows: Rows::new(rows),
        })
    }

    pub(super) fn is_none(&self) -> bool {
        self.starts.is_empty()
    }

    /// The summary of owner `owner`, none where it had no member in any point.
    pub(super) fn get(&self, owner: usize) -> Result<Option<AppSummary>, Refusal> {
        let row =
            usize_from_u32(self.starts[owner])..usize_from_u32(self.starts[owner.strict_add(1)]);
        let mut found = None;
        self.rows.read(row, 0..1, |_, summary| {
            found = Some(*summary);
            Ok(())
        })?;
        Ok(found)
    }

    pub(super) fn kept_bytes(&self) -> usize {
        allocated(&self.starts).strict_add(self.rows.kept_bytes())
    }
}
