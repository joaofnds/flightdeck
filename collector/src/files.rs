//! The collector's part of the recording's files (docs/recording-format.md): a program
//! dictionary of the run's own, which identity capture interns into in place of the ring's, and
//! the filling of each tick's second from the collector's readings. Both take their room at
//! startup and allocate nothing after (coding-style.md, Memory).
use model::programs::Program;
use recording_files::bounds::{NAME_BYTES_MAX, RUN_PROGRAMS_MAX};

use crate::programs::ProgramDictionary;
use crate::ring::{IdentityAvailability, ProgramBytes, ProgramReference};

mod fill;
pub use fill::{Room, SecondFill, facts_encode_of};

#[cfg(test)]
mod differential_tests;
#[cfg(test)]
mod tests;

/// The bytes of program names a run's dictionary holds. A run past them leaves the programs it
/// meets after unidentified, which the measurements size against the memory cap.
const ARENA_BYTES: usize = 16 * 1024 * 1024;
/// The slots of the dictionary's table, twice its entries, so a probe ends within a few.
const SLOTS: usize = 2 * RUN_PROGRAMS_MAX;
/// The entry of the program of a process whose identity was not read.
pub const UNIDENTIFIED: u32 = 0;
const NO_APP_PATH: u16 = u16::MAX;

/// An entry of the dictionary: where its names lie in the arena.
#[derive(Clone, Copy, Default)]
struct Entry {
    start: u32,
    executable_length: u16,
    app_path_length: u16,
}

/// The run's programs, each an executable name and the path of its outermost `.app` bundle,
/// numbered in the order the run met them.
pub struct FilesDictionary {
    arena: Vec<u8>,
    entries: Vec<Entry>,
    /// Each slot an entry's number plus one, or zero where empty.
    slots: Vec<u32>,
}

impl FilesDictionary {
    #[must_use]
    pub fn new() -> Self {
        let mut dictionary = Self {
            arena: Vec::with_capacity(ARENA_BYTES),
            entries: Vec::with_capacity(RUN_PROGRAMS_MAX),
            slots: vec![0; SLOTS],
        };
        let mut reference = None;
        let unidentified = ProgramBytes {
            executable_name: b"unidentified",
            app_path: None,
        };
        match dictionary.intern_program(&unidentified, &mut reference) {
            Ok(()) => {}
            Err(reason) => unreachable!("an empty dictionary takes a name: {reason:?}"),
        }
        assert_eq!(
            reference.and_then(|reference| reference.files_number()),
            Some(UNIDENTIFIED)
        );
        dictionary
    }

    /// The program of entry `number`.
    #[must_use]
    pub fn program(&self, number: u32) -> Program<'_> {
        let entry = self.entries[usize_from(number)];
        let start = usize_from(entry.start);
        let executable_end = start + usize::from(entry.executable_length);
        let app_path = (entry.app_path_length != NO_APP_PATH).then(|| {
            &self.arena[executable_end..executable_end + usize::from(entry.app_path_length)]
        });
        Program {
            executable_name: &self.arena[start..executable_end],
            app_path,
        }
    }

    /// The slot `bytes` lie in or would go in.
    fn slot_of(&self, bytes: &ProgramBytes) -> usize {
        let mut slot = usize_from_u64(hash(bytes) % u64_from(SLOTS));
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
            *program = Some(ProgramReference::files_entry(held - 1));
            return Ok(());
        }
        let length = bytes.executable_name.len() + app_path.len();
        let room = self.arena.capacity() - self.arena.len();
        if self.entries.len() == self.entries.capacity() || length > room {
            return Err(IdentityAvailability::Exhausted);
        }
        let start = u32::try_from(self.arena.len()).map_err(|_| IdentityAvailability::Exhausted)?;
        self.arena.extend_from_slice(bytes.executable_name);
        self.arena.extend_from_slice(app_path);
        let number =
            u32::try_from(self.entries.len()).map_err(|_| IdentityAvailability::Exhausted)?;
        self.entries.push(Entry {
            start,
            executable_length: u16_from(bytes.executable_name.len()),
            app_path_length: bytes
                .app_path
                .map_or(NO_APP_PATH, |path| u16_from(path.len())),
        });
        self.slots[slot] = number + 1;
        *program = Some(ProgramReference::files_entry(number));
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

fn usize_from(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn usize_from_u64(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn u64_from(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// Narrows a name's length, which `NAME_BYTES_MAX` keeps below `u16::MAX`.
fn u16_from(length: usize) -> u16 {
    const { assert!(NAME_BYTES_MAX < 65_535) };
    match u16::try_from(length) {
        Ok(narrowed) => narrowed,
        Err(error) => unreachable!("{error}"),
    }
}
