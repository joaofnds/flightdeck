//! A sealed minute keeps the open part's event directory. Remove pages before
//! the last sample name, so a failed unlink or interrupted pass can resume.
use std::io;
use std::os::unix::fs::MetadataExt;

use super::{
    Build, Cleanup, Directory, FileName, HOURS_PER_DAY, Listing, Name, Notice, PassStep, Period,
    PeriodName, Removal, Sealer, Shared, name_parse, notice_push, period_name, sync_noted,
};
use crate::bounds::{EVENT_PAGE_EVENTS, EVENT_PAGES_MAX};
use crate::convert::{u64_from_usize, usize_from_u32};
use crate::names::{event_group, open_name, parse_event_group};

impl<Builder: Build> Sealer<Builder> {
    pub(super) fn unlink_day_entry(
        &mut self,
        day: &Directory,
        date: &Name,
        name: &Name,
        cleanup: &mut Cleanup,
    ) -> Removal {
        let goes = match name_parse(date.as_str(), name.as_str()) {
            Ok(FileName::Minute {
                wall_minute,
                run,
                part,
                ..
            }) => self.expire_events(run, part, &open_name(wall_minute, run, part), cleanup),
            Ok(FileName::Hour { wall_hour, .. }) => {
                self.expire_day_file(day, wall_hour / HOURS_PER_DAY, cleanup) // floors to its day
            }
            _ => true,
        };
        if !goes {
            return Removal::Kept;
        }
        cleanup.unlink(&self.root, &self.shared, day, name, &mut self.notices)
    }

    /// Deletes the file of `wall_day` before an hour it was made from goes, since it would keep the
    /// hour's readings past the retention period, and gives whether none is left. A build of the
    /// day under way has the hour open, so it starts again without it.
    fn expire_day_file(&mut self, day: &Directory, wall_day: u64, cleanup: &mut Cleanup) -> bool {
        let building = self.building.map(|(period, name)| (period, name.start));
        if building == Some((Period::Day, wall_day)) {
            self.build_cancel();
        }
        let mut stamps = [0_u64; 8];
        let count = match self.period_stamps(day, Period::Day, wall_day, &mut stamps) {
            Ok(count) => count,
            Err(error) => {
                cleanup.deferred();
                cleanup.remaining = cleanup.remaining.strict_add(1);
                self.notice(Notice::Failed {
                    step: PassStep::Delete,
                    error: error.kind(),
                });
                return false;
            }
        };
        let mut left = false;
        for &stamp in &stamps[..count] {
            let name = PeriodName {
                start: wall_day,
                stamp,
            };
            let name = period_name(Period::Day, name);
            let removal = cleanup.unlink(&self.root, &self.shared, day, &name, &mut self.notices);
            left |= matches!(removal, Removal::Kept);
        }
        !left
    }

    pub(super) fn expire_events(
        &mut self,
        run: [u8; 16],
        part: u32,
        name: &Name,
        cleanup: &mut Cleanup,
    ) -> bool {
        // A sweep can still be queued after the sample has been sealed.
        if run == self.run && self.shared.events_pending(part) {
            cleanup.remaining = cleanup.remaining.strict_add(1);
            cleanup.incomplete = true;
            return false;
        }
        cleanup.events(
            &self.root,
            &self.shared,
            &mut self.listing,
            name,
            &mut self.notices,
        )
    }

    // A tear can spare earlier ticks while losing the one that owned the
    // journal. Check the surviving copy, including a suffix recovered by join.
    pub(super) fn check_event_owner(&mut self, name: &Name, last: u64) -> io::Result<()> {
        let Some(events) = folder(&self.root, &Name::text("events"))? else {
            return Ok(());
        };
        let Some(part) = folder(&events, name)? else {
            return Ok(());
        };
        if let Some((tick, _, _)) = group(&mut self.listing, &part)?
            && tick != last
        {
            self.isolate_events(name)?;
        }
        Ok(())
    }

