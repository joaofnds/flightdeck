//! Each slot pairs an immutable descriptor list with its observations. Publish
//! the list first. Only the atomic rename of the observations makes it visible.
use super::{Error, Place, ProcessIdentity, Report};
use crate::convert::u64_from_usize;
use crate::lifecycle::sensitive::NANOSECONDS_PER_SECOND;
use crate::lifecycle::sensitive::storage::{Access, PAYLOAD_MAX, SLOTS, Storage};
use crate::names::Name;

const OWNER: usize = 16 + 4 + 8 + 4 + 8;
const SAMPLE: usize = 8 + 4 + 8;
const OBSERVATION: usize = 8 + SAMPLE + 5 * 4 + 1;
pub(super) const HEADER: usize = OWNER + 16;
const _: () = assert!(HEADER + 600 * OBSERVATION <= PAYLOAD_MAX);

fn owner(place: &Place, identity: &ProcessIdentity) -> [u8; OWNER] {
    let mut bytes = [0; OWNER];
    bytes[..16].copy_from_slice(&place.run);
    bytes[16..20].copy_from_slice(&identity.pid.to_le_bytes());
    bytes[20..28].copy_from_slice(&identity.unique_id.to_le_bytes());
    bytes[28..32].copy_from_slice(&identity.pid_version.to_le_bytes());
    bytes[32..].copy_from_slice(&identity.start_awake_ns.to_le_bytes());

    bytes
}

// Bind the two files across slot reuse without deriving a stable identifier from hidden rows.
fn pair(owner: &[u8; OWNER]) -> Result<Vec<u8>, Error> {
    unsafe extern "C" {
        fn getentropy(buffer: *mut u8, length: usize) -> i32;
    }
    let mut bytes = owner.to_vec();
    bytes.resize(HEADER, 0);
    let nonce = &mut bytes[OWNER..];
    // SAFETY: The slice owns the writable tail and supplies its exact length.
    if unsafe { getentropy(nonce.as_mut_ptr(), nonce.len()) } != 0 {
        return Err(Error::Storage);
    }

    Ok(bytes)
}

fn sample(place: &Place) -> [u8; SAMPLE] {
    let mut bytes = [0; SAMPLE];
    bytes[..8].copy_from_slice(&place.wall_ns.to_le_bytes());
    bytes[8..12].copy_from_slice(&place.part.to_le_bytes());
    bytes[12..].copy_from_slice(&place.tick.to_le_bytes());

    bytes
}

fn time(observation: &[u8; OBSERVATION]) -> u64 {
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&observation[..8]);
    u64::from_le_bytes(bytes)
}

fn append(bytes: &mut Vec<u8>, place: &Place, report: &Report) -> Result<(), Error> {
    if bytes.len() > PAYLOAD_MAX - OBSERVATION {
        return Err(Error::Full);
    }

    bytes.extend_from_slice(&report.continuous_ns.to_le_bytes());
    bytes.extend_from_slice(&sample(place));
    let coverage = report.coverage;
    for count in [
        coverage.listed,
        coverage.missed,
        coverage.denied,
        coverage.unsupported,
        report.count,
    ] {
        bytes.extend_from_slice(&count.to_le_bytes());
    }
    bytes.push(u8::from(coverage.truncated));

    Ok(())
}

fn observations(slot: u64) -> u64 {
    assert!(slot < u64_from_usize(SLOTS));
    slot.strict_add(u64_from_usize(SLOTS))
}

fn read(storage: &Storage, state: &Access, slot: u64) -> Result<Vec<u8>, Error> {
    storage.reveal(state, observations(slot), |bytes| {
        if bytes.len() < HEADER + OBSERVATION
            || !(bytes.len().strict_sub(HEADER)).is_multiple_of(OBSERVATION)
        {
            return Err(Error::Damaged);
        }

        Ok(bytes.to_vec())
    })?
}

fn slots(storage: &mut Storage) -> Result<Vec<u64>, Error> {
    let (mut numbers, complete) = storage.times()?;
    if !complete {
        return Err(Error::Damaged);
    }

    numbers.retain(|number| *number < u64_from_usize(SLOTS));
    numbers.sort_unstable();
    Ok(numbers)
}

