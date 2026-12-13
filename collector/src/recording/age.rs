//! Read the retention proofs of writers 3 and 4 without opening any table.
//! The field offsets follow the 0.3.54 persistence crate's retention,
//! canonical metadata, window manifest and event recovery encoders.
//! Unrecognized publications keep the recording, including incomplete
//! attempts, salvage fragments and loss markers.
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use recording_files::directory::{Directory, Listing};
use recording_files::names::Name;
use recording_files::retention::{ClockReading, RetentionPeriod};

use super::{Identity, format, identity_text, parse_identity, read_identity};

#[cfg(test)]
#[path = "age_tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::install as fixture;

const SECOND_NS: u64 = 1_000_000_000;
const HOUR_NS: u64 = 3_600 * SECOND_NS;
const READER_GRACE_SECONDS: u64 = 60;
// Limit memory even on a recording full of interrupted publications.
const PUBLICATIONS_MAX: usize = 1 << 19;
const PROOF_BYTES_MAX: usize = 512 + 128 + 24 * 4096;

/// Whether the newest publication has passed the prior store's removal
/// cutoff. The caller must hold both writer protocols and verify ownership.
pub fn expired(root: &Path, period: RetentionPeriod, now: &ClockReading) -> io::Result<bool> {
    let identity = read_identity(root)?;
    let writer = format::migration_protocol(root)?;

    let root = Directory::open(root)?;
    let retention = root.open_real_directory(&Name::text("retention"))?;
    let (progress, clock_boot) = progress_ns(&retention, now)?;
    let order = retention.open_real_directory(&Name::text("order"))?;
    // Check both directions. An unindexed publication could be the newest,
    // and an orphaned order entry leaves ownership unresolved.
    let mut stamps = order_stamps(&order)?;
    let newest = stamps.values().max().copied().ok_or_else(invalid)?;
    let mut proof = Proof {
        identity,
        writer,
        clock_boot,
        retention,
        order,
        bytes: vec![0; PROOF_BYTES_MAX],
        children: Listing::new(),
    };
    // A terminal has no independent sample bounds to corroborate a time
    // stored only in a filename. Preserve such recordings for inspection.
    let recovery = root.open_real_directory(&Name::text("recovery-data"))?;
    visit(&mut Listing::new(), &recovery, 0, |_| Err(invalid()))?;
    let directory = root.open_real_directory(&Name::text("data"))?;
    visit(&mut Listing::new(), &directory, PUBLICATIONS_MAX, |name| {
        let stamp = stamps.remove(&transaction(name)?).ok_or_else(invalid)?;
        proof.verify(&directory, name, stamp)
    })?;
    if !stamps.is_empty() || newest > progress {
        return Err(invalid());
    }

    let keep = (period.seconds() + READER_GRACE_SECONDS) * SECOND_NS;
    Ok(progress - newest > keep)
}

