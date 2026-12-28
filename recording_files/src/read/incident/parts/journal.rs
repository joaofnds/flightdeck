//! The journal publishes the pages of one sweep together, independently of the
//! ordinary sample. Each page uses the open codec with its own dictionary.
//! Headers keep the original part. A directory names its tick and event count.
//! Event numbers continue across ticks and parts until the run changes.
use super::{
    DecodedFile, Directory, File, FileName, Listing, Name, Part, Parts, ReadError, Refusal,
    Version, identity,
};
#[cfg(feature = "fixtures")]
use super::{PARTS_MAX, Plan, name_parse};
use crate::bounds::{EVENT_PAGE_EVENTS, PIECES_MAX, RECORD_HEAD_BYTES, RECORD_LENGTH_MAX};
use crate::convert::{u32_from_usize, u64_from_usize, usize_from_u32};
#[cfg(feature = "fixtures")]
use crate::open_file::{OpenFileReader, OpenTables};
#[cfg(feature = "fixtures")]
use std::io;
mod overflow;
pub(in super::super) use overflow::Decoder;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Page {
    tick: u64,
    // Only the full trial journal links ticks across skipped schedule slots.
    skipped: Option<u32>,
    index: u32,
    prior: u64,
    total: u32,
}

#[cfg(feature = "fixtures")]
impl Parts {
    pub(super) fn read_journal(
        &mut self,
        root: &Directory,
        listing: &mut Listing,
        plan: &Plan,
    ) -> Result<(), ReadError> {
        let journal = match root.open_real_directory(&Name::text("trial-events")) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(ReadError::of(&error)),
        };
        let groups = listed_groups(&journal, listing)?;
        let mut reader = OpenFileReader::new();
        let mut tables = OpenTables::new();
        // A selected page depends on every earlier event number in its run.
        // Walk backwards so each required prefix enters the bounded list once.
        let mut required = None;
        for (name, group) in groups.into_iter().rev() {
            let total = group.total;
            let count = usize_from_u32(total).div_ceil(EVENT_PAGE_EVENTS);
            let FileName::Open {
                minute_of_day,
                run,
                part,
            } = name
            else {
                return Err(ReadError::Refused);
            };
            // A renamed directory must not hide an exit from a held search.
            // Check the first header before trusting the name to skip this group.
            let pages = journal
                .open_real_directory(&group.trial_directory(name))
                .map_err(|error| ReadError::of(&error))?;
            // A quiet tick proves continuity but has no page or first header.
            if count == 0 {
                check_count(&pages, listing, 0)?;
                continue;
            }
            let first = group.file(&pages)?;
            if !reader
                .read_header(&first, &mut tables)
                .map_err(ReadError::Unreadable)?
            {
                return Err(ReadError::Refused);
            }
            name.open_check(&tables)?;
            if plan.takes_open(minute_of_day) && self.held.is_none_or(|held| held == (run, part)) {
                required = Some(run);
            }
            if required != Some(run) {
                continue;
            }
            if count > PARTS_MAX.saturating_sub(self.files.len()) {
                return Err(ReadError::Refused);
            }
            check_count(&pages, listing, count)?;
            for index in 0..u32_from_usize(count) {
                let page = Page { index, ..group };
                self.files
                    .push(page.part(&pages, name, tables.wall_minute)?);
            }
        }
        self.files
            .sort_unstable_by_key(|part| (identity(&part.name), part.page));
        Ok(())
    }
}

// Opening the expected page numbers alone would accept a complete prefix
// if the directory were renamed to declare fewer events.
fn check_count(pages: &Directory, listing: &mut Listing, count: usize) -> Result<(), ReadError> {
    let mut entries = 0_usize;
    let listed = listing
        .list(pages, count, |_| {
            entries = entries.strict_add(1);
        })
        .map_err(|error| ReadError::of(&error))?;
    if listed.past_bound || listed.not_text != 0 || entries != count {
        return Err(ReadError::Refused);
    }
    Ok(())
}

#[cfg(feature = "fixtures")]
fn listed_groups(
    journal: &Directory,
    listing: &mut Listing,
) -> Result<Vec<(FileName, Page)>, ReadError> {
    let mut groups = Vec::new();
    let listed = listing
        .list(journal, PARTS_MAX, |entry| {
            if entry != "pending" {
                groups.push(group(entry));
            }
        })
        .map_err(|error| ReadError::of(&error))?;
    if listed.past_bound || listed.not_text != 0 {
        return Err(ReadError::Refused);
    }
    let mut groups = groups.into_iter().collect::<Result<Vec<_>, _>>()?;
    groups.sort_unstable_by_key(|(name, page)| (identity(name), page.tick));

    // The trial publishes one sweep per tick, including quiet ticks. Check
    // continuity before a hold filters out earlier parts of this run.
    let mut run = None;
    let mut tick = 0_u64;
    let mut prior = 0_u32;
    for (name, page) in &mut groups {
        let (id, _) = identity(name);
        if run != Some(id) {
            run = Some(id);
            tick = 0;
            prior = 0;
        }
        if page.previous() != tick {
            return Err(ReadError::Refused);
        }
        tick = page.tick;
        page.prior = u64::from(prior);
        prior = prior.checked_add(page.total).ok_or(ReadError::Refused)?;
    }
    Ok(groups)
}

