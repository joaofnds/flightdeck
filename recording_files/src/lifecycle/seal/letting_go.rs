//! Letting go of an hour's minutes once they are a day old, where the retention period is longer
//! (docs/recording-format.md, Retention). The hour's file then holds all that is left of them, so
//! it must hold every reading of every minute deleted, and read back whole. The newest minute goes
//! first, whose stamp the hour file's name carries, so its name alone tells whether any has gone.
use std::io;

use super::{
    Build, Cleanup, Crash, DAY_ENTRIES_MAX, Directory, HOURS_PER_DAY, Notice, PassStep, Period,
    PeriodName, Removal, RetentionPeriod, Sealer, Step, Steps, date_name, name_parse, period_day,
    retention_stamp, sync_noted,
};
use crate::ReadError;
use crate::convert::{u64_from_usize, usize_from_u64};
use crate::names::FileName;

/// What a day's directory holds of one hour of it.
#[derive(Clone, Copy, Default)]
pub(super) struct HourListed {
    /// The stamp of its newest minute, none where it has no minute file.
    newest_minute: Option<u64>,
    /// The stamp of its hour file.
    file: Option<u64>,
}

/// Notes the file `name` of a day in `hours`, the day's.
pub(super) fn hour_listed(hours: &mut [HourListed; 24], name: &FileName) {
    match *name {
        FileName::Minute {
            wall_minute, stamp, ..
        } => {
            // Both floor, to the minute's hour and to that hour's place in its day.
            let hour = &mut hours[usize_from_u64(wall_minute / 60 % HOURS_PER_DAY)];
            hour.newest_minute = hour.newest_minute.max(Some(stamp));
        }
        FileName::Hour { wall_hour, stamp } => {
            let hour = &mut hours[usize_from_u64(wall_hour % HOURS_PER_DAY)];
            hour.file = hour.file.max(Some(stamp));
        }
        FileName::Day { .. } | FileName::Open { .. } => {}
    }
}

/// The hour of the expired file `name` where `hours`, its day's, hold a minute of it the period
/// keeps, as where the clock went back into an hour days old. That minute needs an hour file of its
/// own.
pub(super) fn hour_outlived(hours: &[HourListed; 24], name: &FileName) -> Option<u64> {
    let FileName::Hour { wall_hour, .. } = *name else {
        return None;
    };
    let listed = hours[usize_from_u64(wall_hour % HOURS_PER_DAY)];
    listed.newest_minute.map(|_| wall_hour)
}

/// The newest of the minutes an hour file was made from, in a listing of them.
enum Newest {
    /// It is gone, as every one is that has gone.
    Gone,
    /// It is there, and something keeps it there.
    Kept,
    /// It is there, and may go: its place in the deletions.
    Deletable(usize),
}

impl<Builder: Build> Sealer<Builder> {
    /// Deletes the minutes of each hour of `day`, day `day_number`, whose every reading is a day
    /// old and whose hour file holds them all.
    pub(super) fn minutes_let_go(
        &mut self,
        day: &Directory,
        day_number: u64,
        cleanup: &mut Cleanup,
        steps: Steps<'_>,
    ) -> Result<(), Crash> {
        let hours = self.hours_listed;
        for (hour_of_day, listed) in hours.into_iter().enumerate() {
            let hour = day_number
                .strict_mul(HOURS_PER_DAY)
                .strict_add(u64_from_usize(hour_of_day));
            let (Some(newest), Some(stamp)) = (listed.newest_minute, listed.file) else {
                continue;
            };
            let old = self.clock.expired(newest, RetentionPeriod::EVERY_SECOND);
            let pending = self.pending_hours.starts().any(|waiting| waiting == hour);
            let kept = self.hours_kept.contains(&hour);
            if !old || pending || kept || cleanup.full() {
                continue;
            }
            let hour = PeriodName { start: hour, stamp };
            match self.hour_minutes_list(day, hour) {
                Ok(true) => {}
                Ok(false) => {
                    self.hour_kept(hour.start);
                    continue;
                }
                Err(error) => {
                    self.notice(Notice::Failed {
                        step: PassStep::HourRead,
                        error: error.kind(),
                    });
                    continue;
                }
            }
            // A minute goes only once the name of the file that stands for it is on the disk.
            if let Err(error) = sync_noted(day, &mut self.notices) {
                self.notice(Notice::Failed {
                    step: PassStep::Delete,
                    error: error.kind(),
                });
                continue;
            }
            let date = date_name(day_number);
            for index in 0..self.deletions.len() {
                let name = self.deletions[index];
                match self.unlink_day_entry(day, &date, &name, cleanup) {
                    Removal::Removed => steps(Step::RetentionDeleted)?,
                    Removal::Kept if index == 0 => break,
                    Removal::Absent | Removal::Kept => {}
                }
            }
        }
        Ok(())
    }

    /// Notes that the minutes of `hour` stay until the period ends, so no later pass of this run
    /// reads its file again to find that out.
    fn hour_kept(&mut self, hour: u64) {
        if self.hours_kept.len() == self.hours_kept.capacity() {
            self.hours_kept.remove(0);
        }
        self.hours_kept.push(hour);
    }

