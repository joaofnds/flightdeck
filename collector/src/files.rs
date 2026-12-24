//! The collector's part of the recording's files (docs/recording-format.md): a program
//! dictionary of the run's own, which identity capture interns into, and the filling of each
//! tick's second from the collector's readings. Both take their room at startup and allocate
//! nothing after (coding-style.md, Memory).
use model::programs::Program;
use recording_files::bounds::{NAME_BYTES_MAX, RUN_PROGRAMS_MAX};
use recording_files::second::{PROGRAM_UNREAD, Second};

use crate::identity::{IdentityAvailability, ProgramBytes, ProgramReference};
use crate::programs::ProgramDictionary;

#[cfg(any(test, feature = "incident-probe"))]
pub mod events;
mod exit;
mod fill;
#[cfg(any(test, feature = "incident-probe"))]
pub(crate) mod journal;
pub use crate::tracker::FinalCPUUnavailable;
pub use exit::{ExitCPU, FinalCPU, TimeOverflow};
pub mod told;
pub use fill::{Image, Lifetime, Observation, Room, SecondFill, Source, facts_encode_of};

#[cfg(test)]
pub(crate) mod tests;

/// The run keeps recently named programs and those still needed by a pending exit.
/// When they fill the arena, new names are explicitly unavailable.
const ARENA_BYTES: usize = 16 * 1024 * 1024;
/// The slots of the dictionary's table, twice its entries, so a probe ends within a few.
const SLOTS: usize = 2 * RUN_PROGRAMS_MAX;
const NO_APP_PATH: u16 = u16::MAX;

// Every offset into the arena is below its size, so a `u32` holds it.
const _: () = assert!(ARENA_BYTES <= 1 << 32);

/// An entry of the dictionary: where its names lie in the arena, whether it holds a program, and
/// whether a read named it since the last reclaim.
#[derive(Clone, Copy, Default)]
struct Entry {
    start: u32,
    executable_length: u16,
    app_path_length: u16,
    held: bool,
    named: bool,
}

impl Entry {
    fn length(self) -> usize {
        let app_path = if self.app_path_length == NO_APP_PATH {
            0
        } else {
            usize::from(self.app_path_length)
        };
        usize::from(self.executable_length) + app_path
    }
}

/// The run's programs, each an executable name and the path of its outermost `.app` bundle,
/// numbered for the open files to name, and reclaimed at each new open file, whose program table
/// starts empty, so the dictionary holds the programs the run names now rather than every
/// program it has met.
pub struct FilesDictionary {
    arena: Vec<u8>,
    entries: Vec<Entry>,
    /// Each slot an entry's number plus one, or zero where empty.
    slots: Vec<u32>,
    /// The numbers of entries a reclaim freed, which interning takes before new ones.
    free: Vec<u32>,
    /// The held entries in order of where their names lie, which a reclaim moves down.
    order: Vec<u32>,
}

impl FilesDictionary {
    #[must_use]
    pub fn new() -> Self {
        Self {
            arena: Vec::with_capacity(ARENA_BYTES),
            entries: Vec::with_capacity(RUN_PROGRAMS_MAX),
            slots: vec![0; SLOTS],
            free: Vec::with_capacity(RUN_PROGRAMS_MAX),
            order: Vec::with_capacity(RUN_PROGRAMS_MAX),
        }
    }

    /// The bytes of names the dictionary has room for, which never grow.
    #[cfg(test)]
    fn arena_capacity(&self) -> usize {
        self.arena.capacity()
    }