#[cfg(feature = "fixtures")]
fn group(entry: &str) -> Result<(FileName, Page), Refusal> {
    if entry.len() > crate::names::WRITTEN_NAME_BYTES_MAX {
        return Err(Refusal);
    }
    let (prefix, suffix) = entry.rsplit_once('.').ok_or(Refusal)?;
    let (file, number) = prefix.rsplit_once('.').ok_or(Refusal)?;
    let (previous, number) = match number.split_once('+') {
        Some((text, tick)) => {
            let previous = text.parse::<u64>().map_err(|_| Refusal)?;
            if previous.to_string() != text {
                return Err(Refusal);
            }
            (Some(previous), tick)
        }
        None => (None, number),
    };
    let tick = number.parse::<u64>().map_err(|_| Refusal)?;
    let prior = tick.checked_sub(1).ok_or(Refusal)?;
    if previous.is_some_and(|value| value >= prior) {
        return Err(Refusal);
    }
    let total = suffix.parse::<u32>().map_err(|_| Refusal)?;
    let name = name_parse("open", file)?;
    if !matches!(name, FileName::Open { .. })
        || total.to_string() != suffix
        || tick.to_string() != number
    {
        return Err(Refusal);
    }
    Ok((
        name,
        Page {
            tick,
            skipped: Some(
                u32::try_from(prior.strict_sub(previous.unwrap_or(prior))).map_err(|_| Refusal)?,
            ),
            index: 0,
            prior: 0,
            total,
        },
    ))
}

impl Page {
    #[cfg(feature = "fixtures")]
    fn previous(self) -> u64 {
        let Some(skipped) = self.skipped else {
            unreachable!("only a trial links consecutive ticks")
        };
        self.tick.strict_sub(1).strict_sub(u64::from(skipped))
    }

    fn directory(self) -> Name {
        crate::names::event_group(self.tick, self.prior, self.total)
    }

    #[cfg(feature = "fixtures")]
    fn trial_directory(self, name: FileName) -> Name {
        let file = name.name();
        let file = file.as_str();
        let Self { tick, total, .. } = self;
        let previous = self.previous();
        if self.skipped == Some(0) {
            Name::text(&format!("{file}.{tick}.{total}"))
        } else {
            Name::text(&format!("{file}.{previous}+{tick}.{total}"))
        }
    }

    /// The part this page of `pages` is, of the file `name` of the wall minute `wall_minute`.
    fn part(self, pages: &Directory, name: FileName, wall_minute: u64) -> Result<Part, ReadError> {
        // A journal page has a header and just one tick, even if a damaged
        // file looks like the much larger multi-tick input of the open reader.
        const PAGE_BYTES_MAX: usize = (1 + PIECES_MAX) * (RECORD_HEAD_BYTES + RECORD_LENGTH_MAX);
        let version = Version::read(&self.file(pages)?)?;
        if version.bytes > u64_from_usize(PAGE_BYTES_MAX) {
            return Err(ReadError::Refused);
        }
        Ok(Part {
            name,
            wall_minute,
            version,
            page: Some(self),
        })
    }

    fn file(self, pages: &Directory) -> Result<File, ReadError> {
        pages
            .open_regular(&Name::decimal(u64::from(self.index)))
            .map_err(|error| ReadError::of(&error))
    }

    pub(super) fn open(self, root: &Directory, name: FileName) -> Result<File, ReadError> {
        #[cfg(feature = "fixtures")]
        if self.skipped.is_some() {
            let pages = root
                .open_real_directory(&Name::text("trial-events"))
                .and_then(|journal| journal.open_real_directory(&self.trial_directory(name)))
                .map_err(|error| ReadError::of(&error))?;
            return self.file(&pages);
        }
        let pages = root
            .open_real_directory(&Name::text("events"))
            .and_then(|journal| journal.open_real_directory(&name.name()))
            .and_then(|journal| journal.open_real_directory(&self.directory()))
            .map_err(|error| ReadError::of(&error))?;
        self.file(&pages)
    }

    pub(super) fn check(self, decoded: &DecodedFile) -> Result<(), Refusal> {
        let prior = self
            .index
            .checked_mul(u32_from_usize(EVENT_PAGE_EVENTS))
            .ok_or(Refusal)?;
        let count = self
            .total
            .checked_sub(prior)
            .ok_or(Refusal)?
            .min(u32_from_usize(EVENT_PAGE_EVENTS));
        if decoded.seconds.len() != 1
            || decoded.tables.ticks[0].tick != self.tick
            || decoded.events.len() != usize_from_u32(count)
            || !decoded.process_rows.is_empty()
            || !decoded.coalition_rows.is_empty()
            || !decoded.machine.is_empty()
        {
            return Err(Refusal);
        }
        let numbers = self.prior.strict_add(u64::from(prior)).strict_add(1)
            ..=self.prior.strict_add(u64::from(self.total));
        if !decoded
            .events
            .iter()
            .map(|event| event.number)
            .eq(numbers.take(decoded.events.len()))
        {
            return Err(Refusal);
        }
        Ok(())
    }
}
