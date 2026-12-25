//! A process as an owner of its own readings.
use super::RankedOwner;
use crate::apps::KeyKind;
use crate::second::ProcessIdentity;

/// The process an owner is, while it ran one program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerProcess<'key> {
    pub boot: u128,
    /// The kernel's ID of the process in its boot, zero where macOS gave none.
    pub unique_id: u64,
    pub pid: i32,
    /// Empty where macOS gave no program of the process.
    pub executable_name: &'key [u8],
}

/// The bytes of a key before its executable's name: the boot, the kernel's unique ID, the start
/// and the pid.
const IDENTITY_BYTES: usize = 16 + 8 + 8 + 4;

/// The key of the process `identity` names in boot `boot` while it ran the executable `name`.
pub(in super::super) fn process_key(
    boot: u128,
    identity: &ProcessIdentity,
    name: &[u8],
) -> (KeyKind, Vec<u8>) {
    ProcessNamed::new(identity, name).key(boot)
}

/// What names a process in the key that ranks it, but for its boot, in the order the bytes of the
/// key keep it. One pid names many processes over a week, and one unique ID one process in a boot.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in super::super) struct ProcessNamed<'name> {
    unique_id: u64,
    /// Keeps two processes of one pid apart where macOS gave no unique ID, and is zero where it
    /// gave one.
    start_awake_ns: u64,
    pid: u32,
    executable_name: &'name [u8],
}

impl<'name> ProcessNamed<'name> {
    /// The process of `identity` while it ran the executable `executable_name`.
    pub(in super::super) fn new(identity: &ProcessIdentity, executable_name: &'name [u8]) -> Self {
        Self {
            unique_id: identity.unique_id,
            start_awake_ns: if identity.unique_id == 0 {
                identity.start_awake_ns
            } else {
                0
            },
            pid: identity.pid.cast_unsigned(),
            executable_name,
        }
    }

    /// The key of this process in boot `boot`.
    pub(in super::super) fn key(self, boot: u128) -> (KeyKind, Vec<u8>) {
        let length = IDENTITY_BYTES.strict_add(self.executable_name.len());
        let mut key = Vec::with_capacity(length);
        key.extend(boot.to_be_bytes());
        key.extend(self.unique_id.to_be_bytes());
        key.extend(self.start_awake_ns.to_be_bytes());
        key.extend(self.pid.to_be_bytes());
        assert_eq!(key.len(), IDENTITY_BYTES);
        key.extend(self.executable_name);
        (KeyKind::Process, key)
    }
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
        let (Some((boot, rest)), Some(pid)) = (identity.split_first_chunk(), identity.last_chunk())
        else {
            unreachable!("the boot begins the identity and the pid ends it");
        };
        let Some(unique_id) = rest.first_chunk() else {
            unreachable!("the unique ID follows the boot");
        };
        Some(Self {
            boot: u128::from_be_bytes(*boot),
            unique_id: u64::from_be_bytes(*unique_id),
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