    /// The program of entry `number`.
    #[must_use]
    pub fn program(&self, number: u32) -> Program<'_> {
        let entry = self.entries[crate::usize_from_u32(number)];
        assert!(
            entry.held,
            "a second names only programs the dictionary holds"
        );
        let start = crate::usize_from_u32(entry.start);
        let executable_end = start + usize::from(entry.executable_length);
        let app_path = (entry.app_path_length != NO_APP_PATH).then(|| {
            &self.arena[executable_end..executable_end + usize::from(entry.app_path_length)]
        });
        Program {
            executable_name: &self.arena[start..executable_end],
            app_path,
        }
    }

    /// Called once on changing open files, after draining the tick. Keep new file and
    /// outstanding history references. The `named` flag also protects programs a notice
    /// interned since the drain, until the next tick can include them in its own file.
    pub fn reclaim(&mut self, second: &Second, fill: &SecondFill) {
        self.reclaim_with(second, fill, std::iter::empty());
    }

    pub(crate) fn reclaim_with(
        &mut self,
        second: &Second,
        fill: &SecondFill,
        unread: impl Iterator<Item = u32>,
    ) {
        let programs = second.processes.iter().map(|process| process.program);
        let programs = programs.chain(second.events.iter().map(|event| event.program));
        let programs = programs.chain(second.coalitions.iter().map(|row| row.program));
        let programs = programs.chain(fill.retained_programs()).chain(unread);
        for program in programs.filter(|&program| program != PROGRAM_UNREAD) {
            let entry = &mut self.entries[crate::usize_from_u32(program)];
            assert!(entry.held);
            entry.named = true;
        }
        self.order.clear();
        for (number, entry) in self.entries.iter_mut().enumerate() {
            if entry.held && !entry.named {
                entry.held = false;
                self.free.push(u32_from(number));
            } else if entry.held {
                self.order.push(u32_from(number));
            }
            entry.named = false;
        }
        assert!(self.free.len() <= self.free.capacity());
        self.reclaim_compact();
        self.reclaim_slots();
    }

    /// Moves the names of the held entries down the arena, in order of where they lie, so the
    /// room freed entries took is whole again.
    fn reclaim_compact(&mut self) {
        let entries = &self.entries;
        self.order
            .sort_unstable_by_key(|&number| entries[crate::usize_from_u32(number)].start);
        let mut end = 0_usize;
        for &number in &self.order {
            let entry = &mut self.entries[crate::usize_from_u32(number)];
            let start = crate::usize_from_u32(entry.start);
            let length = entry.length();
            assert!(end <= start);
            self.arena.copy_within(start..start + length, end);
            entry.start = u32_from(end);
            end += length;
        }
        self.arena.truncate(end);
    }

    /// Puts each held entry back in the table, which holds no freed one after.
    fn reclaim_slots(&mut self) {
        self.slots.fill(0);
        for index in 0..self.order.len() {
            let number = self.order[index];
            let program = self.program(number);
            let bytes = ProgramBytes {
                executable_name: program.executable_name,
                app_path: program.app_path,
            };
            let slot = self.slot_of(&bytes);
            assert_eq!(self.slots[slot], 0);
            self.slots[slot] = number + 1;
        }
    }

    /// The slot `bytes` lie in or would go in.
    fn slot_of(&self, bytes: &ProgramBytes) -> usize {
        let mut slot = usize_from_u64(hash(bytes) % crate::u64_from_usize(SLOTS));
        for _probe in 0..SLOTS {
            let held = self.slots[slot];
            if held == 0 || same_program(&self.program(held - 1), bytes) {
                return slot;
            }
            slot = (slot + 1) % SLOTS;
        }
        unreachable!("the table holds twice the entries it may hold");
    }
}

impl Default for FilesDictionary {
    fn default() -> Self {
        Self::new()
    }
}

impl ProgramDictionary for FilesDictionary {
    fn intern_program(
        &mut self,
        bytes: &ProgramBytes,
        program: &mut Option<ProgramReference>,
    ) -> Result<(), IdentityAvailability> {
        let app_path = bytes.app_path.unwrap_or_default();
        if bytes.executable_name.len() > NAME_BYTES_MAX || app_path.len() > NAME_BYTES_MAX {
            return Err(IdentityAvailability::Invalid);
        }
        let slot = self.slot_of(bytes);
        let held = self.slots[slot];
        if held != 0 {
            self.entries[crate::usize_from_u32(held - 1)].named = true;
            *program = Some(ProgramReference::entry(held - 1));
            return Ok(());
        }
        let length = bytes.executable_name.len() + app_path.len();
        let room = self.arena.capacity() - self.arena.len();
        let numbers_left = self.free.len() + (self.entries.capacity() - self.entries.len());
        if numbers_left == 0 || length > room {
            return Err(IdentityAvailability::Exhausted);
        }
        let entry = Entry {
            start: u32_from(self.arena.len()),
            executable_length: u16_from(bytes.executable_name.len()),
            app_path_length: bytes
                .app_path
                .map_or(NO_APP_PATH, |path| u16_from(path.len())),
            held: true,
            named: true,
        };
        self.arena.extend_from_slice(bytes.executable_name);
        self.arena.extend_from_slice(app_path);
        let number = if let Some(number) = self.free.pop() {
            self.entries[crate::usize_from_u32(number)] = entry;
            number
        } else {
            crate::push_without_growing(&mut self.entries, entry);
            u32_from(self.entries.len() - 1)
        };
        self.slots[slot] = number + 1;
        *program = Some(ProgramReference::entry(number));
        Ok(())
    }
}

fn same_program(program: &Program<'_>, bytes: &ProgramBytes) -> bool {
    program.executable_name == bytes.executable_name && program.app_path == bytes.app_path
}

/// FNV-1a over the executable name, a separator and the app path.
fn hash(bytes: &ProgramBytes) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let separator: &[u8] = if bytes.app_path.is_some() {
        b"\xff"
    } else {
        b"\xfe"
    };
    for part in [
        bytes.executable_name,
        separator,
        bytes.app_path.unwrap_or_default(),
    ] {
        for &byte in part {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// Narrows `value`, the slot of a hash below `SLOTS`.
fn usize_from_u64(value: u64) -> usize {
    match usize::try_from(value) {
        Ok(narrowed) => narrowed,
        Err(error) => unreachable!("{error}"),
    }
}

/// Narrows an entry's number or an arena offset, which `RUN_PROGRAMS_MAX` and `ARENA_BYTES` keep
/// within a `u32`.
fn u32_from(value: usize) -> u32 {
    match u32::try_from(value) {
        Ok(narrowed) => narrowed,
        Err(error) => unreachable!("{error}"),
    }
}

/// Narrows a name's length, which `NAME_BYTES_MAX` keeps below `u16::MAX`.
fn u16_from(length: usize) -> u16 {
    const { assert!(NAME_BYTES_MAX < 65_535) };
    match u16::try_from(length) {
        Ok(narrowed) => narrowed,
        Err(error) => unreachable!("{error}"),
    }
}
