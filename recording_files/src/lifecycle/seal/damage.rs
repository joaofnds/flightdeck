//! Isolate damaged originals outside the names readers take, under the same retention clock.
use std::io;
use std::os::unix::fs::MetadataExt;

use super::{
    Build, DELETIONS_PER_PASS_MAX, Directory, FileName, Name, Notice, OPEN_ENTRIES_MAX, PassStep,
    RetentionPeriod, STAMP_MAX, Sealer, name_parse, remove_noted, sync_noted,
};
use crate::lifecycle::owned_private;

pub(super) const SAVED_MAX: usize = OPEN_ENTRIES_MAX * 2;

impl<Builder: Build> Sealer<Builder> {
    /// With no header the name still identifies the run, part and minute of day. Only
    /// recovery searches the bounded day listings and decodes a surviving copy.
    pub(super) fn orphan(
        &mut self,
        name: &Name,
        steps: super::Steps<'_>,
    ) -> Result<(), super::Failure> {
        if !self.recovering {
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
        let mut found = None;
        for index in 0..self.days.len() {
            let number = self.days[index];
            let wall_minute = number
                .strict_mul(super::MINUTES_PER_DAY)
                .strict_add(minute_of_day);
            let day = self.root.open_real_directory(&super::date_name(number))?;
            if let Some(stamp) = self.minute_stamp(&day, wall_minute, run, part)? {
                if found.is_some() {
                    return Err(io::Error::from(io::ErrorKind::InvalidData).into());
                }
                found = Some((day, wall_minute, stamp));
            }
        }
        if let Some((day, wall_minute, stamp)) = found {
            let target = FileName::Minute {
                wall_minute,
                run,
                part,
                stamp,
            };
            let file = day.open_regular(&target.name())?;
            if let Some(full) = super::Verification::standalone(&file, &target)? {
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
                    && self.plausible(stamp, super::newest_place(&full.tables)?)
                {
                    self.sync_file(&file)?;
                } else {
                    self.keep(&day, &target.name(), run, part)?;
                    self.replace(input, &day, Some(stamp), 0, steps)?;
                }
            } else {
                self.keep(&day, &target.name(), run, part)?;
                day.remove(&target.name())?;
            }
            sync_noted(&day, &mut self.notices)?;
            self.minute_sealed(&day, wall_minute / 60)?;
        }
        Ok(())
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
        let previous = self.saved_inodes.iter().find(|&&(id, _)| id == inode);
        if previous.is_none() && self.saved >= SAVED_MAX {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let stamp = previous.map_or_else(|| self.clock.stamp().min(STAMP_MAX), |&(_, at)| at);
        let saved = Name::damaged(run, part, inode, stamp);
        directory.preserve(name, &damaged, &saved)?;
        if previous.is_none() {
            self.saved = self.saved.strict_add(1);
            self.saved_inodes.push((inode, stamp));
        }
        self.sync_file(&file)?;
        sync_noted(&damaged, &mut self.notices)?;
        sync_noted(&self.root, &mut self.notices)
    }

    /// Count saved evidence before recovery and expire it independently of day listings.
    pub(super) fn damaged_list(&mut self, period: Option<RetentionPeriod>) -> usize {
        match self.damaged_visit(period) {
            Ok(deleted) => deleted,
            Err(error) => {
                self.saved = SAVED_MAX;
                self.notice(Notice::Failed {
                    step: PassStep::Listing,
                    error: error.kind(),
                });
                0
            }
        }
    }

    fn damaged_visit(&mut self, period: Option<RetentionPeriod>) -> io::Result<usize> {
        self.saved_inodes.clear();
        let directory = match self.root.open_real_directory(&Name::text("damaged")) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.saved = 0;
                return Ok(0);
            }
            Err(error) => return Err(error),
        };
        if !owned_private(directory.file())? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.deletions.clear();
        let mut count = 0_usize;
        let mut saved = 0_usize;
        let listed = self.listing.list(&directory, SAVED_MAX, |name| {
            count = count.strict_add(1);
            if let Some((file, inode, stamp)) = Name::damaged_parse(name) {
                match directory.open_regular(&file).and_then(|f| f.metadata()) {
                    Ok(metadata) if metadata.ino() == inode => {}
                    Ok(_) => {
                        self.foreign = self.foreign.strict_add(1);
                        return;
                    }
                    Err(error) => {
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
                self.saved_inodes.push((inode, stamp));
                saved = saved.strict_add(1);
                if period.is_some_and(|period| self.clock.expired(stamp, period))
                    && self.deletions.len() < DELETIONS_PER_PASS_MAX
                {
                    self.deletions.push(file);
                }
            }
        })?;
        self.saved = if listed.past_bound { SAVED_MAX } else { count };
        self.listed(Ok(listed));
        if period.is_none() && saved > 0 {
            self.notice(Notice::IsolatedFiles { count: saved });
        }
        for file in &self.deletions {
            remove_noted(&self.root, &directory, file, &mut self.notices);
        }
        Ok(self.deletions.len())
    }
}