/// Within one boot, a wall-clock correction must never age a reading.
/// Across boots bound elapsed wall time by uptime. The old clock stores
/// its wall word without a checksum. Only this boot's duration is certain.
fn progress_ns(retention: &Directory, now: &ClockReading) -> io::Result<(u64, Identity)> {
    let bytes = record::<48>(retention, "clock", *b"FDRETCK1")?;
    let progress = word(&bytes, 8)?;
    let boot = identity(&bytes, 16)?;
    let continuous = word(&bytes, 32)?;
    let wall = word(&bytes, 40)?;
    let (offset, ended) = boot_record(retention, boot)?;
    // The first window and the first clock save sample the two clocks
    // independently. Accept subsecond skew only, using the younger age.
    let placed = continuous.checked_add(offset).ok_or_else(invalid)?;
    if placed.abs_diff(progress) >= SECOND_NS
        || ended != 0
        || wall == 0
        || now.boot == 0
        || progress == 0
    {
        return Err(invalid());
    }

    let elapsed = if now.boot == boot_number(boot) {
        now.continuous_ns.checked_sub(continuous)
    } else {
        now.wall_ns
            .checked_sub(wall)
            .map(|elapsed| elapsed.min(now.continuous_ns))
    };
    let advanced = progress
        .min(placed)
        .checked_add(elapsed.ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    Ok((advanced, boot))
}

fn boot_number(boot: Identity) -> u128 {
    u128::from(boot.0[0]) << 64 | u128::from(boot.0[1])
}

fn boot_record(retention: &Directory, boot: Identity) -> io::Result<(u64, u64)> {
    let name = format!("boot-{}", identity_text(boot));
    let bytes = record::<24>(retention, &name, *b"FDRETBT1")?;
    Ok((word(&bytes, 8)?, word(&bytes, 16)?))
}

fn record<const N: usize>(
    directory: &Directory,
    name: &str,
    magic: [u8; 8],
) -> io::Result<[u8; N]> {
    let mut file = directory.open_regular(&Name::text(name))?;
    let mut bytes = [0; N];
    file.read_exact(&mut bytes)?;
    if bytes[..8] != magic || file.metadata()?.len() != crate::u64_from_usize(N) {
        return Err(invalid());
    }

    Ok(bytes)
}

fn order_stamps(order: &Directory) -> io::Result<BTreeMap<[u64; 2], u64>> {
    let mut stamps = BTreeMap::new();
    let mut entries = Listing::new();
    visit(&mut Listing::new(), order, PUBLICATIONS_MAX, |hour| {
        let index = decimal(hour)?;
        let directory = order.open_real_directory(&Name::decimal(index))?;
        visit(
            &mut entries,
            &directory,
            PUBLICATIONS_MAX - stamps.len(),
            |name| {
                let (time, transaction_name) = name
                    .strip_suffix("-ready")
                    .and_then(|entry| entry.split_once('-'))
                    .ok_or_else(invalid)?;
                let stamp = decimal(time)?;
                if hour_of(stamp) != index
                    || stamps
                        .insert(transaction(transaction_name)?, stamp)
                        .is_some()
                {
                    return Err(invalid());
                }
                Ok(())
            },
        )
    })?;

    Ok(stamps)
}

fn hour_of(stamp: u64) -> u64 {
    // Floor to the hour containing this publication.
    stamp / HOUR_NS
}

fn decimal(text: &str) -> io::Result<u64> {
    let value = text.parse::<u64>().map_err(|_| invalid())?;
    if text != value.to_string() {
        return Err(invalid());
    }

    Ok(value)
}

fn transaction(name: &str) -> io::Result<[u64; 2]> {
    let id = parse_identity(name)?;
    if id == Identity([0, 0]) || name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Err(invalid());
    }

    Ok(id.0)
}

struct Proof {
    identity: Identity,
    writer: u32,
    clock_boot: Identity,
    retention: Directory,
    order: Directory,
    bytes: Vec<u8>,
    children: Listing,
}

impl Proof {
    fn verify(&mut self, directory: &Directory, name: &str, stamp: u64) -> io::Result<()> {
        let object = directory.open_real_directory(&Name::text(name))?;
        visit(&mut self.children, &object, 1, |child| {
            if child != "ready" {
                return Err(invalid());
            }
            Ok(())
        })?;
        let ready = object.open_real_directory(&Name::text("ready"))?;
        let mut file = ready.open_regular(&Name::text("metadata"))?;
        let hour = self
            .order
            .open_real_directory(&Name::decimal(hour_of(stamp)))?;
        let link = hour.open_regular(&Name::text(&format!("{stamp}-{name}-ready")))?;
        let linked = link.metadata()?;
        let source = file.metadata()?;
        if (linked.dev(), linked.ino()) != (source.dev(), source.ino()) {
            return Err(invalid());
        }

        let length = usize::try_from(source.len()).map_err(|_| invalid())?;
        let proof = self.bytes.get_mut(..length).ok_or_else(invalid)?;
        file.read_exact(proof)?;
        let (header, body) = proof.split_at_checked(512).ok_or_else(invalid)?;
        let transaction = parse_identity(name)?;
        if &header[..8] != b"FDCAN002"
            || number(header, 8)? != 1
            || identity(header, 16)? != self.identity
            || identity(header, 64)? != transaction
            || identity(header, 88)? != transaction
            || number(header, 84)? != 0
            || crate::usize_from_u32(number(header, 188)?) != body.len()
        {
            return Err(invalid());
        }

        let kind = (
            number(header, 12)?,
            number(header, 80)?,
            number(header, 184)?,
        );
        if kind != (1, 1, 1) {
            return Err(invalid());
        }
        verify_run(header, body)?;
        let latest = latest_ns(header, body, self.writer, name)?;
        let boot = identity(header, 48)?;
        let (offset, ended) = boot_record(&self.retention, boot)?;
        if boot != self.clock_boot && ended == 0 {
            return Err(invalid());
        }
        if latest.checked_add(offset) != Some(stamp) || (ended != 0 && ended < stamp) {
            return Err(invalid());
        }
        Ok(())
    }
}

