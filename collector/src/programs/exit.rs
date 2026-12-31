use crate::identity::{IdentityUnavailable, ProcessCreation};

use super::{CreationError, creation_reason};

#[derive(Debug)]
pub struct ExitAcquisition {
    pub creation_before: Result<ProcessCreation, CreationError>,
    pub creation_after: Result<ProcessCreation, CreationError>,
    pub parent: Option<super::Parent>,
    /// None means unavailable numeric data; true requires that sample's nonzero exit time.
    pub exited: Option<bool>,
}

impl ExitAcquisition {
    pub const EMPTY: Self = Self {
        creation_before: Err(CreationError::NotRead),
        creation_after: Err(CreationError::NotRead),
        parent: None,
        exited: None,
    };

    pub(crate) fn bracket(&self) -> Result<ProcessCreation, IdentityUnavailable> {
        let before = self.creation_before.map_err(creation_reason)?;
        let after = self.creation_after.map_err(creation_reason)?;

        if before != after {
            return Err(IdentityUnavailable::Changed);
        }

        Ok(before)
    }

    pub fn creation(&self) -> Result<ProcessCreation, IdentityUnavailable> {
        let before = self.bracket()?;
        match self.exited {
            Some(true) => Ok(before),
            Some(false) => Err(IdentityUnavailable::Changed),
            None => Err(IdentityUnavailable::Unsupported),
        }
    }
}

/// Numeric data is retained by the caller independently of creation availability. The numeric
/// callback runs once more where the pid proves not to be held by `watched`, the unique ID of the
/// process whose exit a watch reported. Only its last run counts.
pub fn acquire_exit(
    pid: i32,
    watched: Option<u64>,
    output: &mut ExitAcquisition,
    numeric: impl FnMut() -> Option<bool>,
) {
    acquire_exit_using(
        pid,
        watched,
        output,
        super::native::read_creation_and_parent,
        numeric,
    );

    acquire_exit_report(pid, output.creation_before);
    if output.creation_after != output.creation_before {
        acquire_exit_report(pid, output.creation_after);
    }
}

/// macOS never gives a unique ID twice, and an exited process runs no other program. A pid still
/// held by the watched process after the numeric callback was held by it all through, and one that
/// nothing holds needs no second look.
fn acquire_exit_using(
    pid: i32,
    watched: Option<u64>,
    output: &mut ExitAcquisition,
    mut creation: impl FnMut(
        i32,
        bool,
        &mut Result<ProcessCreation, CreationError>,
    ) -> Option<super::Parent>,
    mut numeric: impl FnMut() -> Option<bool>,
) {
    *output = ExitAcquisition::EMPTY;
    if let Some(watched) = watched {
        output.exited = numeric();
        let parent = creation(pid, true, &mut output.creation_after);
        output.creation_before = output.creation_after;
        match output.creation_after {
            Ok(child) if child.unique_id == watched => {
                output.parent = super::Parent::stable(child, parent, parent);
                return;
            }
            Err(_) => return,
            Ok(_) => *output = ExitAcquisition::EMPTY,
        }
    }

    let before = creation(pid, true, &mut output.creation_before);
    output.exited = numeric();
    if output.creation_before.is_err() {
        return;
    }
    let after = creation(pid, true, &mut output.creation_after);
    if let Ok(child) = output.bracket() {
        output.parent = super::Parent::stable(child, before, after);
    }
}

fn acquire_exit_report(pid: i32, creation: Result<ProcessCreation, CreationError>) {
    if let Err(error @ (CreationError::Syscall(_) | CreationError::Size(_))) = creation {
        crate::diagnostics::error(format_args!(
            "collector: exit creation read pid={pid} failed: {error:?}"
        ));
    }
}

#[cfg(test)]
mod tests;
