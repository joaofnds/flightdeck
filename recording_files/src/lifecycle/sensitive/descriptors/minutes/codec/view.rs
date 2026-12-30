//! The processes one tick holds, in its order.
use super::held::Step;
use super::{Error, Input, Observation, PROCESSES_MAX};
use crate::convert::{u32_from_usize, usize_from_u32};

#[derive(Clone, Copy, Default)]
pub(super) struct View<'a> {
    table: &'a [Observation<'a>],
    /// Where in the table each process is, unless the tick holds the whole table in order.
    indexes: Option<&'a [u32]>,
}

impl<'a> View<'a> {
    pub(super) fn new(input: &'a impl Input) -> Result<Self, Error> {
        let view = Self {
            table: input.sample().processes,
            indexes: input.indexes(),
        };
        if view.count() > PROCESSES_MAX {
            return Err(Error::Full);
        }
        let outside = |&index: &u32| usize_from_u32(index) >= view.table.len();
        if view
            .indexes
            .is_some_and(|indexes| indexes.iter().any(outside))
        {
            return Err(Error::Damaged);
        }

        Ok(view)
    }

    pub(super) fn count(&self) -> usize {
        self.indexes.map_or(self.table.len(), <[u32]>::len)
    }

    pub(super) fn process(&self, position: usize) -> &'a Observation<'a> {
        let index = self
            .indexes
            .map_or(position, |indexes| usize_from_u32(indexes[position]));
        &self.table[index]
    }

    /// The step from this tick's process at `position` and the earlier tick's at `passed`. Both
    /// ticks list their processes by pid, so it finds the ones they share. In any other order it
    /// keeps fewer of them, and the tick it describes is the same.
    pub(super) fn step(&self, position: usize, before: &Self, passed: usize) -> Step {
        assert!(position < self.count());
        let pid = |view: &Self, at| view.process(at).identity.pid;

        let skipped = (passed..before.count())
            .take_while(|&at| {
                pid(before, at) <= pid(self, position) && self.kept(position, before, at, 1) == 0
            })
            .count();
        let next = passed.strict_add(skipped);
        let kept = self.kept(position, before, next, PROCESSES_MAX);
        let following = next.strict_add(kept);
        let added = (position.strict_add(kept)..self.count())
            .take_while(|&at| {
                following == before.count()
                    || (pid(self, at) <= pid(before, following)
                        && self.kept(at, before, following, 1) == 0)
            })
            .count();

        Step {
            skipped: u32_from_usize(skipped),
            kept: u32_from_usize(kept),
            added: u32_from_usize(added),
        }
    }

    /// How many processes in a row, up to `limit`, this tick holds from `position` on as the
    /// earlier one does from `passed` on.
    fn kept(&self, position: usize, before: &Self, passed: usize, limit: usize) -> usize {
        if let (Some(now), Some(earlier)) = (self.indexes, before.indexes)
            && std::ptr::eq(self.table, before.table)
        {
            let pairs = now[position..].iter().zip(&earlier[passed..]);
            return pairs
                .take(limit)
                .take_while(|(now, earlier)| now == earlier)
                .count();
        }

        (position..self.count())
            .zip(passed..before.count())
            .take(limit)
            .take_while(|&(now, earlier)| same(self.process(now), before.process(earlier)))
            .count()
    }
}

fn same(now: &Observation<'_>, earlier: &Observation<'_>) -> bool {
    now.identity == earlier.identity
        && now.coverage == earlier.coverage
        && now.count == earlier.count
        // The ticks of a decoded minute borrow the same rows, so a trim need not read them.
        && (std::ptr::eq(now.rows, earlier.rows) || now.rows == earlier.rows)
}
