//! A trial publishes the pages of one sweep together, independently of the
//! ordinary sample. Each page uses the open codec with its own dictionary.
//! Headers keep the original part. The directory declares the total number of
//! events. Their sequence numbers check both the file order and the tail.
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
    index: u32,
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
        for (name, total) in groups {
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
                .open_real_directory(&directory(name, total))
                .map_err(|error| ReadError::of(&error))?;
            let first = Page { index: 0, total }.file(&pages)?;
            if !reader
                .read_header(&first, &mut tables)
                .map_err(ReadError::Unreadable)?
            {
                return Err(ReadError::Refused);
            }
            name.open_check(&tables)?;
            if !plan.takes_open(minute_of_day) || self.held.is_some_and(|held| held != (run, part))
            {
                continue;
            }
            if count > PARTS_MAX.strict_sub(self.files.len()) {
                return Err(ReadError::Refused);
            }
            check_count(&pages, listing, count)?;
            for index in 0..u32_from_usize(count) {
                let page = Page { index, total };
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
        for pair in self.files.windows(2) {
            if identity(&pair[0].name) == identity(&pair[1].name)
                && let (Some(a), Some(b)) = (pair[0].page, pair[1].page)
                && a.index == b.index
            {
                return Err(ReadError::Refused);
            }
        }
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
) -> Result<Vec<(FileName, u32)>, ReadError> {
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
    groups
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn group(entry: &str) -> Result<(FileName, u32), Refusal> {
    let (file, suffix) = entry.rsplit_once('.').ok_or(Refusal)?;
    let count = suffix.parse::<u32>().map_err(|_| Refusal)?;
    if count == 0 || count.to_string() != suffix {
        return Err(Refusal);
    }
    Ok((name_parse("open", file)?, count))
}

fn directory(name: FileName, total: u32) -> Name {
    Name::text(&format!("{}.{total}", name.name().as_str()))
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
            .and_then(|journal| journal.open_real_directory(&directory(name, self.total)))
            .map_err(|error| ReadError::of(&error))?;
        self.file(&pages)
    }

    pub(super) fn check(self, decoded: &DecodedFile) -> Result<(), Refusal> {
        // This fixture writes the first sweep of each run, numbered from one.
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
            || decoded.tables.ticks[0].tick != 1
            || decoded.events.len() != usize_from_u32(count)
            || !decoded.process_rows.is_empty()
            || !decoded.coalition_rows.is_empty()
            || !decoded.machine.is_empty()
        {
            return Err(Refusal);
        }
        let numbers = u64::from(prior).strict_add(1)..;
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