    // No matching sample survives. Keep the pages with the isolated input. Its inode
    // stays the same even as recovery corrects the retention stamp.
    pub(super) fn isolate_events(&mut self, name: &Name) -> io::Result<()> {
        let FileName::Open { run, part, .. } = name_parse("open", name.as_str())? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if run == self.run && self.shared.events_pending(part) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let Some(events) = folder(&self.root, &Name::text("events"))? else {
            return Ok(());
        };
        if folder(&events, name)?.is_none() {
            return Ok(());
        }
        let inode = self.open.open_regular(name)?.metadata()?.ino();
        if !self.saved_inodes.iter().any(|entry| entry.inode == inode) {
            self.damage(name)?;
        }
        events.rename_exclusive(name, &Name::damaged(run, part, inode, 0))?;
        sync_noted(&events, &mut self.notices)
    }
}

fn folder(directory: &Directory, name: &Name) -> io::Result<Option<Directory>> {
    match directory.open_real_directory(name) {
        Ok(folder) => Ok(Some(folder)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn group(listing: &mut Listing, part: &Directory) -> io::Result<Option<(u64, u64, u32)>> {
    let mut group = None;
    let listed = listing.list(part, 1, |text| group = Some(parse_event_group(text)))?;
    if listed.past_bound || listed.not_text != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(group.transpose()?)
}

impl Cleanup {
    pub(super) fn events(
        &mut self,
        root: &Directory,
        shared: &Shared,
        listing: &mut Listing,
        name: &Name,
        notices: &mut Vec<Notice>,
    ) -> bool {
        if self.full() {
            self.remaining = self.remaining.strict_add(1);
            return false;
        }
        match self.events_remove(root, shared, listing, name, notices) {
            Ok(true) => return true,
            Ok(false) => self.incomplete = true,
            Err(error) => {
                self.deferred();
                notice_push(
                    notices,
                    Notice::Failed {
                        step: PassStep::Delete,
                        error: error.kind(),
                    },
                );
            }
        }
        self.remaining = self.remaining.strict_add(1);
        false
    }

    fn events_remove(
        &mut self,
        root: &Directory,
        shared: &Shared,
        listing: &mut Listing,
        name: &Name,
        notices: &mut Vec<Notice>,
    ) -> io::Result<bool> {
        let Some(events) = folder(root, &Name::text("events"))? else {
            return Ok(true);
        };
        let Some(part) = folder(&events, name)? else {
            return Ok(true);
        };
        // An overflow closes its part. A crash can also leave the part empty.
        if let Some((tick, before, total)) = group(listing, &part)? {
            let group = event_group(tick, before, total);
            let pages = part.open_real_directory(&group)?;
            let limit = usize_from_u32(total).div_ceil(EVENT_PAGE_EVENTS);
            let mut present = [false; EVENT_PAGES_MAX];
            events_remove_list(listing, &pages, &mut present[..limit])?;
            // Missing pages can mean a previous pass stopped at its budget.
            for (index, exists) in present[..limit].iter().enumerate() {
                if *exists {
                    let page = Name::decimal(u64_from_usize(index));
                    pages.open_regular(&page)?;
                    if matches!(
                        self.unlink(root, shared, &pages, &page, notices),
                        Removal::Kept
                    ) {
                        return Ok(false);
                    }
                }
            }
            part.remove_directory(&group)?;
        }
        events.remove_directory(name)?;
        sync_noted(&events, notices)?;
        Ok(!self.full())
    }
}

fn events_remove_list(
    listing: &mut Listing,
    pages: &Directory,
    present: &mut [bool],
) -> io::Result<()> {
    let mut invalid = false;
    let listed = listing.list(pages, present.len(), |text| {
        if let Ok(index) = text.parse::<usize>()
            && index < present.len()
            && Name::decimal(u64_from_usize(index)).as_str() == text
        {
            present[index] = true;
        } else {
            invalid = true;
        }
    })?;
    if invalid || listed.past_bound || listed.not_text != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
