//! A sample retains its prefix even if the recorder dies before publication.
//! Only a complete group can extend that prefix. Check it against the clocks
//! and event numbers from the same generation of the sample part.
use super::{
    Directory, FileName, Listing, Name, Page, Part, Parts, ReadError, Refusal, check_count,
    identity, u32_from_usize, usize_from_u32,
};
use crate::bounds::{EVENT_PAGE_EVENTS, EVENT_PAGES_MAX, SECOND_EVENTS_MAX};
use crate::names::parse_event_group;
use crate::open_file::{DecodedFile, OpenFileReader};
use crate::second::Tick;
use std::io;

impl Parts {
    pub(in super::super) fn read_overflow(
        &mut self,
        root: &Directory,
        listing: &mut Listing,
    ) -> Result<(), ReadError> {
        let Some(events) = optional_directory(root, &Name::text("events"))? else {
            return Ok(());
        };
        // A recording without any overflow needs no probes per sample part.
        let listed = listing
            .list(&events, 0, |_| {})
            .map_err(|error| ReadError::of(&error))?;
        if !listed.past_bound {
            return Ok(());
        }
        let samples = self.files.len();
        let mut remaining = EVENT_PAGES_MAX;
        for index in 0..samples {
            let part = &self.files[index];
            let (run, number) = identity(&part.name);
            if self.held.is_some_and(|id| id != (run, number)) {
                continue;
            }
            // Even when sealed the side directory keeps the original open name.
            let wall_minute = part.wall_minute;
            let name = FileName::Open {
                minute_of_day: wall_minute % 1_440,
                run,
                part: number,
            };
            let Some(directory) = optional_directory(&events, &name.name())? else {
                continue;
            };
            let Some(group) = group(&directory, listing)? else {
                continue;
            };
            let count = reserve_pages(&mut remaining, group.total)?;
            let pages = directory
                .open_real_directory(&group.directory())
                .map_err(|error| ReadError::of(&error))?;
            check_count(&pages, listing, count)?;
            for index in 0..u32_from_usize(count) {
                let page = Page { index, ..group };
                self.files.push(page.part(&pages, name, wall_minute)?);
            }
        }
        if self.files.len() > samples {
            self.files
                .sort_unstable_by_key(|part| (identity(&part.name), part.page));
        }
        Ok(())
    }
}

// A sample never consumes one of the slots needed for its own pages.
fn reserve_pages(remaining: &mut usize, total: u32) -> Result<usize, Refusal> {
    let count = usize_from_u32(total).div_ceil(EVENT_PAGE_EVENTS);
    *remaining = remaining.checked_sub(count).ok_or(Refusal)?;
    Ok(count)
}

fn optional_directory(parent: &Directory, name: &Name) -> Result<Option<Directory>, ReadError> {
    match parent.open_real_directory(name) {
        Ok(directory) => Ok(Some(directory)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ReadError::of(&error)),
    }
}

// An overflow closes the part. Only the last tick can own an extension.
fn group(directory: &Directory, listing: &mut Listing) -> Result<Option<Page>, ReadError> {
    let mut found = None;
    let listed = listing
        .list(directory, 1, |entry| found = Some(parse_event_group(entry)))
        .map_err(|error| ReadError::of(&error))?;
    if listed.not_text != 0 || listed.past_bound {
        return Err(ReadError::Refused);
    }
    let Some((tick, prior, total)) = found.transpose()? else {
        return Ok(None);
    };
    Ok(Some(Page {
        tick,
        prior,
        total,
        index: 0,
        skipped: None,
    }))
}

/// Decode the sample part first and retain its last clock across page reads.
pub(in super::super::super) struct Decoder {
    pub(in super::super) open: OpenFileReader,
    prefix: Option<Prefix>,
}

struct Prefix {
    tick: Tick,
    first: u64,
    boot: u128,
    offset_ns: i64,
    parent: ([u8; 16], u32),
}

impl Decoder {
    pub(in super::super::super) fn new() -> Self {
        Self {
            open: OpenFileReader::new(),
            prefix: None,
        }
    }

    pub(in super::super) fn check(
        &mut self,
        part: &Part,
        next: Option<&Part>,
        file: &mut DecodedFile,
    ) -> Result<(), Refusal> {
        let Some(page) = part.page else {
            self.prefix = None;
            if let Some(next) = next
                && identity(&part.name) == identity(&next.name)
                && let Some(group) = next.page.filter(|page| page.is_overflow())
            {
                self.prefix = Some(Prefix::of(file).ok_or(Refusal)?);
                let last = file.seconds.last().ok_or(Refusal)?;
                let omitted = crate::read::incident::event_omissions(file, last)?;
                if group.total.checked_sub(u32_from_usize(SECOND_EVENTS_MAX)) != Some(omitted) {
                    return Err(Refusal);
                }
                // A sealed minute groups events by process and assigns fresh
                // numbers. Only the complete journal preserves their order.
                // Keep the physical prefix for recovery and the audit.
                let second = file.seconds.last_mut().ok_or(Refusal)?;
                second.events.end = second.events.start;
            }
            return Ok(());
        };
        if !page.is_overflow() {
            return Ok(());
        }
        let prefix = self
            .prefix
            .as_ref()
            .filter(|prefix| {
                prefix.tick == file.tables.ticks[0]
                    && prefix.boot == file.tables.boot
                    && prefix.parent == identity(&part.name)
                    && prefix.first == page.prior.strict_add(1)
            })
            .ok_or(Refusal)?;
        // Expiry follows the sample, including a sealed part's corrected clock.
        file.tables.retention_offset_ns = prefix.offset_ns;
        Ok(())
    }
}

impl Page {
    fn is_overflow(self) -> bool {
        self.skipped.is_none()
    }
}

impl Prefix {
    fn of(file: &DecodedFile) -> Option<Self> {
        let tables = &file.tables;
        let second = file.seconds.last()?;
        if second.events.len() != SECOND_EVENTS_MAX {
            return None;
        }
        let start = usize_from_u32(second.events.start);
        let end = usize_from_u32(second.events.end);
        let prefix = &file.events[start..end];
        let first = prefix[0].number;
        if !prefix.iter().enumerate().all(|(index, event)| {
            first.checked_add(crate::convert::u64_from_usize(index)) == Some(event.number)
        }) {
            return None;
        }
        Some(Self {
            tick: *tables.ticks.last()?,
            first,
            boot: tables.boot,
            offset_ns: tables.retention_offset_ns,
            parent: (tables.run, tables.part),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consecutive_overflows_have_a_separate_budget_from_their_samples() {
        // 586 parts and their six pages each would exceed a shared limit.
        let mut remaining = EVENT_PAGES_MAX;
        for _ in 0..682 {
            assert_eq!(reserve_pages(&mut remaining, 20_737), Ok(6));
        }
        assert!(reserve_pages(&mut remaining, 20_737).is_err());
        assert_eq!(remaining, 4);
    }
}
