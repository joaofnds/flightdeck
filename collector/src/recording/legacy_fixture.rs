//! A recording an older version wrote, beside where the files writer keeps its own, for the
//! tests of the handoff and of the deletion that follows it.
use std::path::PathBuf;

use recording_files::retention::ClockReading;

use super::{Identity, age, format, identity_text, private, random_identity, tree};

pub(super) struct Legacy {
    pub old: PathBuf,
    pub files: PathBuf,
    /// An hour after the recording's first reading.
    pub now: ClockReading,
}

/// Makes the recording in its own scratch directory, keeping a one-minute period, with the
/// identity file of migration `protocol` 3 or 4.
pub(super) fn legacy(protocol: u32) -> Legacy {
    let parent = scratch::directory().join(identity_text(random_identity().unwrap()).to_string());
    private::create_private_dir(&parent).unwrap();
    let old = parent.join("flightdeck.recording");
    private::create_private_dir(&old).unwrap();
    let identity = Identity([1, 2]);
    if protocol == 4 {
        format::create(&old, identity).unwrap();
    } else {
        let text = format!(
            "flightdeck-recording-1\n00000003\n00000003\n{}\n",
            identity_text(identity)
        );
        private::atomic_write(&old, "identity", text.as_bytes()).unwrap();
    }
    let mut now = age::fixture(&old);
    for name in tree::DIRECTORIES {
        if name != "retired" {
            private::create_private_dir(&old.join(name)).unwrap();
        }
    }
    now.continuous_ns += 3_600_000_000_000;
    for (name, kind) in [
        ("foreground", 1_u32),
        ("maintenance", 2),
        ("namespace-state", 0),
    ] {
        let mut bytes = vec![0; if kind == 0 { 256 } else { 4096 }];
        bytes[..8].copy_from_slice(if kind == 0 { b"FDNSP002" } else { b"FDTXN002" });
        bytes[8..12].copy_from_slice(&1_u32.to_be_bytes());
        bytes[12..16].copy_from_slice(&kind.to_be_bytes());
        bytes[16..24].copy_from_slice(&identity.0[0].to_be_bytes());
        bytes[24..32].copy_from_slice(&identity.0[1].to_be_bytes());
        private::atomic_write(&old, name, &bytes).unwrap();
    }
    private::atomic_write(&old.join("retention"), "period", b"60").unwrap();
    Legacy {
        old,
        files: parent.join("recording"),
        now,
    }
}
