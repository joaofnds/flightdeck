//! Read the retention proofs of writers 3 and 4 without opening any table.
//! The field offsets follow the 0.3.54 persistence crate's retention,
//! canonical metadata, window manifest and event recovery encoders.
//! Unrecognized publications keep the recording, including incomplete
//! attempts, salvage fragments and loss markers. A writer 4 terminal ages
//! only as the exact empty end of a verified publication of its run.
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
// Bound the per-run index independently of the ordinary publication count.
const TERMINALS_MAX: usize = 1 << 12;
// The largest source ring 0.3.54 accepted in event_observation::ROWS_MAX.
const EVENT_ROWS_MAX: u64 = 1_966_080;
// A canonical prefix and an event manifest with no batch.
const TERMINAL_BYTES: usize = 512 + 128;
// Each names why the prior recording stays, so its history is never removed
// on a guess about recovery data this version cannot read.
const TERMINAL_KEPT: &str = "Kept the prior recording because its final recovery record \
     could not be verified as empty and may contain history";
const TERMINAL_ORPHANED: &str = "Kept the prior recording because the window named by its \
     final recovery record is missing";
const TERMINAL_UNSUPPORTED: &str = "Kept the prior recording because its writer's recovery \
     data cannot be verified by this version and may hold history";
const TERMINAL_PREDECESSOR: &str = "Kept the prior recording because the window named by its \
     final recovery record cannot be verified";
const TERMINAL_SUPERSEDED: &str = "Kept the prior recording because its recovery record \
     does not identify a unique final window for its run";
// A terminal seal's key is its run and boot, 32 bytes in hex.
const KEY_NIBBLES: usize = 64;
// The 0.3.54 node grammar admits up to 128 seals or 16 children in a node.
const NODE_ENTRIES_MAX: usize = 128;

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
        length: 0,
        children: Listing::new(),
    };
    // A terminal has no sample bounds of its own, and a time stored only in a
    // filename proves nothing. Only an empty terminal that exactly ends a
    // verified publication of its run ages, and it ages with that publication.
    // Its own stamp stays among the order's stamps, where it can only delay.
    let recovery = root.open_real_directory(&Name::text("recovery-data"))?;
    let mut terminals = Terminals::new(terminals_named(&recovery, writer, &mut stamps)?);
    let directory = root.open_real_directory(&Name::text("data"))?;
    visit(&mut Listing::new(), &directory, PUBLICATIONS_MAX, |name| {
        let id = transaction(name)?;
        let predecessor = terminals.preceded(id);
        let stamp = stamps.remove(&id).ok_or_else(invalid).and_then(|stamp| {
            proof.verify(&directory, name, stamp)?;
            Ok(stamp)
        });
        let stamp = match predecessor {
            Some(_) => stamp.map_err(|error| kept(error, TERMINAL_PREDECESSOR))?,
            None => stamp?,
        };
        terminals.observe(&mut proof, &root, &recovery, predecessor, stamp)
    })?;
    terminals.finish()?;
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
                let ready = name.strip_suffix("-ready").ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Kept the prior recording because its retention index contains a fragment, \
                         a loss marker or an unrecognized publication",
                    )
                })?;
                let (time, transaction_name) = ready.split_once('-').ok_or_else(invalid)?;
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
    // The length of the last proof `verify` read into `bytes`.
    length: usize,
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
        self.length = length;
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

    /// Checks that `terminal` is the empty end of the ordinary publication
    /// `verify` just read into the proof buffer, linked from the order at a
    /// stamp no earlier than that publication's and from its route in the
    /// terminal namespace, and from nowhere else.
    fn corroborate(
        &mut self,
        root: &Directory,
        recovery: &Directory,
        terminal: &Terminal,
        ordinary_stamp: u64,
    ) -> io::Result<()> {
        let ordinary = self.bytes.get(..512).ok_or_else(invalid)?;
        let mut bytes = [0; TERMINAL_BYTES];
        let name = identity_text(terminal.transaction).to_string();
        let status = terminal_read(recovery, &name, &mut bytes, &mut self.children)?;
        let tags = field::<8>(&bytes, 168)?;
        if bytes != terminal_expected(ordinary, terminal.transaction, tags)? {
            return Err(invalid());
        }
        if terminal.stamp < ordinary_stamp {
            return Err(invalid());
        }

        let key = format!(
            "{}{}",
            identity_text(identity(ordinary, 32)?),
            identity_text(identity(ordinary, 48)?)
        );
        let seal = terminal_seal(root, &key, &mut self.children)?;
        let hour = self
            .order
            .open_real_directory(&Name::decimal(hour_of(terminal.stamp)))?;
        let order = format!("{}-{name}-ready", terminal.stamp);
        let order = hour.open_regular(&Name::text(&order))?.metadata()?;
        for linked in [&seal, &order] {
            if (linked.dev(), linked.ino()) != (status.dev(), status.ino()) {
                return Err(invalid());
            }
        }
        // The attempt's own name, the order entry and the namespace seal.
        if status.nlink() != 3 {
            return Err(invalid());
        }
        Ok(())
    }
}

