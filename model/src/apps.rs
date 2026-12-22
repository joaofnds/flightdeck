//! The App rule: whether a process's App takes what the process spent between two ticks of one
//! collector run.

/// A process's creation as the kernel numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Creation {
    pub unique_id: u64,
    /// Grows when the process runs another program.
    pub pid_version: i32,
}

/// Why a process's program was not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramUnavailable {
    /// macOS refused the read.
    Refused,
    /// The process exited before the read.
    Gone,
    /// macOS gave no answer the collector could use, or the call failed.
    Unsupported,
    /// The process ran another program between the readings that would name it.
    Changed,
    /// The kernel's answer was not of the size the collector reads.
    Invalid,
    /// The run's program dictionary was full.
    Exhausted,
}

/// Why no App takes what a process spent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// The process ran another program, so its usage cannot be split between the two.
    Exec,
    /// The process's program could not be read.
    Program,
}

/// A process's creation and program as one tick read them, which the App rule compares across
/// two ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgramRead {
    pub creation: Option<Creation>,
    /// The program's entry, none where it was not read.
    pub program: Option<u32>,
}

/// Why no App takes what a process spent from `previous`, its read at the tick before where
/// that tick holds one, to `selected`, none where its App takes it: its program was not read,
/// or it ran another program at the tick before, which an exec makes.
#[must_use]
pub fn derive_app_attribution(
    previous: Option<&ProgramRead>,
    selected: &ProgramRead,
) -> Option<Unavailable> {
    if selected.program.is_none() {
        return Some(Unavailable::Program);
    }
    match previous {
        Some(previous) if !derive_same_program(previous, selected) => Some(Unavailable::Exec),
        Some(_) | None => None,
    }
}

/// Whether the process ran one program at both ticks, which its pid version and its program
/// tell.
fn derive_same_program(previous: &ProgramRead, selected: &ProgramRead) -> bool {
    if previous.creation != selected.creation {
        return false;
    }
    let Some(program) = selected.program else {
        return false;
    };
    previous.program == Some(program)
}

#[cfg(test)]
mod tests;