pub(super) fn save(
    storage: &mut Storage,
    state: &Access,
    place: &Place,
    identity: &ProcessIdentity,
    report: &Report,
    rows: &[u8],
) -> Result<(), Error> {
    let owner = owner(place, identity);
    let used = slots(storage)?;
    let mut matched = None;
    for &slot in &used {
        let scans = read(storage, state, slot)?;
        if scans[HEADER..]
            .as_chunks::<OBSERVATION>()
            .0
            .iter()
            .any(|entry| time(entry) == report.continuous_ns)
        {
            return Err(Error::Storage);
        }

        if scans.starts_with(&owner)
            && storage.reveal(state, slot, |bytes| {
                bytes
                    .strip_prefix(&scans[..HEADER])
                    .is_some_and(|saved| saved == rows)
            })?
        {
            if matched.is_some() {
                return Err(Error::Damaged);
            }
            matched = Some((slot, scans));
        }
    }

    if storage.saved()? != Some(*state) {
        return Err(Error::Denied);
    }
    if let Some((slot, mut scans)) = matched {
        append(&mut scans, place, report)?;
        if !storage.room(Some(observations(slot)))? {
            return Err(Error::Full);
        }

        return storage.replace(state, observations(slot), &scans);
    }

    let slot = (0..u64_from_usize(SLOTS))
        .find(|id| used.binary_search(id).is_err())
        .ok_or(Error::Full)?;
    let mut scans = pair(&owner)?;
    let mut list = scans.clone();
    append(&mut scans, place, report)?;
    list.extend_from_slice(rows);

    storage.seal(state, slot, &list)?;
    storage.seal(state, observations(slot), &scans)
}

pub(super) fn lookup(
    storage: &mut Storage,
    state: &Access,
    place: &Place,
    identity: &ProcessIdentity,
    sampled_ns: u64,
) -> Result<(Report, Vec<u8>), Error> {
    let owner = owner(place, identity);
    let wanted = sample(place);
    let mut matched = None;
    for slot in slots(storage)? {
        let scans = read(storage, state, slot)?;
        if !scans.starts_with(&owner) {
            continue;
        }

        for entry in scans[HEADER..].as_chunks::<OBSERVATION>().0 {
            let at = time(entry);
            if at < sampled_ns
                || at.strict_sub(sampled_ns) >= NANOSECONDS_PER_SECOND
                || !(state.earliest_ns..=state.last_ns).contains(&at)
                || entry[8..8 + SAMPLE] != wanted
            {
                continue;
            }

            if matched.is_some() {
                return Err(Error::Damaged);
            }

            let report = Report::read(at, &mut &entry[8 + SAMPLE..])?;
            let rows = storage.reveal(state, slot, |bytes| {
                bytes
                    .strip_prefix(&scans[..HEADER])
                    .ok_or(Error::Damaged)
                    .map(<[u8]>::to_vec)
            })??;
            matched = Some((report, rows));
        }
    }

    matched.ok_or(Error::Missing)
}

pub(in crate::lifecycle::sensitive) fn clean(
    storage: &Storage,
    state: &Access,
    numbers: &[u64],
) -> Result<(), Error> {
    let mut failed = numbers
        .iter()
        .any(|number| *number >= u64_from_usize(2 * SLOTS));
    for slot in 0..u64_from_usize(SLOTS) {
        let list = numbers.contains(&slot);
        let scans = numbers.contains(&observations(slot));
        let result = match (list, scans) {
            (true, true) => clean_slot(storage, state, slot),
            // An interruption before the first observations were published.
            (true, false) => storage.remove(&Name::decimal(slot)),
            // A stale observation must never acquire a new list when this slot is reused.
            (false, true) => {
                failed = true;
                storage.remove(&Name::decimal(observations(slot)))
            }
            (false, false) => continue,
        };
        failed |= result.is_err();
    }

    if failed {
        return Err(Error::Damaged);
    }
    Ok(())
}

fn clean_slot(storage: &Storage, state: &Access, slot: u64) -> Result<(), Error> {
    let paired = read(storage, state, slot).and_then(|scans| {
        if storage.reveal(state, slot, |bytes| bytes.starts_with(&scans[..HEADER]))? {
            Ok(scans)
        } else {
            Err(Error::Damaged)
        }
    });
    let scans = match paired {
        Ok(scans) => scans,
        Err(Error::Damaged) => {
            remove_pair(storage, slot)?;
            return Err(Error::Damaged);
        }
        Err(error) => return Err(error),
    };
    let allowed = state.earliest_ns..=state.last_ns;
    if scans[HEADER..]
        .as_chunks::<OBSERVATION>()
        .0
        .iter()
        .all(|entry| allowed.contains(&time(entry)))
    {
        return Ok(());
    }

    let mut retained = scans[..HEADER].to_vec();
    for entry in scans[HEADER..].as_chunks::<OBSERVATION>().0 {
        if allowed.contains(&time(entry)) {
            retained.extend_from_slice(entry);
        }
    }

    if retained.len() == HEADER {
        remove_pair(storage, slot)
    } else {
        storage.replace(state, observations(slot), &retained)
    }
}

fn remove_pair(storage: &Storage, slot: u64) -> Result<(), Error> {
    storage.remove(&Name::decimal(observations(slot)))?;
    storage.remove(&Name::decimal(slot))
}