/// A terminal in recovery data and what the publications of its run showed.
struct Terminal {
    predecessor: [u64; 2],
    transaction: Identity,
    // The run and boot words, which also key its seal.
    run: [u64; 4],
    stamp: u64,
    corroborated: bool,
    // The publication and event ends of the publication it names.
    ends: [u64; 2],
    // The largest ends among the verified publications of its run, and how
    // many publications reach the largest publication end.
    run_ends: [u64; 2],
    run_ends_count: u64,
}

impl Terminal {
    fn observe(&mut self, ends: [u64; 2]) {
        if ends[0] > self.run_ends[0] {
            self.run_ends[0] = ends[0];
            self.run_ends_count = 1;
        } else if ends[0] == self.run_ends[0] {
            self.run_ends_count += 1;
        }
        self.run_ends[1] = self.run_ends[1].max(ends[1]);
    }

    /// Whether it names the one publication that ends its run, which the old
    /// writer required before it sealed a terminal.
    fn ends_run(&self) -> bool {
        self.ends == self.run_ends && self.run_ends_count == 1
    }
}

/// The terminals in recovery data, each with its stamp taken from the order,
/// sorted by the publication each names as its predecessor.
fn terminals_named(
    recovery: &Directory,
    writer: u32,
    stamps: &mut BTreeMap<[u64; 2], u64>,
) -> io::Result<Vec<Terminal>> {
    let mut terminals = Vec::new();
    let mut bytes = [0; TERMINAL_BYTES];
    let mut children = Listing::new();
    visit(&mut Listing::new(), recovery, TERMINALS_MAX, |name| {
        // Writer 3 terminals keep the recording, as they always have.
        if writer != 4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                TERMINAL_UNSUPPORTED,
            ));
        }
        let id = transaction(name)?;
        let stamp = stamps.remove(&id).ok_or_else(invalid)?;
        terminal_read(recovery, name, &mut bytes, &mut children)?;
        terminals.push(Terminal {
            predecessor: identity(&bytes, 272)?.0,
            transaction: Identity(id),
            run: run_words(&bytes)?,
            stamp,
            corroborated: false,
            ends: [0; 2],
            run_ends: [0; 2],
            run_ends_count: 0,
        });
        Ok(())
    })
    .map_err(|error| kept(error, TERMINAL_KEPT))?;
    // A run ends once, so two ends of one publication or one run are ambiguous.
    terminals.sort_unstable_by_key(|terminal| terminal.run);
    let runs_repeat = terminals.windows(2).any(|pair| pair[0].run == pair[1].run);
    terminals.sort_unstable_by_key(|terminal| terminal.predecessor);
    let predecessors_repeat = terminals
        .windows(2)
        .any(|pair| pair[0].predecessor == pair[1].predecessor);
    if runs_repeat || predecessors_repeat {
        return Err(kept(invalid(), TERMINAL_KEPT));
    }
    Ok(terminals)
}

/// The terminals sorted by predecessor, with the index of each sorted by its
/// run, for each publication to find its run's terminal. Both grow only with
/// the terminals, never with the publications.
struct Terminals {
    named: Vec<Terminal>,
    runs: Vec<([u64; 4], usize)>,
}

