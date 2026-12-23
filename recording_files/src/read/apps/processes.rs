//! A process as an owner of its own readings.
use super::RankedOwner;
use crate::apps::KeyKind;
use crate::second::ProcessIdentity;

/// The process an owner is, while it ran one program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerProcess<'key> {
    pub pid: i32,
    /// Empty where macOS gave no program of the process.
    pub executable_name: &'key [u8],
}

/// The bytes of a key before its executable's name: the boot, the kernel's unique ID, the start
/// and the pid.
const IDENTITY_BYTES: usize = 16 + 8 + 8 + 4;

/// The key of the process `identity` names in boot `boot` while it ran the executable `name`.
/// One pid names many processes over a week, and one unique ID one process in a boot. Where macOS
/// gave no unique ID, the start keeps two processes of one pid apart.
pub(super) fn process_key(
    boot: u128,
    identity: &ProcessIdentity,
    name: &[u8],
) -> (KeyKind, Vec<u8>) {
    let start = if identity.unique_id == 0 {
        identity.start_awake_ns
    } else {
        0
    };
    let mut key = Vec::with_capacity(IDENTITY_BYTES.strict_add(name.len()));
    key.extend(boot.to_be_bytes());
    key.extend(identity.unique_id.to_be_bytes());
    key.extend(start.to_be_bytes());
    key.extend(identity.pid.to_be_bytes());
    assert_eq!(key.len(), IDENTITY_BYTES);
    key.extend(name);
    (KeyKind::Process, key)
}

impl<'key> OwnerProcess<'key> {
    /// The process an owner's key names, none where it names an App, an executable, or what macOS
    /// gives of the processes it refuses.
    #[must_use]
    pub fn of(kind: KeyKind, key: &'key [u8]) -> Option<Self> {
        if kind != KeyKind::Process {
            return None;
        }
        let (identity, executable_name) = key.split_at(IDENTITY_BYTES);
        let Some(pid) = identity.last_chunk() else {
            unreachable!("the pid ends the identity");
        };
        Some(Self {
            pid: i32::from_be_bytes(*pid),
            executable_name,
        })
    }
}

impl RankedOwner {
    /// The process this owner is, as `OwnerProcess::of` reads its key.
    #[must_use]
    pub fn process(&self) -> Option<OwnerProcess<'_>> {
        OwnerProcess::of(self.kind, &self.key)
    }
}

#[cfg(test)]
mod tests;
