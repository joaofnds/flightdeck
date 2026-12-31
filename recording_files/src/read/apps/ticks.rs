//! The tick of each reading of a file's owners. Most Apps of a busy Mac run through a minute and so
//! read every tick of it, and an owner whose ticks follow one another keeps the first alone.
use super::Observed;
use crate::convert::{u32_from_usize, usize_from_u32};

/// The index among a file's ticks of each owner's readings.
#[derive(Clone)]
pub(super) struct ReadingTicks {
    /// In the order of the file's keys.
    owners: Box<[OwnerTicks]>,
    /// The ticks of the owners that keep each of theirs.
    apart: Box<[u8]>,
}

#[derive(Clone, Copy)]
enum OwnerTicks {
    /// The first of ticks that follow one another.
    Following(u8),
    /// Where the owner's ticks start in `apart`.
    Apart(u32),
}

impl ReadingTicks {
    /// The ticks of `readings`, each an owner's index, its tick's and what it read, where `starts`
    /// gives where each owner's readings start, then where the last owner's end.
    pub(super) fn new(readings: &[(u32, u32, Observed)], starts: &[u32]) -> Self {
        let mut apart = Vec::new();
        let mut owners = Vec::with_capacity(starts.len());
        for bounds in starts.windows(2) {
            let owned = &readings[usize_from_u32(bounds[0])..usize_from_u32(bounds[1])];
            let follow = owned
                .windows(2)
                .all(|pair| pair[1].1 == pair[0].1.strict_add(1));
            owners.push(if follow {
                OwnerTicks::Following(owned.first().map_or(0, |&(_, tick, _)| tick_kept(tick)))
            } else {
                let start = u32_from_usize(apart.len());
                apart.extend(owned.iter().map(|&(_, tick, _)| tick_kept(tick)));
                OwnerTicks::Apart(start)
            });
        }
        Self {
            owners: owners.into_boxed_slice(),
            apart: apart.into_boxed_slice(),
        }
    }

    /// The tick of the reading at place `place` among those of owner `owner`.
    pub(super) fn at(&self, owner: usize, place: usize) -> usize {
        match self.owners[owner] {
            OwnerTicks::Following(first) => usize::from(first).strict_add(place),
            OwnerTicks::Apart(start) => {
                usize::from(self.apart[usize_from_u32(start).strict_add(place)])
            }
        }
    }

    /// How many of the `count` readings of owner `owner` come before the first whose tick is not
    /// `before`, where every reading after that one is not either.
    pub(super) fn count_before(
        &self,
        owner: usize,
        count: usize,
        before: impl Fn(usize) -> bool,
    ) -> usize {
        let (mut first, mut end) = (0, count);
        while first < end {
            let middle = first.midpoint(end); // floors, so it stays below `end`
            if before(self.at(owner, middle)) {
                first = middle.strict_add(1);
            } else {
                end = middle;
            }
        }
        first
    }

    pub(super) fn kept_bytes(&self) -> usize {
        size_of_val(&*self.owners).strict_add(size_of_val(&*self.apart))
    }
}

/// The index of one of a file's ticks in the byte it is kept in.
fn tick_kept(tick: u32) -> u8 {
    const { assert!(crate::bounds::SECONDS_MAX <= 256) };
    match u8::try_from(tick) {
        Ok(kept) => kept,
        Err(_) => unreachable!("a file holds no more ticks than a minute file may"),
    }
}
