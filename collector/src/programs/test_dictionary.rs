//! A program dictionary of a few entries and bytes, which tests fill to see what a full one
//! refuses. It takes its room when made and allocates nothing after, as the run's dictionary
//! does.
use super::ProgramDictionary;
use crate::identity::{IdentityAvailability, ProgramBytes, ProgramReference};

pub(crate) struct TestDictionary {
    /// Where each entry's names lie in `arena`: the start, the executable's length and the app
    /// path's, if any.
    entries: Vec<(usize, usize, Option<usize>)>,
    arena: Vec<u8>,
}

impl TestDictionary {
    /// A dictionary of at most `entries_max` entries and 1,024 bytes of names.
    pub(crate) fn new(entries_max: usize) -> Self {
        Self::with_bytes(entries_max, 1024)
    }

    /// A dictionary of at most `entries_max` entries and `bytes_max` bytes of names.
    pub(crate) fn with_bytes(entries_max: usize, bytes_max: usize) -> Self {
        Self {
            entries: Vec::with_capacity(entries_max),
            arena: Vec::with_capacity(bytes_max),
        }
    }

    /// The entries the dictionary holds and the bytes of their names.
    pub(crate) fn usage(&self) -> (usize, usize) {
        (self.entries.len(), self.arena.len())
    }

    /// The executable name and app path of the program `reference` names.
    pub(crate) fn program(&self, reference: ProgramReference) -> (&[u8], Option<&[u8]>) {
        let index = crate::usize_from_u32(reference.number());
        let (start, executable_length, app_length) = self.entries[index];
        let app_start = start + executable_length;
        (
            &self.arena[start..app_start],
            app_length.map(|length| &self.arena[app_start..app_start + length]),
        )
    }
}

impl ProgramDictionary for TestDictionary {
    fn intern_program(
        &mut self,
        bytes: &ProgramBytes,
        program: &mut Option<ProgramReference>,
    ) -> Result<(), IdentityAvailability> {
        for index in 0..self.entries.len() {
            let reference = ProgramReference::entry(u32::try_from(index).unwrap());
            if self.program(reference) == (bytes.executable_name, bytes.app_path) {
                *program = Some(reference);
                return Ok(());
            }
        }
        let app_path = bytes.app_path.unwrap_or_default();
        let length = bytes.executable_name.len() + app_path.len();
        let full = self.entries.len() == self.entries.capacity();
        if full || self.arena.len() + length > self.arena.capacity() {
            return Err(IdentityAvailability::Exhausted);
        }

        let start = self.arena.len();
        self.arena.extend_from_slice(bytes.executable_name);
        self.arena.extend_from_slice(app_path);
        let app_length = bytes.app_path.map(<[u8]>::len);
        crate::push_without_growing(
            &mut self.entries,
            (start, bytes.executable_name.len(), app_length),
        );
        *program = Some(ProgramReference::entry(
            u32::try_from(self.entries.len() - 1).unwrap(),
        ));
        Ok(())
    }
}
