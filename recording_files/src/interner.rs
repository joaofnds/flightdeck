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

/// The table's room is taken at startup and touched only as keys fill it: the slots are zeroed
/// memory, which macOS gives untouched, and the keys and the slots they fill are lists with room
/// for every key, so a file of a thousand processes touches the pages of a thousand keys and not
/// of the most a file holds.
pub struct Interner<K: Key> {
    /// Each slot's key's number plus one, zero where the slot is empty.
    slots: Vec<u32>,
    /// Each key, by its number.
    keys: Vec<K>,
    /// The slot each key fills, by its number.
    filled: Vec<u32>,
    count_max: usize,
    /// The keys numbered at the last mark, and the most numbered between two marks.
    count_at_mark: usize,
    marked_max: usize,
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

/// An interner's room: the most keys it holds, and the most of them between two marks.
#[derive(Clone, Copy, Debug)]
pub struct InternerRoom {
    pub count_max: usize,
    pub marked_max: usize,
}

impl<K: Key> Interner<K> {
    /// A table for at most `room.count_max` keys, of which at most `room.marked_max` come
    /// between two marks.
    #[must_use]
    pub fn new(room: InternerRoom) -> Self {
        let InternerRoom {
            count_max,
            marked_max,
        } = room;
        assert!(count_max > 0);
        assert!(count_max < usize_from_u32(u32::MAX));
        let slot_count = count_max.strict_mul(2).next_power_of_two();
        Self {
            slots: vec![0; slot_count],
            keys: Vec::with_capacity(count_max),
            filled: Vec::with_capacity(count_max),
            count_max,
            count_at_mark: 0,
            marked_max,
        }
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.keys.len()
    }

    /// Gives `key` its number, a new one where the table has not met it.
    pub fn intern(&mut self, key: K) -> Interned {
        let mask = self.slots.len().strict_sub(1);
        let start = usize_from_u64(key.hash()) & mask;
        for probe in 0..self.slots.len() {
            let position = start.strict_add(probe) & mask;
            let slot = self.slots[position];
            if slot == 0 {
                let marked = self.keys.len().strict_sub(self.count_at_mark);
                if self.keys.len() == self.count_max || marked == self.marked_max {
                    return Interned::Full;
                }
                let number = u32_from_usize(self.keys.len());
                self.slots[position] = number.strict_add(1);
                self.keys.push(key);
                self.filled.push(u32_from_usize(position));
                return Interned::New(number);
            }
            let number = slot.strict_sub(1);
            if self.keys[usize_from_u32(number)] == key {
                return Interned::Known(number);
            }
        }
        unreachable!("a table at most half full always has an empty slot")
    }

    /// Starts a second: the keys numbered after this can be undone.
    pub fn mark(&mut self) {
        self.count_at_mark = self.keys.len();
    }

    /// Forgets the keys numbered since the last mark. With linear probing, emptying the slots in
    /// the reverse of the order they were filled leaves every slot as it was at the mark, since
    /// each was empty when filled.
    pub fn undo(&mut self) {
        self.forget_after(self.count_at_mark);
    }

    /// Forgets every key, for a new file, touching only the slots keys filled.
    pub fn clear(&mut self) {
        self.forget_after(0);
        self.count_at_mark = 0;
    }

    /// Forgets the keys numbered from `count` on, the newest first.
    fn forget_after(&mut self, count: usize) {
        assert!(count <= self.keys.len());
        assert_eq!(self.filled.len(), self.keys.len());
        for number in (count..self.keys.len()).rev() {
            let position = usize_from_u32(self.filled[number]);
            assert!(self.slots[position] > 0);
            self.slots[position] = 0;
        }
        self.keys.truncate(count);
        self.filled.truncate(count);
    }
}
