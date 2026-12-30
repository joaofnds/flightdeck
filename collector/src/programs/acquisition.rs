use crate::identity::ProcessCreation;

use super::{CreationError, PathError, Readiness, ReadinessError, path};

/// Caller-owned diagnostics. A candidate is conditional evidence, not published identity.
pub struct Acquisition {
    pub creation_before: Result<ProcessCreation, CreationError>,
    pub creation_after: Result<ProcessCreation, CreationError>,
    pub parent: Option<super::Parent>,
    pub readiness: Result<(), ReadinessError>,
    pub path: Option<Result<usize, PathError>>,
    pub candidate: bool,
    /// Whether the process is still the one whose program the caller knows, so that nothing asked
    /// for its path.
    pub known: bool,
}

impl Acquisition {
    pub const EMPTY: Self = Self {
        creation_before: Err(CreationError::NotRead),
        creation_after: Err(CreationError::NotRead),
        parent: None,
        readiness: Err(ReadinessError::NotRead),
        path: None,
        candidate: false,
        known: false,
    };

    pub(super) fn stable_creation(&self) -> Option<ProcessCreation> {
        if let (Ok(before), Ok(after)) = (self.creation_before, self.creation_after) {
            if before == after {
                return Some(before);
            }
        }

        None
    }
}

/// Makes one bounded attempt. The numeric callback always runs, even if identity fails, and
/// learns whether the process is the one `known` identifies.
/// The caller retains numeric output independently and owns the 4096-byte path scratch. A caller
/// that knows the program of the process as `known` identifies it is spared the path.
pub fn acquire(
    pid: i32,
    include_exited: bool,
    known: Option<ProcessCreation>,
    scratch: &mut [u8; 4096],
    output: &mut Acquisition,
    numeric: impl FnOnce(bool),
) {
    acquire_using(
        &mut Native,
        pid,
        include_exited,
        known,
        scratch,
        output,
        numeric,
    );
}

pub(super) trait ReadCalls {
    fn creation(
        &mut self,
        pid: i32,
        include_exited: bool,
        output: &mut Result<ProcessCreation, CreationError>,
    ) -> Option<super::Parent>;
    fn readiness(&mut self, pid: i32, output: &mut Option<Readiness>)
    -> Result<(), ReadinessError>;
    fn path(&mut self, pid: i32, scratch: &mut [u8; 4096]) -> Result<usize, PathError>;
}

pub(super) fn acquire_using(
    calls: &mut impl ReadCalls,
    pid: i32,
    include_exited: bool,
    known: Option<ProcessCreation>,
    scratch: &mut [u8; 4096],
    output: &mut Acquisition,
    numeric: impl FnOnce(bool),
) {
    *output = Acquisition::EMPTY;
    let before = calls.creation(pid, include_exited, &mut output.creation_before);
    // A later lookup could name a replacement. Only the independent reading
    // can still contribute when we cannot establish the opening identity.
    if output.creation_before.is_err() {
        numeric(false);
        return;
    }

    let mut readiness = None;
    output.known = known.is_some() && known == output.creation_before.ok();
    if !output.known {
        output.readiness = calls.readiness(pid, &mut readiness);
    }

    numeric(output.known);
    if output.readiness.is_ok() {
        output.path = Some(acquire_path(calls, pid, scratch));
    }
    let after = calls.creation(pid, include_exited, &mut output.creation_after);

    drop(readiness);
    if let Some(creation) = output.stable_creation() {
        output.parent = super::Parent::stable(creation, before, after);
        output.candidate = matches!(output.path, Some(Ok(_)));
    }
}

fn acquire_path(
    calls: &mut impl ReadCalls,
    pid: i32,
    scratch: &mut [u8; 4096],
) -> Result<usize, PathError> {
    let length = calls.path(pid, scratch)?;
    let bytes = scratch.get(..length).ok_or(PathError::TooLong)?;
    path::validate(bytes)?;
    Ok(length)
}

struct Native;

impl ReadCalls for Native {
    fn creation(
        &mut self,
        pid: i32,
        include_exited: bool,
        output: &mut Result<ProcessCreation, CreationError>,
    ) -> Option<super::Parent> {
        super::native::read_creation_and_parent(pid, include_exited, output)
    }

    fn readiness(
        &mut self,
        pid: i32,
        output: &mut Option<Readiness>,
    ) -> Result<(), ReadinessError> {
        super::acquire_readiness(pid, output)
    }

    fn path(&mut self, pid: i32, scratch: &mut [u8; 4096]) -> Result<usize, PathError> {
        super::read_path(pid, scratch)
    }
}
