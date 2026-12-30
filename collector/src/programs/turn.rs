//! When macOS is asked again for the path of a process that runs the same program on, so an App
//! moved while it runs goes by its new path from then on. The paths of one App are read in one
//! tick, so its processes take the new path together, and the Apps spread over the ticks, so no
//! tick reads the path of every process.
use crate::fnv;
use crate::identity::ProgramBytes;

/// The ticks from one read of a path to the next.
const TURNS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Turn(u64);

impl Turn {
    /// The turn a tick takes, the `tick`th of its run.
    pub(crate) fn at(tick: u64) -> Self {
        Self(tick % TURNS)
    }

    /// The turn of the App `program` counts for.
    pub(crate) fn of(program: &ProgramBytes) -> Self {
        let app = program.app_path.unwrap_or(program.executable_name);
        Self(fnv::hash([app]) % TURNS)
    }
}

#[cfg(test)]
mod tests;