// The canonical prefix is big endian. Both manifests use little endian words.
fn verify_run(header: &[u8], body: &[u8]) -> io::Result<()> {
    for index in [0, 16, 32] {
        let inner = 24 + index;
        if identity(header, 16 + index)?
            != Identity([little(body, inner)?, little(body, inner + 8)?])
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn latest_ns(header: &[u8], body: &[u8], writer: u32, name: &str) -> io::Result<u64> {
    let latest = little(body, 176)?;
    if &body[..8] != b"FDSEAL01"
        || little(body, 8)? != 1
        || little(body, 16)? != u64::from(writer - 1)
        || little(body, 72)? != word(header, 104)?
        || little(body, 80)? != word(header, 120)?
        || little(body, 88)? != word(header, 128)?
        || little(body, 80)? >= little(body, 88)?
        || little(body, 96)? != word(header, 136)?
        || little(body, 104)? != word(header, 144)?
        || little(body, 96)? > little(body, 104)?
        || little(body, 128)? > 1
        || little(body, 160)? != 1
        || little(body, 168)? > latest
    {
        return Err(invalid());
    }

    for at in [136, 184] {
        let present = little(body, at)?;
        if present > 1 || (present == 1 && little(body, at + 8)? > little(body, at + 16)?) {
            return Err(invalid());
        }
    }

    let path = format!("data/{name}/ready");
    if little(body, 208)? != crate::u64_from_usize(path.len())
        || body.get(216..216 + path.len()) != Some(path.as_bytes())
    {
        return Err(invalid());
    }

    verify_tables(body, 216 + path.len(), writer)?;
    Ok(latest)
}

// Check the extent of the manifest through the last checksum. A torn
// seal can still have an intact time range at the front.
fn verify_tables(body: &[u8], mut at: usize, writer: u32) -> io::Result<()> {
    let count = little(body, at)?;
    if !(10..=12).contains(&count) {
        return Err(invalid());
    }
    at += 8;
    let mut seen = [false; TABLES.len()];
    for _ in 0..count {
        let length = usize::try_from(little(body, at)?).map_err(|_| invalid())?;
        at += 8;
        let name = body[at..].get(..length).ok_or_else(invalid)?;
        let index = TABLES
            .iter()
            .position(|table| table.as_bytes() == name)
            .ok_or_else(invalid)?;
        at += length;
        let rows = little(body, at)?;
        if seen[index] || (name == b"ticks" && rows == 0) {
            return Err(invalid());
        }
        seen[index] = true;
        at += 8;
    }
    let batches = little(body, at)?;
    if !seen[..10].iter().all(|&present| present) || batches > 4096 {
        return Err(invalid());
    }
    // Writer 4 added a checksum word per table and per event batch.
    let checksums = if writer == 4 { count + batches } else { 0 };
    let words = &body[at + 8..];
    if crate::u64_from_usize(words.len()) != checksums * 8
        || words
            .as_chunks::<8>()
            .0
            .iter()
            .any(|word| word[4..] != [0; 4])
    {
        return Err(invalid());
    }
    Ok(())
}

// The last two are optional derived tables.
pub(super) const TABLES: [&str; 12] = [
    "ticks",
    "memory",
    "cpus",
    "interfaces",
    "gpu_states",
    "core_states",
    "fans",
    "processes",
    "coalitions",
    "events",
    "app_ranks",
    "app_parts",
];

fn visit(
    listing: &mut Listing,
    directory: &Directory,
    bound: usize,
    mut apply: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let mut result = Ok(());
    let listed = listing.list(directory, bound, |name| {
        if result.is_ok() {
            result = apply(name);
        }
    })?;
    if listed.past_bound || listed.not_text != 0 {
        return Err(invalid());
    }

    result
}

fn identity(bytes: &[u8], start: usize) -> io::Result<Identity> {
    let value = Identity([word(bytes, start)?, word(bytes, start + 8)?]);
    if value == Identity([0, 0]) {
        return Err(invalid());
    }
    Ok(value)
}

fn field<const N: usize>(bytes: &[u8], start: usize) -> io::Result<[u8; N]> {
    bytes
        .get(start..start + N)
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())
}

fn number(bytes: &[u8], start: usize) -> io::Result<u32> {
    Ok(u32::from_be_bytes(field(bytes, start)?))
}

fn word(bytes: &[u8], start: usize) -> io::Result<u64> {
    Ok(u64::from_be_bytes(field(bytes, start)?))
}

fn little(bytes: &[u8], start: usize) -> io::Result<u64> {
    Ok(u64::from_le_bytes(field(bytes, start)?))
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
