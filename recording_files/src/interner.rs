//! A table that numbers keys in the order a file first names them, with room fixed at startup,
//! so interning a process or a coalition each second allocates nothing. It undoes the keys of a
//! second whose write failed, so the file and the table stay in step.
use crate::convert::{u32_from_usize, usize_from_u32, usize_from_u64};

#[cfg(test)]
mod tests;

/// A key the table numbers.
pub trait Key: Copy + Eq {
    fn hash(self) -> u64;
}

impl Key for u64 {
    fn hash(self) -> u64 {
        // The multiplier of Fibonacci hashing, 2^64 over the golden ratio, spreads keys that
        // differ in their low bits, such as consecutive coalition ids.
        self.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(29)
    }
}

impl Key for (u64, i32) {
    fn hash(self) -> u64 {
        Key::hash(self.0 ^ u64::from(self.1.cast_unsigned()).rotate_left(40))
    }
}

#[derive(Clone, Copy)]
struct Slot<K> {
    key: K,
    /// The key's number plus one, zero where the slot is empty.
    number: u32,
}

pub struct Interner<K: Key> {
    slots: Vec<Slot<K>>,
    count: usize,
    count_max: usize,
    /// The slots filled since the last `mark`, in the order they were filled.
    since_mark: Vec<usize>,
}

/// What `intern` found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interned {
    /// The key had this number already.
    Known(u32),
    /// The key is new and now has this number.
    New(u32),
    /// The key is new and the table is full.
    Full,
}

impl<K: Key> Interner<K> {
    /// A table for at most `count_max` keys, of which at most `marked_max` come between two
    /// marks. `empty` fills the slots and is never looked at.
    #[must_use]
    pub fn new(count_max: usize, marked_max: usize, empty: K) -> Self {
        assert!(count_max > 0);
        assert!(count_max < usize_from_u32(u32::MAX));
        let slot_count = count_max.strict_mul(2).next_power_of_two();
        Self {
            slots: vec![
                Slot {
                    key: empty,
                    number: 0
                };
                slot_count
            ],
            count: 0,
            count_max,
            since_mark: Vec::with_capacity(marked_max),
        }
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.count
    }

    /// Gives `key` its number, a new one where the table has not met it.
    pub fn intern(&mut self, key: K) -> Interned {
        let mask = self.slots.len().strict_sub(1);
        let start = usize_from_u64(key.hash()) & mask;
        for probe in 0..self.slots.len() {
            let position = start.strict_add(probe) & mask;
            let slot = self.slots[position];
            if slot.number == 0 {
                if self.count == self.count_max
                    || self.since_mark.len() == self.since_mark.capacity()
                {
                    return Interned::Full;
                }
                let number = u32_from_usize(self.count);
                self.slots[position] = Slot {
                    key,
                    number: number.strict_add(1),
                };
                self.count = self.count.strict_add(1);
                self.since_mark.push(position);
                return Interned::New(number);
            }
            if slot.key == key {
                return Interned::Known(slot.number.strict_sub(1));
            }
        }
        unreachable!("a table at most half full always has an empty slot")
    }

    /// Starts a second: the keys numbered after this can be undone.
    pub fn mark(&mut self) {
        self.since_mark.clear();
    }

    /// Forgets the keys numbered since the last mark. With linear probing, emptying the slots in
    /// the reverse of the order they were filled leaves every slot as it was at the mark, since
    /// each was empty when filled.
    pub fn undo(&mut self) {
        while let Some(position) = self.since_mark.pop() {
            assert!(self.slots[position].number > 0);
            self.slots[position].number = 0;
            self.count = self.count.strict_sub(1);
        }
    }

    /// Forgets every key, for a new file.
    pub fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.number = 0;
        }
        self.count = 0;
        self.since_mark.clear();
    }
}
