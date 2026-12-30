//! Refuses a tick that holds one process, one pid or one unique ID twice. Only an entry new to the
//! minute hashes its process, since a tick names what it keeps of the tick before by number.
use std::collections::HashMap;
use std::hash::Hash;

use super::{Error, ProcessIdentity};
use crate::convert::{u32_from_usize, usize_from_u32};

#[derive(Default)]
pub(super) struct Owners {
    pids: Keys<i32>,
    unique: Keys<u64>,
}

impl Owners {
    /// The number the next entry gets.
    pub(super) fn next(&self) -> u32 {
        u32_from_usize(self.pids.entries.len())
    }

    /// Numbers an entry, which no tick holds yet.
    pub(super) fn add(&mut self, identity: &ProcessIdentity) -> Result<u32, Error> {
        if identity.pid <= 0 || identity.unique_id == 0 {
            return Err(Error::Damaged);
        }

        let entry = self.next();
        self.pids.add(identity.pid);
        self.unique.add(identity.unique_id);
        Ok(entry)
    }

    pub(super) fn release(&mut self, entry: u32) {
        self.pids.release(entry);
        self.unique.release(entry);
    }

    pub(super) fn hold(&mut self, entry: u32) -> Result<(), Error> {
        if !self.pids.hold(entry) || !self.unique.hold(entry) {
            return Err(Error::Damaged);
        }

        Ok(())
    }
}

/// Numbers each distinct key, so that entries sharing one share whether it is held.
struct Keys<Key> {
    numbers: HashMap<Key, u32>,
    /// The number of each entry's key, by the entry's number.
    entries: Vec<u32>,
    /// Whether the tick holds each key, by the key's number.
    held: Vec<bool>,
}

impl<Key> Default for Keys<Key> {
    fn default() -> Self {
        Self {
            numbers: HashMap::new(),
            entries: Vec::new(),
            held: Vec::new(),
        }
    }
}

impl<Key: Eq + Hash> Keys<Key> {
    fn add(&mut self, key: Key) {
        let next = u32_from_usize(self.held.len());
        let number = *self.numbers.entry(key).or_insert(next);
        if number == next {
            self.held.push(false);
        }
        self.entries.push(number);
    }

    fn release(&mut self, entry: u32) {
        *self.of(entry) = false;
    }

    /// Whether the key of `entry` was free.
    fn hold(&mut self, entry: u32) -> bool {
        !std::mem::replace(self.of(entry), true)
    }

    fn of(&mut self, entry: u32) -> &mut bool {
        let number = self.entries[usize_from_u32(entry)];
        &mut self.held[usize_from_u32(number)]
    }
}
