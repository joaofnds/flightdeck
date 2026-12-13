//! A consecutive range of ticks and wall seconds of one sealed minute.
//! A missed tick or a clock adjustment starts another range.
use crate::minute::MinuteFile;
use crate::names::FileName;
use crate::varint::{Cursor, Writer};
use crate::{ReadAt, ReadError, Refusal};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Source {
    pub(crate) minute: u64,
    pub(crate) run: [u8; 16],
    pub(crate) part: u32,
    pub(crate) tick: u64,
    pub(crate) offset: u64,
    pub(crate) count: u64,
    stamp: u64,
    inode: u64,
}

impl Source {
    pub(crate) fn generation(&self) -> (FileName, u64) {
        (
            FileName::Minute {
                wall_minute: self.minute,
                run: self.run,
                part: self.part,
                stamp: self.stamp,
            },
            self.inode,
        )
    }

    pub(crate) fn collect(
        minute: &mut MinuteFile,
        file: &(impl ReadAt + ?Sized),
        inode: u64,
        sources: &mut Vec<Self>,
        limit: usize,
    ) -> Result<(), ReadError> {
        let header = minute.header();
        let base = Self {
            minute: header.wall_minute,
            run: header.run,
            part: header.part,
            tick: 0,
            offset: 0,
            count: 1,
            stamp: header.stamp,
            inode,
        };
        let start = sources.len();
        let mut full = false;
        minute.seconds_each(file, |tick| {
            let offset = (tick.wall_ns / 1_000_000_000) % 60; // floors
            if let Some(last) = sources[start..].last_mut()
                && last.tick.checked_add(last.count) == Some(tick.tick)
                && last.offset.strict_add(last.count) == offset
            {
                last.count = last.count.strict_add(1);
            } else if sources.len() < limit {
                sources.push(Self {
                    tick: tick.tick,
                    offset,
                    ..base
                });
            } else {
                full = true;
            }
        })?;
        if full {
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    pub(super) fn write(&self, values: &mut Writer<'_>) -> Result<(), Refusal> {
        values.unsigned(self.minute)?;
        values.bytes(&self.run)?;
        values.unsigned(u64::from(self.part))?;
        values.unsigned(self.stamp)?;
        values.unsigned(self.inode)?;
        values.unsigned(self.tick)?;
        values.unsigned(self.offset)?;
        values.unsigned(self.count)
    }

    pub(super) fn read(cursor: &mut Cursor<'_>) -> Result<Self, Refusal> {
        let minute = cursor.unsigned()?;
        let mut run = [0; 16];
        run.copy_from_slice(cursor.take(16)?);
        let source = Self {
            minute,
            run,
            part: cursor.unsigned_u32()?,
            stamp: cursor.unsigned()?,
            inode: cursor.unsigned()?,
            tick: cursor.unsigned()?,
            offset: cursor.unsigned()?,
            count: cursor.unsigned()?,
        };
        if source.count == 0
            || source
                .offset
                .checked_add(source.count)
                .is_none_or(|end| end > 60)
            || source
                .tick
                .checked_add(source.count.strict_sub(1))
                .is_none()
        {
            return Err(Refusal);
        }
        Ok(source)
    }
}