impl Terminals {
    fn new(named: Vec<Terminal>) -> Self {
        let mut runs: Vec<_> = named
            .iter()
            .enumerate()
            .map(|(index, terminal)| (terminal.run, index))
            .collect();
        runs.sort_unstable();
        Self { named, runs }
    }

    /// The terminal that names publication `id` as its predecessor.
    fn preceded(&self, id: [u64; 2]) -> Option<usize> {
        self.named
            .binary_search_by_key(&id, |terminal| terminal.predecessor)
            .ok()
    }

    /// Takes the publication `verify` just read: its ends count toward its
    /// run's, and the terminal at `predecessor` must be its exact empty end.
    fn observe(
        &mut self,
        proof: &mut Proof,
        root: &Directory,
        recovery: &Directory,
        predecessor: Option<usize>,
        stamp: u64,
    ) -> io::Result<()> {
        let header = proof.bytes.get(..512).ok_or_else(invalid)?;
        let run = run_words(header)?;
        if let Ok(at) = self.runs.binary_search_by_key(&run, |&(run, _)| run) {
            self.named[self.runs[at].1].observe([word(header, 128)?, word(header, 144)?]);
        }
        let Some(index) = predecessor else {
            return Ok(());
        };
        let ends = proof
            .bytes
            .get(..proof.length)
            .and_then(|bytes| bytes.split_at_checked(512))
            .ok_or_else(invalid)
            .and_then(|(header, body)| terminal_predecessor(header, body))
            .map_err(|error| kept(error, TERMINAL_PREDECESSOR))?;
        proof
            .corroborate(root, recovery, &self.named[index], stamp)
            .map_err(|error| kept(error, TERMINAL_KEPT))?;
        self.named[index].corroborated = true;
        self.named[index].ends = ends;
        Ok(())
    }

    /// Refuses a terminal no verified publication preceded, and one that ends
    /// its run before the run's last publication.
    fn finish(&self) -> io::Result<()> {
        if self.named.iter().any(|terminal| !terminal.corroborated) {
            return Err(kept(invalid(), TERMINAL_ORPHANED));
        }
        if !self.named.iter().all(Terminal::ends_run) {
            return Err(kept(invalid(), TERMINAL_SUPERSEDED));
        }
        Ok(())
    }
}

fn run_words(header: &[u8]) -> io::Result<[u64; 4]> {
    Ok([
        word(header, 32)?,
        word(header, 40)?,
        word(header, 48)?,
        word(header, 56)?,
    ])
}

/// Reads the metadata of the terminal attempt `name`, which must hold nothing
/// else, and returns its status for the link checks.
fn terminal_read(
    recovery: &Directory,
    name: &str,
    bytes: &mut [u8; TERMINAL_BYTES],
    children: &mut Listing,
) -> io::Result<std::fs::Metadata> {
    let object = recovery.open_real_directory(&Name::text(name))?;
    terminal_read_only(children, &object, "ready")?;
    let ready = object.open_real_directory(&Name::text("ready"))?;
    terminal_read_only(children, &ready, "metadata")?;
    let mut file = ready.open_regular(&Name::text("metadata"))?;
    let status = file.metadata()?;
    // A torn or extended manifest could describe batches or losses.
    if status.len() != crate::u64_from_usize(TERMINAL_BYTES) {
        return Err(invalid());
    }
    file.read_exact(bytes)?;
    Ok(status)
}

fn terminal_read_only(children: &mut Listing, directory: &Directory, only: &str) -> io::Result<()> {
    visit(children, directory, 1, |child| {
        if child != only {
            return Err(invalid());
        }
        Ok(())
    })
}

enum Route {
    Seal,
    Child(usize),
}

