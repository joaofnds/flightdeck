//! The identity of a process and the program it runs, as the collector observes them.

/// A creation stays the same across exec; PID version changes across exec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessCreation {
    pub unique_id: u64,
    pub pid_version: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum IdentityAvailability {
    Measured = 0,
    Refused = 1,
    Gone = 2,
    Unsupported = 3,
    Changed = 4,
    Invalid = 5,
    Exhausted = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UsageAvailability {
    Measured = 0,
    Refused = 1,
    Gone = 2,
    NotApplicable = 3,
}

/// The program a process runs, by the entry the run's own program dictionary keeps its names in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProgramReference {
    entry: u32,
}

impl ProgramReference {
    /// The reference of entry `entry` of the run's program dictionary.
    #[must_use]
    pub fn entry(entry: u32) -> Self {
        Self { entry }
    }

    /// The entry of the run's program dictionary this reference names.
    #[must_use]
    pub fn number(self) -> u32 {
        self.entry
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityObservation {
    pub pid: i32,
    pub usage: UsageAvailability,
    pub identity: ProcessIdentity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessIdentity {
    Measured {
        creation: ProcessCreation,
        program: ProgramReference,
    },
    Unavailable {
        creation: Option<ProcessCreation>,
        reason: IdentityUnavailable,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum IdentityUnavailable {
    Refused = 1,
    Gone = 2,
    Unsupported = 3,
    Changed = 4,
    Invalid = 5,
    Exhausted = 6,
}

impl IdentityObservation {
    pub const EMPTY: Self = Self {
        pid: 0,
        usage: UsageAvailability::NotApplicable,
        identity: ProcessIdentity::Unavailable {
            creation: None,
            reason: IdentityUnavailable::Unsupported,
        },
    };

    #[must_use]
    pub fn creation(&self) -> Option<&ProcessCreation> {
        match &self.identity {
            ProcessIdentity::Measured { creation, .. } => Some(creation),
            ProcessIdentity::Unavailable { creation, .. } => creation.as_ref(),
        }
    }

    #[must_use]
    pub fn program(&self) -> Option<&ProgramReference> {
        match &self.identity {
            ProcessIdentity::Measured { program, .. } => Some(program),
            ProcessIdentity::Unavailable { .. } => None,
        }
    }

    #[must_use]
    pub fn availability(&self) -> IdentityAvailability {
        match self.identity {
            ProcessIdentity::Measured { .. } => IdentityAvailability::Measured,
            ProcessIdentity::Unavailable { reason, .. } => match reason {
                IdentityUnavailable::Refused => IdentityAvailability::Refused,
                IdentityUnavailable::Gone => IdentityAvailability::Gone,
                IdentityUnavailable::Unsupported => IdentityAvailability::Unsupported,
                IdentityUnavailable::Changed => IdentityAvailability::Changed,
                IdentityUnavailable::Invalid => IdentityAvailability::Invalid,
                IdentityUnavailable::Exhausted => IdentityAvailability::Exhausted,
            },
        }
    }
}

pub const PROGRAM_PATH_BYTES_MAX: usize = 4095;

/// Names are original bytes. Bundle prefixes stop at the outermost .app component.
pub struct ProgramBytes<'bytes> {
    pub executable_name: &'bytes [u8],
    pub app_path: Option<&'bytes [u8]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramBytesError {
    ExecutableBytes,
    ExecutableBasename,
    AppBytes,
    AppPath,
    AppOutermost,
}

impl ProgramBytes<'_> {
    /// Validates the retained byte contract shared by live and saved identity readers.
    pub fn validate(&self) -> Result<(), ProgramBytesError> {
        if self.executable_name.is_empty() {
            return Err(ProgramBytesError::ExecutableBytes);
        }

        if self.executable_name.len() > PROGRAM_PATH_BYTES_MAX {
            return Err(ProgramBytesError::ExecutableBytes);
        }

        if validate_contains_either(self.executable_name, 0, b'/') {
            return Err(if self.executable_name.contains(&0) {
                ProgramBytesError::ExecutableBytes
            } else {
                ProgramBytesError::ExecutableBasename
            });
        }

        if let Some(path) = self.app_path {
            if path.len() > PROGRAM_PATH_BYTES_MAX {
                return Err(ProgramBytesError::AppBytes);
            }

            if !path.starts_with(b"/") {
                return Err(ProgramBytesError::AppPath);
            }

            if !path.ends_with(b".app") {
                return Err(ProgramBytesError::AppPath);
            }

            validate_app_bytes(path)?;
        }

        Ok(())
    }
}

/// How many bytes `validate` compares at once before it may stop at a refused one.
const VALIDATE_CHUNK_BYTES: usize = 64;

/// A chunk's comparisons have no exit between them, so the compiler makes them one wide comparison,
/// and one pass looks for both bytes. Recovering the most rows a recording retains validates up to
/// 8190 bytes for each row, and that recovery has a 30-second deadline.
fn validate_contains_either(bytes: &[u8], first: u8, second: u8) -> bool {
    bytes.chunks(VALIDATE_CHUNK_BYTES).any(|chunk| {
        chunk.iter().fold(0, |found, byte| {
            found | u8::from(*byte == first) | u8::from(*byte == second)
        }) != 0
    })
}

/// Refuses a zero byte, which outranks a nested bundle wherever each falls, and a component other
/// than the last that ends in .app, which is to say a slash follows it.
fn validate_app_bytes(path: &[u8]) -> Result<(), ProgramBytesError> {
    let mut nested = false;
    for (chunk_index, chunk) in path.chunks(VALIDATE_CHUNK_BYTES).enumerate() {
        if validate_contains_either(chunk, 0, b'/') {
            let start = chunk_index * VALIDATE_CHUNK_BYTES;
            for (index, byte) in chunk.iter().enumerate() {
                if *byte == 0 {
                    return Err(ProgramBytesError::AppBytes);
                }

                if *byte == b'/' && path[..start + index].ends_with(b".app") {
                    nested = true;
                }
            }
        }
    }

    if nested {
        return Err(ProgramBytesError::AppOutermost);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate_name(executable_name: &[u8]) -> Result<(), ProgramBytesError> {
        ProgramBytes {
            executable_name,
            app_path: None,
        }
        .validate()
    }

    fn validate_app(app_path: &[u8]) -> Result<(), ProgramBytesError> {
        ProgramBytes {
            executable_name: b"name",
            app_path: Some(app_path),
        }
        .validate()
    }

    fn validate_app_fill(length: usize) -> Vec<u8> {
        let mut path = vec![b'a'; length];
        path[0] = b'/';
        path[length - 4..].copy_from_slice(b".app");
        path
    }

    #[test]
    fn validate_refuses_each_forbidden_name_byte_at_every_offset_and_length() {
        // Goal: no offset of a name, in any length of its field, escapes the scans for its bytes.
        // Method: place each forbidden byte at every offset of a maximum name and last in shorter
        // ones.
        let clean = vec![b'n'; PROGRAM_PATH_BYTES_MAX];
        assert_eq!(validate_name(&clean), Ok(()));
        for offset in 0..PROGRAM_PATH_BYTES_MAX {
            let mut name = clean.clone();
            name[offset] = 0;
            assert_eq!(
                validate_name(&name),
                Err(ProgramBytesError::ExecutableBytes)
            );
            name[offset] = b'/';
            assert_eq!(
                validate_name(&name),
                Err(ProgramBytesError::ExecutableBasename)
            );
        }
        for length in 1..=256 {
            let mut name = clean[..length].to_vec();
            assert_eq!(validate_name(&name), Ok(()));
            name[length - 1] = 0;
            assert_eq!(
                validate_name(&name),
                Err(ProgramBytesError::ExecutableBytes)
            );
            name[length - 1] = b'/';
            assert_eq!(
                validate_name(&name),
                Err(ProgramBytesError::ExecutableBasename)
            );
        }
        assert_eq!(
            validate_name(b"/\0"),
            Err(ProgramBytesError::ExecutableBytes)
        );
    }

    #[test]
    fn validate_refuses_each_forbidden_app_byte_at_every_offset_and_length() {
        // Goal: no offset of an app path escapes the scans for a zero byte or a nested bundle.
        // Method: place a zero and a nested .app component at every offset, a plain slash too, and
        // a zero before the .app of shorter paths.
        let clean = validate_app_fill(PROGRAM_PATH_BYTES_MAX);
        assert_eq!(validate_app(&clean), Ok(()));
        let nested_end = PROGRAM_PATH_BYTES_MAX - 4;
        for offset in 1..nested_end {
            let mut path = clean.clone();
            path[offset] = 0;
            assert_eq!(
                validate_app(&path),
                Err(ProgramBytesError::AppBytes),
                "a zero at {offset}"
            );
            path[offset] = b'/';
            assert_eq!(validate_app(&path), Ok(()), "a slash at {offset}");
        }
        for offset in 1..=nested_end - 5 {
            let mut path = clean.clone();
            path[offset..offset + 5].copy_from_slice(b".app/");
            assert_eq!(
                validate_app(&path),
                Err(ProgramBytesError::AppOutermost),
                "a nested bundle at {offset}"
            );
            path[offset + 4] = b'x';
            assert_eq!(validate_app(&path), Ok(()), "a bundle's name at {offset}");
            path[offset + 4] = 0;
            assert_eq!(
                validate_app(&path),
                Err(ProgramBytesError::AppBytes),
                "a zero after .app at {offset}"
            );
        }
        assert_eq!(validate_app(&validate_app_fill(5)), Ok(()));
        for length in 6..=256 {
            let mut path = validate_app_fill(length);
            assert_eq!(validate_app(&path), Ok(()), "a path of {length} bytes");
            path[length - 5] = 0;
            assert_eq!(
                validate_app(&path),
                Err(ProgramBytesError::AppBytes),
                "a zero before the .app of {length} bytes"
            );
        }
        assert_eq!(
            validate_app(b"/.app/.app"),
            Err(ProgramBytesError::AppOutermost)
        );
        assert_eq!(
            validate_app(b"/.app/\0.app"),
            Err(ProgramBytesError::AppBytes)
        );
        let mut nested_then_zero = clean.clone();
        nested_then_zero[1..6].copy_from_slice(b".app/");
        nested_then_zero[VALIDATE_CHUNK_BYTES * 2] = 0;
        assert_eq!(
            validate_app(&nested_then_zero),
            Err(ProgramBytesError::AppBytes)
        );
        assert_eq!(validate_app(b"/a.app.app"), Ok(()));
    }
}
