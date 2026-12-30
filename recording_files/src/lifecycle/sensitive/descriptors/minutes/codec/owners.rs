//! Refuses a tick that holds two lists of one process, one pid or one unique ID. A minute repeats
//! each list at up to sixty ticks, so only the first use of a list hashes its process.
use std::collections::HashMap;
use std::hash::Hash;

use super::{Error, ProcessIdentity};
use crate::convert::{u32_from_usize, usize_from_u32};

#[derive(Default)]
pub(super) struct Owners {
    pids: Keys<i32>,
    unique: Keys<u64>,
    /// The number of the tick being read or written, from one.
    tick: u32,
}

impl Owners {
    pub(super) fn begin_tick(&mut self) {
        self.tick = self.tick.strict_add(1);
    }

    /// Takes the process of the next list. Lists arrive in the order of their ordinals.
    pub(super) fn add_list(&mut self, identity: &ProcessIdentity) -> Result<(), Error> {
        if identity.pid <= 0 || identity.unique_id == 0 {
            return Err(Error::Damaged);
        }

        self.pids.add(identity.pid);
        self.unique.add(identity.unique_id);
        Ok(())
    }

    /// Places the list at `ordinal` in this tick.
    pub(super) fn place(&mut self, ordinal: u32) -> Result<(), Error> {
        assert!(self.tick > 0);
        if !self.pids.place(ordinal, self.tick) || !self.unique.place(ordinal, self.tick) {
            return Err(Error::Damaged);
        }

        Ok(())
    }
}

/// Numbers each distinct key, so that lists sharing one share its last tick.
struct Keys<Key> {
    numbers: HashMap<Key, u32>,
    /// The number of each list's key, by the list's ordinal.
    lists: Vec<u32>,
    /// The last tick that held each key, by the key's number.
    ticks: Vec<u32>,
}

impl<Key> Default for Keys<Key> {
    fn default() -> Self {
        Self {
            numbers: HashMap::new(),
            lists: Vec::new(),
            ticks: Vec::new(),
        }
    }
}

impl<Key: Eq + Hash> Keys<Key> {
    fn add(&mut self, key: Key) {
        let next = u32_from_usize(self.ticks.len());
        let number = *self.numbers.entry(key).or_insert(next);
        if number == next {
            self.ticks.push(0);
        }
        self.lists.push(number);
    }

    /// Whether `tick` had yet to hold the key of the list at `ordinal`.
    fn place(&mut self, ordinal: u32, tick: u32) -> bool {
        let number = self.lists[usize_from_u32(ordinal)];
        let last = &mut self.ticks[usize_from_u32(number)];
        std::mem::replace(last, tick) != tick
    }
}
