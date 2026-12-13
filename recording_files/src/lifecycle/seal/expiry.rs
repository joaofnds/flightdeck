//! A failed publication may leave the open part as the only usable copy. Its name
//! has no expiry stamp. Check the complete input and its destination before removal.
use std::io;

use super::{
    Build, Crash, DELETIONS_PER_PASS_MAX, MINUTES_PER_DAY, Notice, OpenListed, PassStep,
    RetentionPeriod, Sealer, Step, Steps, date_name, name_parse, sync_noted,
};

impl<Builder: Build> Sealer<Builder> {
    pub(super) fn expire_closed(
        &mut self,
        period: RetentionPeriod,
        steps: Steps<'_>,
    ) -> Result<usize, Crash> {
        let closed_below = self.shared.closed_below();
        let mut removed = 0_usize;
        for index in 0..self.opens.entries.len() {
            if removed == DELETIONS_PER_PASS_MAX {
                break;
            }
            let listed = self.opens.entries[index];
            if listed.run == self.run && listed.part >= closed_below {
                continue;
            }
            if !self.check_expiry(listed, self.clock.kept_from(period)) {
                continue;
            }
            match self.expire_part(listed, period) {
                Ok(true) => {
                    removed = removed.strict_add(1);
                    steps(Step::RetentionDeleted)?;
                }
                Ok(false) => {}
                Err(error) => self.notice(Notice::Failed {
                    step: PassStep::Delete,
                    error: error.kind(),
                }),
            }
        }
        if removed > 0 {
            if let Err(error) = sync_noted(&self.open, &mut self.notices) {
                self.notice(Notice::Failed {
                    step: PassStep::Delete,
                    error: error.kind(),
                });
            }
            self.opens_list();
        }
        Ok(removed)
    }

    fn expire_part(&mut self, listed: OpenListed, period: RetentionPeriod) -> io::Result<bool> {
        let file = self.open.open_regular(&listed.name)?;
        let recovered = self.reader.read_tables(&file, &mut self.tables);
        if let Some(error) = recovered.unreadable {
            return Err(error.into());
        }
        if !recovered.header
            || recovered.whole_length != file.metadata()?.len()
            || self.tables.ticks.is_empty()
            || name_parse("open", listed.name.as_str())?
                .open_check(&self.tables)
                .is_err()
        {
            return Ok(false);
        }
        let newest = self.newest_place(&self.tables)?;
        if !self.clock.expired(newest, period) {
            return Ok(false);
        }
        // A longer minute can still hold newer rows after a cleanly truncated
        // open file. Leave that pair to verified recovery, even on a full disk.
        let minute = self.tables.wall_minute;
        let date = date_name(minute / MINUTES_PER_DAY);
        match self.root.open_real_directory(&date) {
            Ok(day) => {
                if self
                    .minute_stamp(&day, minute, listed.run, listed.part)?
                    .is_some()
                {
                    return Ok(false);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        self.open.remove(&listed.name)?;
        Ok(true)
    }
}