    /// Lists into `deletions` the minutes the file of the hour `hour` in `day` can stand for, the
    /// newest first, and gives whether it can stand for any: it cannot where it left out a reading.
    /// A file that does not read back whole is deleted while the minutes it was made from are all
    /// there, so the hour is written again from them.
    fn hour_minutes_list(&mut self, day: &Directory, hour: PeriodName) -> io::Result<bool> {
        self.deletions.clear();
        let name = FileName::Hour {
            wall_hour: hour.start,
            stamp: hour.stamp,
        };
        let file = day.open_regular(&name.name())?;
        let read = self.sources.read(&file, &name);
        if let Err(ReadError::Unreadable(kind)) = read {
            return Err(kind.into());
        }
        let whole = if read.is_ok() {
            let newest = self.hour_sources_list(day, hour)?;
            if !self.sources.complete() || self.deletions.is_empty() {
                return Ok(false);
            }
            match newest {
                Newest::Deletable(index) => self.deletions.swap(0, index),
                Newest::Kept => return Ok(false),
                Newest::Gone => {}
            }
            let columns = self.sources.columns();
            match self.verification.columns_intact(columns, &file) {
                Ok(true) => return Ok(true),
                Ok(false) | Err(ReadError::Refused) => {}
                Err(ReadError::Unreadable(kind)) => return Err(kind.into()),
            }
            !self.sources.alone()
        } else {
            self.hour_whole(day, hour)?
        };
        if whole {
            self.hour_file_delete(day, hour.start)?;
            self.pending_hours.first(hour.start);
        } else {
            self.hour_kept(hour.start);
        }
        Err(io::ErrorKind::InvalidData.into())
    }

    /// Lists the minutes of `hour` in `day` against those its file, read last, was made from, and
    /// into `deletions` each it was made from that no open file may still correct.
    fn hour_sources_list(&mut self, day: &Directory, hour: PeriodName) -> io::Result<Newest> {
        let date = date_name(period_day(Period::Hour, hour.start));
        self.deletions.clear();
        let mut newest = Newest::Gone;
        let (sources, deletions) = (&mut self.sources, &mut self.deletions);
        let opens = &self.opens.entries;
        let listed = self
            .listing
            .list_inodes(day, DAY_ENTRIES_MAX, |name, inode| {
                let Ok(
                    minute @ FileName::Minute {
                        wall_minute, stamp, ..
                    },
                ) = name_parse(date.as_str(), name)
                else {
                    return;
                };
                if wall_minute / 60 != hour.start {
                    return;
                }
                sources.listed(&minute);
                let settled = retention_stamp(&minute, opens).is_some();
                let deletable = settled
                    && sources.made_from(minute, inode)
                    && deletions.len() < deletions.capacity();
                if stamp == hour.stamp {
                    newest = if deletable {
                        Newest::Deletable(deletions.len())
                    } else {
                        Newest::Kept
                    };
                }
                if deletable {
                    deletions.push(minute.name());
                }
            })?;
        let past_bound = listed.past_bound;
        self.listed(Ok(listed));
        if past_bound {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(newest)
    }

    /// Whether every minute the file `hour` in `day` was made from is there, by its name alone, as
    /// where the file cannot say what it was made from.
    fn hour_whole(&mut self, day: &Directory, hour: PeriodName) -> io::Result<bool> {
        let mut stamps = [None; 24];
        // Floors to the hour's place in its day.
        let place = usize_from_u64(hour.start % HOURS_PER_DAY);
        stamps[place] = Some(hour.stamp);
        let whole = self.hours_whole(day, hour.start / HOURS_PER_DAY, &stamps)?;
        Ok(whole[place])
    }

    /// The same of each hour of `day`, day `day_number`, whose file has a stamp in `stamps`. The
    /// newest minute of an hour goes first, and its stamp is the file's.
    pub(super) fn hours_whole(
        &mut self,
        day: &Directory,
        day_number: u64,
        stamps: &[Option<u64>; 24],
    ) -> io::Result<[bool; 24]> {
        let date = date_name(day_number);
        let mut whole = [false; 24];
        let listed = self.listing.list(day, DAY_ENTRIES_MAX, |name| {
            if let Ok(FileName::Minute {
                wall_minute, stamp, ..
            }) = name_parse(date.as_str(), name)
            {
                // Both floor, to the minute's hour and to that hour's place in its day.
                let place = usize_from_u64(wall_minute / 60 % HOURS_PER_DAY);
                whole[place] |= stamps[place] == Some(stamp);
            }
        })?;
        self.listed(Ok(listed));
        Ok(whole)
    }

    /// Whether the file of `hour` in `day` is all that is left of a minute it was made from, so
    /// nothing can write it again. A file that cannot say what it was made from, such as another
    /// version's, may be read by a later one, so it counts for the minutes that have gone.
    pub(super) fn hour_alone(&mut self, day: &Directory, hour: u64) -> io::Result<bool> {
        let mut stamps = [0_u64; 8];
        let count = self.period_stamps(day, Period::Hour, hour, &mut stamps)?;
        for &stamp in &stamps[..count] {
            let hour = PeriodName { start: hour, stamp };
            let name = FileName::Hour {
                wall_hour: hour.start,
                stamp,
            };
            let file = day.open_regular(&name.name())?;
            let alone = match self.sources.read(&file, &name) {
                Ok(()) => {
                    self.hour_sources_list(day, hour)?;
                    self.deletions.clear();
                    self.sources.alone()
                }
                Err(ReadError::Refused) => !self.hour_whole(day, hour)?,
                Err(ReadError::Unreadable(kind)) => return Err(kind.into()),
            };
            if alone {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
