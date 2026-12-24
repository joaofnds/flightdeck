//! A trial publishes the pages of one sweep together, independently of the
//! ordinary sample. Each page uses the open codec with its own dictionary.
//! Headers keep the original part. A directory names its tick and event count.
//! Event numbers continue across ticks and parts until the run changes.
use super::super::TRIAL_PAGE_EVENTS;
use super::{
    DecodedFile, Directory, File, FileName, Listing, Name, PARTS_MAX, Part, Parts, Plan, ReadError,
    Refusal, Version, identity, name_parse,
};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::open_file::{OpenFileReader, OpenTables};
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Page {
    tick: u64,
    index: u32,
    prior: u64,
    total: u32,
}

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
            let count = usize_from_u32(total).div_ceil(TRIAL_PAGE_EVENTS);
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
                .open_real_directory(&directory(name, group.tick, total))
                .map_err(|error| ReadError::of(&error))?;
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
            if count > PARTS_MAX.strict_sub(self.files.len()) {
                return Err(ReadError::Refused);
            }
            check_count(&pages, listing, count)?;
            for index in 0..u32_from_usize(count) {
                let page = Page { index, ..group };
                let file = page.file(&pages)?;
                self.files.push(Part {
                    name,
                    version: Version::read(&file)?,
                    page: Some(page),
                });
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

    // The trial publishes one nonempty sweep per tick from run start. Check
    // continuity before a hold filters out earlier parts of this run.
    let mut run = None;
    let mut tick = 0_u64;
    let mut prior = 0_u64;
    for (name, page) in &mut groups {
        let (id, _) = identity(name);
        if run != Some(id) {
            run = Some(id);
            tick = 0;
            prior = 0;
        }
        tick = tick.strict_add(1);
        if page.tick != tick {
            return Err(ReadError::Refused);
        }
        page.prior = prior;
        prior = prior.strict_add(u64::from(page.total));
    }
    Ok(groups)
}

fn group(entry: &str) -> Result<(FileName, Page), Refusal> {
    let (prefix, suffix) = entry.rsplit_once('.').ok_or(Refusal)?;
    let (file, number) = prefix.rsplit_once('.').ok_or(Refusal)?;
    let tick = number.parse::<u64>().map_err(|_| Refusal)?;
    let total = suffix.parse::<u32>().map_err(|_| Refusal)?;
    let name = name_parse("open", file)?;
    if !matches!(name, FileName::Open { .. })
        || total == 0
        || total.to_string() != suffix
        || tick.to_string() != number
    {
        return Err(Refusal);
    }
    Ok((
        name,
        Page {
            tick,
            index: 0,
            prior: 0,
            total,
        },
    ))
}

fn directory(name: FileName, tick: u64, total: u32) -> Name {
    Name::text(&format!("{}.{tick}.{total}", name.name().as_str()))
}

impl Page {
    fn file(self, pages: &Directory) -> Result<File, ReadError> {
        pages
            .open_regular(&Name::decimal(u64::from(self.index)))
            .map_err(|error| ReadError::of(&error))
    }

    pub(super) fn open(self, root: &Directory, name: FileName) -> Result<File, ReadError> {
        let pages = root
            .open_real_directory(&Name::text("trial-events"))
            .and_then(|journal| {
                journal.open_real_directory(&directory(name, self.tick, self.total))
            })
            .map_err(|error| ReadError::of(&error))?;
        self.file(&pages)
    }

    pub(super) fn check(self, decoded: &DecodedFile) -> Result<(), Refusal> {
        let prior = self
            .index
            .checked_mul(u32_from_usize(TRIAL_PAGE_EVENTS))
            .ok_or(Refusal)?;
        let count = self
            .total
            .checked_sub(prior)
            .ok_or(Refusal)?
            .min(u32_from_usize(TRIAL_PAGE_EVENTS));
        if decoded.seconds.len() != 1
            || decoded.tables.ticks[0].tick != self.tick
            || decoded.events.len() != usize_from_u32(count)
            || !decoded.process_rows.is_empty()
            || !decoded.coalition_rows.is_empty()
            || !decoded.machine.is_empty()
        {
            return Err(Refusal);
        }
        let numbers = self.prior.strict_add(u64::from(prior)).strict_add(1)..;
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
