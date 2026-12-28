//! Isolate damaged originals outside the names readers take, under the same retention clock.
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;

use super::{
    Build, Cleanup, Directory, FileName, Name, Notice, OPEN_ENTRIES_MAX, PassStep, Removal,
    RetentionPeriod, STAMP_MAX, Sealer, name_parse, sync_noted,
};
use crate::lifecycle::owned_private;
use crate::names::Isolated;
use crate::open_file::{DecodedFile, OpenFileReader, OpenTables};

pub(super) const SAVED_MAX: usize = OPEN_ENTRIES_MAX * 2;

impl<Builder: Build> Sealer<Builder> {
    /// With no header the name still identifies the run, part and minute of day. Only
    /// recovery searches the bounded day listings and decodes a surviving copy.
    pub(super) fn orphan(
        &mut self,
        name: &Name,
        steps: super::Steps<'_>,
    ) -> Result<(), super::Failure> {
        if self.recovered_at.is_some() || !self.days.complete {
            return Err(io::Error::from(io::ErrorKind::InvalidData).into());
        }
        let FileName::Open {
            minute_of_day,
            run,
            part,
        } = name_parse("open", name.as_str()).map_err(io::Error::from)?
        else {
            return Err(io::Error::from(io::ErrorKind::InvalidData).into());
        };
        if let Some((day, wall_minute, stamp)) = self.find_minute(minute_of_day, run, part)? {
            let target = FileName::Minute {
                wall_minute,
                run,
                part,
                stamp,
            };
            let file = day.open_regular(&target.name())?;
            let rows = match super::Verification::standalone(&file, &target)? {
                Some(full) => Some(full),
                None => self.isolated_minute(&target, None)?,
            };
            if let Some(full) = rows {
                self.check_event_owner(
                    name,
                    full.tables
                        .ticks
                        .last()
                        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?
                        .tick,
                )?;
                self.tables.clear();
                self.tables.run = run;
                self.tables.part = part;
                self.tables.wall_minute = wall_minute;
                self.tables.boot = full.tables.boot;
                self.tables.facts.extend_from_slice(&full.tables.facts);
                self.tables.retention_offset_ns = full.tables.retention_offset_ns;
                let input = super::Input::Joined(&full);
                let expected = self.encode(input, stamp, None)?;
                let valid =
                    self.verification
                        .check(&file, &target, &self.tables, Some(&expected))?;
                if valid == super::MinuteCopy::Matches
                    && self.plausible(stamp, self.newest_place(&full.tables)?)?
                {
                    self.sync_file(&file)?;
                } else {
                    self.keep(&day, &target.name(), run, part)?;
                    self.replace(input, &day, Some(stamp), 0, steps)?;
                }
            } else {
                self.keep(&day, &target.name(), run, part)?;
                day.remove(&target.name())?;
                self.isolate_events(name)?;
            }
            sync_noted(&day, &mut self.notices)?;
            self.minute_sealed(&day, wall_minute / 60)?;
        } else {
            self.isolate_events(name)?;
        }
        Ok(())
    }

    /// The open name carries no date. A second candidate makes both dates ambiguous.
    fn find_minute(
        &mut self,
        minute_of_day: u64,
        run: [u8; 16],
        part: u32,
    ) -> io::Result<Option<(Directory, u64, u64)>> {
        let mut found = None;
        for index in 0..self.days.entries.len() {
            let number = self.days.entries[index];
            let wall_minute = number
                .strict_mul(super::MINUTES_PER_DAY)
                .strict_add(minute_of_day);
            let day = self.root.open_real_directory(&super::date_name(number))?;
            if let Some(stamp) = self.minute_stamp(&day, wall_minute, run, part)? {
                if found.is_some() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                found = Some((day, wall_minute, stamp));
            }
        }
        Ok(found)
    }

