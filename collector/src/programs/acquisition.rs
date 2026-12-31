use crate::identity::ProcessCreation;

use super::{CreationError, PathError, Readiness, ReadinessError, Sighting, path};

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

/// Makes one bounded attempt, and a second where the process proves not to be the one `known`
/// identifies. The numeric callback runs in each, even if identity fails, and learns whether the
/// attempt takes the process for the known one. Only its last run counts.
/// The caller retains numeric output independently and owns the 4096-byte path scratch. A caller
/// that knows the program of the process as `known` identifies it is spared the path.
pub fn acquire(
    pid: i32,
    include_exited: bool,
    known: Option<ProcessCreation>,
    scratch: &mut [u8; 4096],
    output: &mut Acquisition,
    numeric: impl FnMut(bool),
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

/// Acquires a running process as `acquire` does, with `seen`, an earlier read of it, in place of
/// the first identity read. Where another program or another process has the pid since, it makes
/// a second attempt that reads both.
pub(super) fn acquire_seen(
    pid: i32,
    seen: Sighting,
    scratch: &mut [u8; 4096],
    output: &mut Acquisition,
    numeric: impl FnMut(bool),
) {
    acquire_seen_using(&mut Native, pid, seen, scratch, output, numeric);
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
    mut numeric: impl FnMut(bool),
) {
    if let Some(known) = known {
        acquire_known(calls, pid, include_exited, known, output, &mut numeric);
        if output.known {
            return;
        }
    }

    *output = Acquisition::EMPTY;
    let parent = calls.creation(pid, include_exited, &mut output.creation_before);
    // A later lookup could name a replacement. Only the independent reading
    // can still contribute when we cannot establish the opening identity.
    let Ok(creation) = output.creation_before else {
        numeric(false);
        return;
    };

    let seen = Sighting { creation, parent };
    acquire_since(
        calls,
        (pid, include_exited),
        seen,
        scratch,
        output,
        &mut numeric,
    );
}

pub(super) fn acquire_seen_using(
    calls: &mut impl ReadCalls,
    pid: i32,
    seen: Sighting,
    scratch: &mut [u8; 4096],
    output: &mut Acquisition,
    mut numeric: impl FnMut(bool),
) {
    acquire_since(calls, (pid, false), seen, scratch, output, &mut numeric);
    if output.creation_after.is_ok() && output.creation_after != output.creation_before {
        acquire_using(calls, pid, false, None, scratch, output, numeric);
    }
}

/// Reads the process that was `seen` at the pid, and whether it is still there afterwards.
fn acquire_since(
    calls: &mut impl ReadCalls,
    (pid, include_exited): (i32, bool),
    seen: Sighting,
    scratch: &mut [u8; 4096],
    output: &mut Acquisition,
    numeric: &mut impl FnMut(bool),
) {
    *output = Acquisition::EMPTY;
    output.creation_before = Ok(seen.creation);

    let mut readiness = None;
    output.readiness = calls.readiness(pid, &mut readiness);

    numeric(false);
    if output.readiness.is_ok() {
        output.path = Some(acquire_path(calls, pid, scratch));
    }
    let after = calls.creation(pid, include_exited, &mut output.creation_after);

    drop(readiness);
    if let Some(creation) = output.stable_creation() {
        output.parent = super::Parent::stable(creation, seen.parent, after);
        output.candidate = matches!(output.path, Some(Ok(_)));
    }
}

/// macOS never gives a unique ID or a PID version twice. A process still at `known` after the
/// numeric callback was the known one all through it, and so needs no identity read before it.
fn acquire_known(
    calls: &mut impl ReadCalls,
    pid: i32,
    include_exited: bool,
    known: ProcessCreation,
    output: &mut Acquisition,
    numeric: &mut impl FnMut(bool),
) {
    *output = Acquisition::EMPTY;
    numeric(true);
    let parent = calls.creation(pid, include_exited, &mut output.creation_after);
    if output.creation_after != Ok(known) {
        return;
    }

    output.creation_before = Ok(known);
    output.parent = super::Parent::stable(known, parent, parent);
    output.known = true;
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
