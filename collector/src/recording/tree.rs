//! Admit only private legacy objects. The catalog and order entries are hard
//! links to proofs, so rejecting every hard link would reject genuine stores.
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use super::upgrade::{LOCKS, invalid};
use super::{Identity, age, older_rings, parse_identity, private};

// Remove catalog links before their proofs. A partial removal still has a proof
// for every remaining catalog entry when the next launch inspects it.
pub(super) const DIRECTORIES: [&str; 9] = [
    "retired",
    "ordinary",
    "observations-known",
    "observations-unknown",
    "terminal",
    "event-fragments",
    "retention",
    "data",
    "recovery-data",
];
pub(super) const CONTROLS: [&str; 7] = [
    "collector.announcement",
    "recorder.control",
    "runs",
    "ring.lock",
    "foreground",
    "maintenance",
    "namespace-state",
];

pub(super) fn controls(root: &Path, identity: Identity) -> io::Result<()> {
    for (name, kind) in [
        ("foreground", 1_u32),
        ("maintenance", 2),
        ("namespace-state", 0),
    ] {
        let mut bytes = [0; 4096];
        let (magic, size, padding) = if kind == 0 {
            (b"FDNSP002", 256, 40)
        } else {
            (b"FDTXN002", 4096, 32)
        };
        super::upgrade::single_file(&root.join(name))?;
        let mut file = private::PrivateDirectory::open(root)?.open_file(name)?;
        if file.metadata()?.len() != crate::u64_from_usize(size) {
            return Err(invalid());
        }
        file.read_exact(&mut bytes[..size])?;
        if &bytes[..8] != magic
            || bytes[8..12] != 1_u32.to_be_bytes()
            || bytes[12..16] != kind.to_be_bytes()
            || bytes[16..24] != identity.0[0].to_be_bytes()
            || bytes[24..32] != identity.0[1].to_be_bytes()
            || bytes[padding..].iter().any(|byte| *byte != 0)
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[derive(Default)]
struct Links {
    total: u64,
    seen: u64,
    proof: bool,
}

pub(super) fn verify(
    root: &Path,
    identity: Identity,
    mut visit: impl FnMut(&str, &fs::Metadata) -> io::Result<()>,
) -> io::Result<()> {
    let owner = root.symlink_metadata()?;
    let mut links = HashMap::new();
    let mut stack = vec![fs::read_dir(root)?];
    let mut remaining = 8_000_000_usize;
    while let Some(entries) = stack.last_mut() {
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        let directory = metadata.is_dir();
        if metadata.dev() != owner.dev()
            || metadata.uid() != owner.uid()
            || (!directory && !metadata.is_file())
            || metadata.mode() & 0o7777 != if directory { 0o700 } else { 0o600 }
        {
            return Err(invalid());
        }
        let relative = path.strip_prefix(root).map_err(|_| invalid())?;
        let name = relative.to_str().ok_or_else(invalid)?;
        visit(name, &metadata)?;
        if directory {
            if stack.len() > 124 || !directory_allowed(name) {
                return Err(invalid());
            }
            stack.push(fs::read_dir(path)?);
        } else {
            if let Some(ring) = name.strip_prefix("retired/") {
                older_rings::receipt(&path, ring, identity)?;
            } else {
                admit(name, &metadata, &mut links)?;
            }
        }
    }
    if links
        .values()
        .any(|group| !group.proof || group.total != group.seen)
    {
        return Err(invalid());
    }
    Ok(())
}

fn directory_allowed(name: &str) -> bool {
    let Some((base, rest)) = name.split_once('/') else {
        return DIRECTORIES.contains(&name);
    };
    match base {
        "retired" => false,
        "retention" => {
            rest == "order"
                || rest
                    .strip_prefix("order/")
                    .is_some_and(|hour| hour.parse::<u64>().is_ok())
        }
        "data" | "recovery-data" => match rest.split_once('/') {
            None => parse_identity(rest).is_ok(),
            Some((id, child)) => {
                parse_identity(id).is_ok() && matches!(child, "ready" | "ready/events")
            }
        },
        _ => {
            DIRECTORIES.contains(&base)
                && rest.split('/').all(|part| {
                    part.len() <= 120 && part.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        }
    }
}

fn admit(name: &str, metadata: &fs::Metadata, links: &mut HashMap<u64, Links>) -> io::Result<()> {
    let count = metadata.nlink();
    let Some((base, rest)) = name.split_once('/') else {
        return if count == 1
            && ((LOCKS.contains(&name) && metadata.len() == 0)
                || CONTROLS.contains(&name)
                || matches!(name, "identity" | "retiring.identity"))
        {
            Ok(())
        } else {
            Err(invalid())
        };
    };
    let data = matches!(base, "data" | "recovery-data");
    let proof = data && rest.ends_with("/ready/metadata");
    if count == 1 {
        let allowed = if data {
            proof || table_file(rest)
        } else {
            base == "retention"
                && (matches!(rest, "clock" | "period")
                    || (rest == "reserve" && metadata.len() == 1 << 20)
                    || rest
                        .strip_prefix("boot-")
                        .is_some_and(|id| parse_identity(id).is_ok()))
        };
        return if allowed { Ok(()) } else { Err(invalid()) };
    }
    if (data && !proof)
        || (base == "retention" && !rest.starts_with("order/"))
        || links.len() > 1 << 19
    {
        return Err(invalid());
    }
    let group = links.entry(metadata.ino()).or_default();
    if proof && group.proof {
        return Err(invalid());
    }
    group.proof |= proof;
    group.total = count;
    group.seen += 1;
    Ok(())
}

fn table_file(rest: &str) -> bool {
    let Some((_, child)) = rest.split_once("/ready/") else {
        return false;
    };
    if child == "events/index" {
        return true;
    }
    let Some(name) = child.strip_suffix(".parquet") else {
        return false;
    };
    if let Some(batch) = name.strip_prefix("events/") {
        return batch.len() == 4 && batch.bytes().all(|byte| byte.is_ascii_digit());
    }
    name != "events" && age::TABLES.contains(&name)
}