/// Follows `key`, the run and boot in lowercase hex, through the 0.3.54
/// terminal namespace, a prefix tree whose directories name one or more
/// nibbles each, to the status of its seal.
fn terminal_seal(
    root: &Directory,
    key: &str,
    listing: &mut Listing,
) -> io::Result<std::fs::Metadata> {
    assert_eq!(key.len(), KEY_NIBBLES);
    let mut node = root.open_real_directory(&Name::text("terminal"))?;
    let mut depth = 0;
    // Each step descends at least one nibble, so a route has at most one
    // node for each nibble and the root.
    for _ in 0..=KEY_NIBBLES {
        match terminal_seal_node(listing, &node, key, depth)? {
            Route::Seal => {
                let seal = format!("{key}.seal");
                return node.open_regular(&Name::text(&seal))?.metadata();
            }
            Route::Child(length) => {
                let child = key.get(depth..depth + length).ok_or_else(invalid)?;
                node = node.open_real_directory(&Name::text(child))?;
                depth += length;
            }
        }
    }
    Err(invalid())
}

/// Checks every entry of the node `depth` nibbles into `key` against the
/// 0.3.54 node grammar and returns where `key` continues. A node holds either
/// child nodes, each starting with its own nibble, or up to 128 seals whose
/// keys share the node's prefix, and the root holds no seal.
fn terminal_seal_node(
    listing: &mut Listing,
    node: &Directory,
    key: &str,
    depth: usize,
) -> io::Result<Route> {
    let mut routes = 0_u16;
    let mut seals = 0_usize;
    let mut found = false;
    let mut next = None;
    visit(listing, node, NODE_ENTRIES_MAX, |name| {
        if let Some(digits) = name.strip_suffix(".seal") {
            if depth == 0
                || routes != 0
                || digits.len() != KEY_NIBBLES
                || !lowercase_hex(digits)
                || digits.get(..depth) != key.get(..depth)
            {
                return Err(invalid());
            }
            seals += 1;
            found |= digits == key;
        } else {
            let first = name.bytes().next().ok_or_else(invalid)?;
            if seals != 0 || depth + name.len() > KEY_NIBBLES || !lowercase_hex(name) {
                return Err(invalid());
            }
            let route = 1_u16 << nibble(first);
            if routes & route != 0 {
                return Err(invalid());
            }
            routes |= route;
            if key[depth..].starts_with(name) {
                next = Some(name.len());
            }
        }
        Ok(())
    })?;
    if found {
        return Ok(Route::Seal);
    }
    next.map(Route::Child).ok_or_else(invalid)
}