    /// An interrupted repair can leave the earlier minute as the only copy of a suffix.
    /// Never pick between competing histories or trust an isolation name on its own.
    /// Keep the first usable file open. Release its rows before decoding another
    /// candidate, then reread the same file if it was the only usable one.
    pub(super) fn isolated_minute(
        &mut self,
        target: &FileName,
        source: Option<&File>,
    ) -> io::Result<Option<Box<DecodedFile>>> {
        let FileName::Minute { run, part, .. } = *target else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if !self.isolation_complete {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut found: Option<(File, Option<Box<DecodedFile>>)> = None;
        for saved in &self.saved_inodes {
            if saved.run != run || saved.part != part {
                continue;
            }
            // A different inode can hold the only complete suffix. Keep the
            // open name until startup can compare whole rows with that copy.
            if self.recovered_at.is_some() {
                if let Some(open) = source
                    && open.metadata()?.ino() == saved.inode
                {
                    continue;
                }
                return Err(io::ErrorKind::InvalidData.into());
            }
            let directory = self.root.open_real_directory(&Name::text("damaged"))?;
            let file = directory.open_regular(&saved.name())?;
            if file.metadata()?.ino() != saved.inode {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if let Some((_, rows)) = &mut found {
                *rows = None;
            }
            let usable =
                isolated_minute_rows(&file, target, source, &mut self.reader, &self.tables)?;
            if usable.is_none() {
                continue;
            }
            if found.is_some() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            found = Some((file, usable));
        }
        match found {
            None => Ok(None),
            Some((_, Some(rows))) => Ok(Some(rows)),
            Some((file, None)) => {
                match isolated_minute_rows(&file, target, source, &mut self.reader, &self.tables)? {
                    Some(rows) => Ok(Some(rows)),
                    None => Err(io::ErrorKind::InvalidData.into()),
                }
            }
        }
    }

    pub(super) fn damage(&mut self, name: &Name) -> io::Result<()> {
        let FileName::Open { run, part, .. } = name_parse("open", name.as_str())? else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        self.notice(Notice::DamageExtentUnknown {
            run,
            part,
            last_whole_tick: self.tables.ticks.last().map(|tick| tick.tick),
        });
        self.keep(&self.open.duplicate()?, name, run, part)
    }

    pub(super) fn keep(
        &mut self,
        directory: &Directory,
        name: &Name,
        run: [u8; 16],
        part: u32,
    ) -> io::Result<()> {
        let folder = Name::text("damaged");
        match self.root.make_directory(&folder) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let damaged = self.root.open_real_directory(&folder)?;
        if !owned_private(damaged.file())? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let file = directory.open_regular(name)?;
        let inode = file.metadata()?.ino();
        let previous = self.saved_inodes.iter().find(|saved| saved.inode == inode);
        if previous.is_none() && self.saved >= SAVED_MAX {
            return Err(io::ErrorKind::StorageFull.into());
        }
        if let Some(saved) = previous {
            directory.preserve(name, &damaged, &saved.name())?;
        } else {
            let stamp = if self.recovered_at.is_none() {
                STAMP_MAX
            } else {
                self.clock.stamp().min(STAMP_MAX)
            };
            let saved = Isolated {
                run,
                part,
                inode,
                stamp,
            };
            directory.preserve(name, &damaged, &saved.name())?;
            self.saved = self.saved.strict_add(1);
            self.saved_inodes.push(saved);
        }
        self.sync_file(&file)?;
        sync_noted(&damaged, &mut self.notices)?;
        sync_noted(&self.root, &mut self.notices)
    }

    /// Discovering an older boot's higher floor is not elapsed time. Move the
    /// isolation dates with that correction before publishing it. A failed rename
    /// leaves the repair pending rather than expiring evidence prematurely.
    pub(super) fn correct_clock(&mut self, place: u64) -> io::Result<()> {
        let before = self.clock.stamp();
        // Once this boot has recorded at a given offset, lifting it can expire
        // already sealed fresh minutes.
        if self.clock_settled() {
            return Ok(());
        }
        // A boot that recorded after the saved one but crashed before saving
        // started at the last known place. A later origin has no such link.
        if self
            .origin
            .is_some_and(|(boot, _)| boot != self.tables.boot)
            && self.tables.boot != self.boot
            && self.tables.retention_offset_ns > self.clock.offset_ns()
        {
            return Ok(());
        }
        let newest =
            self.clock
                .recovered_stamp(self.tables.boot, self.tables.retention_offset_ns, place);
        if newest > STAMP_MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if newest <= before {
            return Ok(());
        }
        let delta = newest.strict_sub(before);
        if self.saved_inodes.iter().any(|entry| entry.stamp <= before) {
            let directory = self.root.open_real_directory(&Name::text("damaged"))?;
            if !owned_private(directory.file())? {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            for entry in &mut self.saved_inodes {
                if entry.stamp > before {
                    continue;
                }
                let old = entry.name();
                let stamp = entry.stamp.strict_add(delta);
                let name = Name::damaged(entry.run, entry.part, entry.inode, stamp);
                if directory.open_regular(&old)?.metadata()?.ino() != entry.inode {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                directory.rename_exclusive(&old, &name)?;
                entry.stamp = stamp;
            }
            sync_noted(&directory, &mut self.notices)?;
        }
        self.clock = self.clock.raised_to(newest);
        Ok(())
    }

    /// A later part can raise a lost clock after a reboot. Date new evidence only when
    /// every part has had its turn. A crash leaves the maximum stamp for the next start.
    pub(super) fn isolation_dates_finish(&mut self) {
        if let Err(error) = self.isolation_dates_write() {
            self.notice(Notice::Failed {
                step: PassStep::ClockWrite,
                error: error.kind(),
            });
        }
    }

    fn isolation_dates_write(&mut self) -> io::Result<()> {
        let stamp = self.clock.stamp().min(STAMP_MAX);
        if stamp == STAMP_MAX
            || self
                .saved_inodes
                .iter()
                .all(|saved| saved.stamp != STAMP_MAX)
        {
            return Ok(());
        }

        let directory = self.root.open_real_directory(&Name::text("damaged"))?;
        if !owned_private(directory.file())? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }

        for saved in &mut self.saved_inodes {
            if saved.stamp == STAMP_MAX {
                let old = saved.name();
                let new = Name::damaged(saved.run, saved.part, saved.inode, stamp);
                directory.rename_exclusive(&old, &new)?;
                saved.stamp = stamp;
            }
        }
        sync_noted(&directory, &mut self.notices)
    }

    /// Count saved evidence before recovery and expire it independently of day listings.
    pub(super) fn damaged_list(&mut self, expiry: Option<(RetentionPeriod, &mut Cleanup)>) {
        self.isolation_complete = true;
        if let Err(error) = self.damaged_visit(expiry) {
            self.isolation_complete = false;
            self.saved = SAVED_MAX;
            self.notice(Notice::Failed {
                step: PassStep::Listing,
                error: error.kind(),
            });
        }
    }

    fn damaged_visit(&mut self, expiry: Option<(RetentionPeriod, &mut Cleanup)>) -> io::Result<()> {
        self.saved_inodes.clear();
        let directory = match self.root.open_real_directory(&Name::text("damaged")) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.saved = 0;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if !owned_private(directory.file())? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut count = 0_usize;
        let mut saved = 0_usize;
        let listed = self.listing.list(&directory, SAVED_MAX, |name| {
            count = count.strict_add(1);
            if let Some(entry) = Name::damaged_parse(name) {
                let file = entry.name();
                match directory.open_regular(&file).and_then(|f| f.metadata()) {
                    Ok(metadata) if metadata.ino() == entry.inode => {}
                    Ok(_) => {
                        self.foreign = self.foreign.strict_add(1);
                        return;
                    }
                    Err(error) => {
                        self.isolation_complete = false;
                        super::notice_push(
                            &mut self.notices,
                            Notice::Failed {
                                step: PassStep::Listing,
                                error: error.kind(),
                            },
                        );
                        return;
                    }
                }
                saved = saved.strict_add(1);
                self.saved_inodes.push(entry);
            }
        });
        let listed = match listed {
            Ok(listed) => listed,
            Err(error) => {
                if let Some((period, cleanup)) = expiry {
                    self.expire_evidence(None, period, cleanup);
                }
                return Err(error);
            }
        };
        self.isolation_complete &= !listed.past_bound;
        self.saved = if listed.past_bound { SAVED_MAX } else { count };
        self.listed(Ok(listed));
        if let Some((period, cleanup)) = expiry {
            self.expire_evidence(Some(&directory), period, cleanup);
        } else if saved > 0 {
            self.notice(Notice::IsolatedFiles { count: saved });
        }
        Ok(())
    }

    /// Count verified expired evidence on a partial read, but leave every inode in place.
    fn expire_evidence(
        &mut self,
        directory: Option<&Directory>,
        period: RetentionPeriod,
        cleanup: &mut Cleanup,
    ) {
        self.saved_inodes.retain(|entry| {
            // An undated link already existed at startup.
            let stamp = if entry.stamp == STAMP_MAX {
                self.recovered_at.unwrap_or(STAMP_MAX)
            } else {
                entry.stamp
            };
            if !self.clock.expired(stamp, period) {
                return true;
            }
            let Some(directory) = directory else {
                cleanup.remaining = cleanup.remaining.strict_add(1);
                return true;
            };
            if !cleanup.events(
                &self.root,
                &self.shared,
                &mut self.listing,
                &Name::damaged(entry.run, entry.part, entry.inode, 0),
                &mut self.notices,
            ) {
                return true;
            }
            match cleanup.unlink(
                &self.root,
                &self.shared,
                directory,
                &entry.name(),
                &mut self.notices,
            ) {
                Removal::Kept => true,
                Removal::Removed | Removal::Absent => {
                    self.saved = self.saved.strict_sub(1);
                    false
                }
            }
        });
    }
}

/// Decode one isolated copy, and keep it only where it can supply rows: on its own, or
/// joined to the source when it holds more ticks than the source.
fn isolated_minute_rows(
    file: &File,
    target: &FileName,
    source: Option<&File>,
    reader: &mut OpenFileReader,
    tables: &OpenTables,
) -> io::Result<Option<Box<DecodedFile>>> {
    let Some(open) = source else {
        return super::Verification::standalone(file, target);
    };
    let rows = super::Verification::joined(open, file, reader, tables)?;
    Ok(rows.filter(|rows| rows.seconds.len() > tables.ticks.len()))
}