fn lowercase_hex(text: &str) -> bool {
    text.bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn nibble(digit: u8) -> u8 {
    if digit.is_ascii_digit() {
        digit - b'0'
    } else {
        digit - b'a' + 10
    }
}

/// Checks the ordinary publication a terminal follows as the 0.3.54 writer
/// validated it, beyond what `verify` reads for its age: its loss prefix, its
/// evidence and its counts, and returns its publication and event ends.
fn terminal_predecessor(ordinary: &[u8], body: &[u8]) -> io::Result<[u64; 2]> {
    let loss = ordinary.get(256..512).ok_or_else(invalid)?;
    let [start, inherited_end, end] = [48, 56, 96].map(|at| word(loss, at));
    let (start, inherited_end, end) = (start?, inherited_end?, end?);
    let [events_start, events_inherited_end, events_end] = [64, 72, 104].map(|at| word(loss, at));
    let (events_start, events_inherited_end, events_end) =
        (events_start?, events_inherited_end?, events_end?);
    terminal_predecessor_loss(loss, word(ordinary, 104)?)?;
    let attempted = word(ordinary, 112)?;
    let canonical = word(ordinary, 120)?;
    // The ranges nest, start at no zero, and the inherited publications cover
    // their whole range, as the old loss validation required.
    if start == 0
        || events_start == 0
        || start > inherited_end
        || inherited_end > end
        || events_start > events_inherited_end
        || events_inherited_end > events_end
        || word(loss, 80)? != inherited_end - start
        || word(loss, 88)? > events_inherited_end - events_start
        || word(loss, 112)? > end - inherited_end
        || word(loss, 120)? > events_end - events_inherited_end
    {
        return Err(invalid());
    }
    // The prefix agrees with the loss ranges, and the origin sits inside them.
    if attempted != inherited_end
        || attempted > canonical
        || canonical == 0
        || canonical >= end
        || word(ordinary, 128)? != end
        || word(ordinary, 136)? != events_start
        || word(ordinary, 144)? != events_end
        || !(1..=4).contains(&number(ordinary, 168)?)
        || number(ordinary, 172)? > 2
        || word(ordinary, 152)? != 0
        || number(ordinary, 196)? != 0
    {
        return Err(invalid());
    }
    terminal_predecessor_counts(loss, body, [end - start, events_end - events_start])?;
    Ok([end, events_end])
}

/// Checks the loss prefix's predecessor, provenance and prior window.
fn terminal_predecessor_loss(loss: &[u8], window: u64) -> io::Result<()> {
    let kind = word(loss, 32)?;
    let origin = word(loss, 40)?;
    let prior_present = number(loss, 176)?;
    let prior = word(loss, 168)?;
    if number(loss, 8)? != 1
        || number(loss, 12)? != 0
        || loss[128..168].iter().any(|&byte| byte != 0)
        || loss[180..].iter().any(|&byte| byte != 0)
        || prior_present > 1
        || (prior_present == 0 && prior != 0)
        || (prior_present == 1 && window <= prior)
    {
        return Err(invalid());
    }
    // Only a terminal predecessor has no origin, and only genesis has no window.
    match kind {
        0 if prior_present == 0 && loss[16..48].iter().all(|&byte| byte == 0) => Ok(()),
        2 if origin == 0 => identity(loss, 16).map(|_| ()),
        4 => identity(loss, 16).map(|_| ()),
        1 | 3 | 5 | 6 if origin != 0 => identity(loss, 16).map(|_| ()),
        _ => Err(invalid()),
    }
}

/// Checks the manifest's losses against the loss prefix, and that the ticks
/// and event rows with those losses cover the publication and event ranges.
fn terminal_predecessor_counts(loss: &[u8], body: &[u8], ranges: [u64; 2]) -> io::Result<()> {
    let publications = word(loss, 80)?
        .checked_add(word(loss, 112)?)
        .ok_or_else(invalid)?;
    let events = word(loss, 88)?
        .checked_add(word(loss, 120)?)
        .ok_or_else(invalid)?;
    let [ticks, rows] = table_rows(body)?;
    if little(body, 112)? != publications
        || little(body, 120)? != events
        || little(body, 128)? != 0
        || ticks == 0
        || ticks > 61
        || ticks.checked_add(publications) != Some(ranges[0])
        || rows > EVENT_ROWS_MAX
        || rows.checked_add(events) != Some(ranges[1])
    {
        return Err(invalid());
    }
    Ok(())
}

/// The rows of the ticks and events tables of a manifest `verify_tables`
/// accepted.
fn table_rows(body: &[u8]) -> io::Result<[u64; 2]> {
    let path = usize::try_from(little(body, 208)?).map_err(|_| invalid())?;
    let mut at = 216 + path;
    let count = little(body, at)?;
    at += 8;
    let mut rows = [None; 2];
    for _ in 0..count.min(crate::u64_from_usize(TABLES.len())) {
        let length = usize::try_from(little(body, at)?).map_err(|_| invalid())?;
        at += 8;
        let name = body.get(at..at + length).ok_or_else(invalid)?;
        at += length;
        let value = little(body, at)?;
        at += 8;
        match name {
            b"ticks" => rows[0] = Some(value),
            b"events" => rows[1] = Some(value),
            _ => {}
        }
    }
    Ok([rows[0].ok_or_else(invalid)?, rows[1].ok_or_else(invalid)?])
}

/// The only terminal 0.3.54 wrote to end the run of `ordinary` with no event
/// and no loss, given the terminal's own transaction and its certification
/// tags, which are its endpoint evidence and its lifecycle.
fn terminal_expected(
    ordinary: &[u8],
    transaction: Identity,
    tags: [u8; 8],
) -> io::Result<[u8; TERMINAL_BYTES]> {
    terminal_expected_source(ordinary, tags)?;
    let event_end = word(ordinary, 144)?;

    let mut bytes = [0; TERMINAL_BYTES];
    bytes[..8].copy_from_slice(b"FDCAN002");
    bytes[16..64].copy_from_slice(&ordinary[16..64]);
    bytes[160..168].copy_from_slice(&ordinary[160..168]);
    bytes[168..176].copy_from_slice(&tags);
    bytes[176..180].copy_from_slice(&ordinary[176..180]);
    bytes[192..256].copy_from_slice(&ordinary[192..256]);
    bytes[256..264].copy_from_slice(b"FDLoss02");
    bytes[272..288].copy_from_slice(&ordinary[64..80]);
    for (at, value) in [
        (8, 1),
        (12, 2),
        (80, 2),
        (184, 2),
        (188, 128),
        (264, 1),
        (432, 1),
    ] {
        bytes[at..at + 4].copy_from_slice(&u32::to_be_bytes(value));
    }
    let publication_end = word(ordinary, 128)?;
    for (at, value) in [
        (64, transaction.0[0]),
        (72, transaction.0[1]),
        (88, transaction.0[0]),
        (96, transaction.0[1]),
        (136, event_end),
        (144, event_end),
        // The predecessor is the ordinary publication at its canonical origin.
        (288, 1),
        (296, word(ordinary, 120)?),
        // Nothing inherited, nothing new: every range starts and ends together.
        (304, publication_end),
        (312, publication_end),
        (320, event_end),
        (328, event_end),
        (352, publication_end),
        (360, event_end),
        (424, word(ordinary, 104)?),
    ] {
        bytes[at..at + 8].copy_from_slice(&u64::to_be_bytes(value));
    }
    terminal_expected_manifest(ordinary, &mut bytes)?;
    Ok(bytes)
}

/// Writes the event manifest of no batch, no row and no loss that 0.3.54
/// placed after a terminal's prefix, in little endian words.
fn terminal_expected_manifest(ordinary: &[u8], bytes: &mut [u8; TERMINAL_BYTES]) -> io::Result<()> {
    let captured = number(ordinary, 176)?;
    let event_end = word(ordinary, 144)?;
    bytes[512..520].copy_from_slice(b"FDEVENT1");
    let manifest = [
        2,
        word(ordinary, 16)?,
        word(ordinary, 24)?,
        word(ordinary, 32)?,
        word(ordinary, 40)?,
        word(ordinary, 48)?,
        word(ordinary, 56)?,
        event_end,
        event_end,
        0,
        0,
        0,
        0,
        u64::from(captured),
        0,
    ];
    for (index, value) in manifest.into_iter().enumerate() {
        let at = 520 + index * 8;
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

/// Checks the fields of `ordinary` a terminal copies, which `verify` leaves
/// unread, and the terminal's own certification tags.
fn terminal_expected_source(ordinary: &[u8], tags: [u8; 8]) -> io::Result<()> {
    let captured = number(ordinary, 176)?;
    identity(ordinary, 216)?;
    for at in [232, 240, 248] {
        if word(ordinary, at)? == 0 {
            return Err(invalid());
        }
    }
    // The source timing, the binding and the loss prefix the terminal copies.
    if captured > 1
        || word(ordinary, 160)? != 5 + u64::from(captured)
        || number(ordinary, 180)? != 0
        || number(ordinary, 192)? != 1
        || number(ordinary, 208)? != 1
        || number(ordinary, 212)? != 0
        || field::<8>(ordinary, 256)? != *b"FDLoss02"
        || number(ordinary, 268)? != 0
        || word(ordinary, 144)? == 0
    {
        return Err(invalid());
    }
    // A certified terminal: a fixed source or a ready manifest, acquired or abandoned.
    if !matches!(number(&tags, 0)?, 3 | 4) || !matches!(number(&tags, 4)?, 1 | 2) {
        return Err(invalid());
    }
    Ok(())
}

/// Explains why the recording stays, unless the error already does.
fn kept(error: io::Error, reason: &'static str) -> io::Error {
    if error.get_ref().is_some() {
        return error;
    }
    io::Error::new(error.kind(), reason)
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
        match (
            little(body, at)?,
            little(body, at + 8)?,
            little(body, at + 16)?,
        ) {
            (0, 0, 0) => {}
            (1, first, last) if first <= last => {}
            _ => return Err(invalid()),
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
