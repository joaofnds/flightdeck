//! Evidence attached to one exit. The enclosing event carries the process and program,
//! its tick carries the observation clocks, and the file identifies the boot and run.
use std::num::NonZeroU64;

use crate::Refusal;
use crate::second::{Attribution, ProgramUnavailable};
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitEvidence {
    pub watched_unique_id: Option<NonZeroU64>,
    /// Present only when the creation on both sides of the read agreed with the watch.
    pub pid_version: Option<i32>,
    pub parent: Option<Parent>,
    pub exit_awake_ns: Result<u64, ExitTimeUnavailable>,
    pub cpu: ExitCPU,
    pub image: Result<Image, ProgramUnavailable>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parent {
    pub unique_id: NonZeroU64,
    pub original_pid_version: i32,
}

/// The CPU a process ran for over its lifetime, as far as its exit evidence shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitCPU {
    Verified(FinalCPU),
    /// Cumulative nanoseconds an earlier read of the watched process saw. The final read
    /// failed for `reason`, so the lifetime total is at least this and may be more.
    Minimum {
        user_ns: u64,
        system_ns: u64,
        reason: FinalCPUUnavailable,
    },
    Unavailable(FinalCPUUnavailable),
}

/// Cumulative nanoseconds from the final usage read. An absent field overflowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FinalCPU {
    pub user_ns: Option<u64>,
    pub system_ns: Option<u64>,
    pub start_awake_ns: Option<u64>,
}

/// Inclusive observations of the program, not the times of exec and exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image {
    pub first_tick: u64,
    pub last_tick: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitTimeUnavailable {
    Unread,
    Live,
    Overflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalCPUUnavailable {
    UsageRefused,
    UsageGone,
    Creation(ProgramUnavailable),
    NoExitWitness,
    UnverifiedWatch,
    DifferentCreation,
}

// Four tags, eight u64s and two zigzag i32s. The length excludes its own byte.
const PAYLOAD_BYTES_MAX: usize = 4 + 8 * VARINT_BYTES_MAX + 2 * 5;
pub(crate) const EXIT_BYTES_MAX: usize = 1 + PAYLOAD_BYTES_MAX;
const _: () = assert!(PAYLOAD_BYTES_MAX < 128);
// A minimum's tag, reason, detail and two counters fit where three verified counters do.
const _: () = assert!(3 + 2 * VARINT_BYTES_MAX <= 1 + 3 * VARINT_BYTES_MAX);
const _: () = assert!(size_of::<Option<ExitEvidence>>() <= 120);

impl ExitEvidence {
    pub(crate) fn read(cursor: &mut Cursor<'_>) -> Result<Self, Refusal> {
        let length = usize::from(cursor.byte()?);
        if length > PAYLOAD_BYTES_MAX {
            return Err(Refusal);
        }

        let mut payload = Cursor::new(cursor.take(length)?);
        let flags = payload.byte()?;
        if flags > 3 {
            return Err(Refusal);
        }

        let watched_unique_id = NonZeroU64::new(payload.unsigned()?);
        let pid_version = (flags & 1 != 0).then(|| payload.signed_i32()).transpose()?;
        let parent = if flags & 2 != 0 {
            Some(Parent {
                unique_id: NonZeroU64::new(payload.unsigned()?).ok_or(Refusal)?,
                original_pid_version: payload.signed_i32()?,
            })
        } else {
            None
        };
        let exit_awake_ns = match payload.byte()? {
            0 => Ok(payload.unsigned()?),
            1 => Err(ExitTimeUnavailable::Unread),
            2 => Err(ExitTimeUnavailable::Live),
            3 => Err(ExitTimeUnavailable::Overflow),
            _ => return Err(Refusal),
        };
        let cpu = Self::read_cpu(&mut payload)?;
        let image = match payload.byte()? {
            0 => Ok(Image {
                first_tick: payload.unsigned()?,
                last_tick: payload.unsigned()?,
            }),
            code => Err(Self::read_reason(code)?),
        };
        if !payload.is_empty() {
            return Err(Refusal);
        }

        let exit = Self {
            watched_unique_id,
            pid_version,
            parent,
            exit_awake_ns,
            cpu,
            image,
        };
        exit.check()?;

        Ok(exit)
    }

    fn read_cpu(cursor: &mut Cursor<'_>) -> Result<ExitCPU, Refusal> {
        match cursor.byte()? {
            mask @ 0..=7 => {
                let mut field = |bit| (mask & bit == 0).then(|| cursor.unsigned()).transpose();
                Ok(ExitCPU::Verified(FinalCPU {
                    user_ns: field(1)?,
                    system_ns: field(2)?,
                    start_awake_ns: field(4)?,
                }))
            }
            14 => {
                let code = cursor.byte()?;
                let reason = Self::read_cpu_reason(cursor, code)?;
                Ok(ExitCPU::Minimum {
                    user_ns: cursor.unsigned()?,
                    system_ns: cursor.unsigned()?,
                    reason,
                })
            }
            code => Ok(ExitCPU::Unavailable(Self::read_cpu_reason(cursor, code)?)),
        }
    }

    fn read_cpu_reason(cursor: &mut Cursor<'_>, code: u8) -> Result<FinalCPUUnavailable, Refusal> {
        let reason = match code {
            8 => FinalCPUUnavailable::UsageRefused,
            9 => FinalCPUUnavailable::UsageGone,
            10 => FinalCPUUnavailable::NoExitWitness,
            11 => FinalCPUUnavailable::UnverifiedWatch,
            12 => FinalCPUUnavailable::DifferentCreation,
            13 => FinalCPUUnavailable::Creation(Self::read_reason(cursor.byte()?)?),
            _ => return Err(Refusal),
        };

        Ok(reason)
    }

    fn read_reason(code: u8) -> Result<ProgramUnavailable, Refusal> {
        match Attribution::from_code(code) {
            Some(Attribution::ProgramUnread(reason)) => Ok(reason),
            _ => Err(Refusal),
        }
    }

    pub(crate) fn write(&self, writer: &mut Writer<'_>) -> Result<(), Refusal> {
        self.check()?;

        let mut bytes = [0; EXIT_BYTES_MAX];
        let mut payload = Writer::new(&mut bytes[1..]);
        let flags = u8::from(self.pid_version.is_some()) | (u8::from(self.parent.is_some()) << 1);
        payload.byte(flags)?;
        payload.unsigned(self.watched_unique_id.map_or(0, NonZeroU64::get))?;
        if let Some(version) = self.pid_version {
            payload.signed(i64::from(version))?;
        }
        if let Some(parent) = self.parent {
            payload.unsigned(parent.unique_id.get())?;
            payload.signed(i64::from(parent.original_pid_version))?;
        }

        match self.exit_awake_ns {
            Ok(value) => {
                payload.byte(0)?;
                payload.unsigned(value)?;
            }
            Err(ExitTimeUnavailable::Unread) => payload.byte(1)?,
            Err(ExitTimeUnavailable::Live) => payload.byte(2)?,
            Err(ExitTimeUnavailable::Overflow) => payload.byte(3)?,
        }
        self.write_cpu(&mut payload)?;
        match self.image {
            Ok(image) => {
                payload.byte(0)?;
                payload.unsigned(image.first_tick)?;
                payload.unsigned(image.last_tick)?;
            }
            Err(reason) => payload.byte(Attribution::ProgramUnread(reason).code())?,
        }

        let length = payload.length();
        bytes[0] = u8::try_from(length).map_err(|_| Refusal)?;
        writer.bytes(&bytes[..=length])
    }

    fn write_cpu(&self, writer: &mut Writer<'_>) -> Result<(), Refusal> {
        match self.cpu {
            ExitCPU::Verified(cpu) => {
                let mask = u8::from(cpu.user_ns.is_none())
                    | (u8::from(cpu.system_ns.is_none()) << 1)
                    | (u8::from(cpu.start_awake_ns.is_none()) << 2);
                writer.byte(mask)?;
                for value in [cpu.user_ns, cpu.system_ns, cpu.start_awake_ns]
                    .into_iter()
                    .flatten()
                {
                    writer.unsigned(value)?;
                }
                Ok(())
            }
            ExitCPU::Minimum {
                user_ns,
                system_ns,
                reason,
            } => {
                writer.byte(14)?;
                Self::write_cpu_reason(reason, writer)?;
                writer.unsigned(user_ns)?;
                writer.unsigned(system_ns)
            }
            ExitCPU::Unavailable(reason) => Self::write_cpu_reason(reason, writer),
        }
    }

    fn write_cpu_reason(
        reason: FinalCPUUnavailable,
        writer: &mut Writer<'_>,
    ) -> Result<(), Refusal> {
        match reason {
            FinalCPUUnavailable::UsageRefused => writer.byte(8),
            FinalCPUUnavailable::UsageGone => writer.byte(9),
            FinalCPUUnavailable::NoExitWitness => writer.byte(10),
            FinalCPUUnavailable::UnverifiedWatch => writer.byte(11),
            FinalCPUUnavailable::DifferentCreation => writer.byte(12),
            FinalCPUUnavailable::Creation(reason) => {
                writer.byte(13)?;
                writer.byte(Attribution::ProgramUnread(reason).code())
            }
        }
    }

    /// A valid payload can still name the wrong process or a future observation.
    pub(crate) fn check_event(
        &self,
        identity: &crate::second::ProcessIdentity,
        named: bool,
        tick: u64,
        noticed: u8,
    ) -> Result<(), Refusal> {
        if !matches!(noticed, 1 | 2) || (noticed == 2 && self.watched_unique_id.is_some()) {
            return Err(Refusal);
        }

        if let Some(version) = self.pid_version {
            if version != identity.pid_version
                || self.watched_unique_id.map(NonZeroU64::get) != Some(identity.unique_id)
            {
                return Err(Refusal);
            }
        } else if identity.unique_id != 0 {
            return Err(Refusal);
        }

        if self
            .exit_awake_ns
            .is_ok_and(|exit| exit < identity.start_awake_ns)
        {
            return Err(Refusal);
        }

        if let ExitCPU::Verified(cpu) = &self.cpu
            && cpu
                .start_awake_ns
                .is_some_and(|start| start != identity.start_awake_ns)
        {
            return Err(Refusal);
        }

        if self.image.is_ok_and(|image| image.last_tick > tick) || (self.image.is_err() && named) {
            return Err(Refusal);
        }

        Ok(())
    }

    fn check(&self) -> Result<(), Refusal> {
        let matched = self.pid_version.is_some();
        let watched = self.watched_unique_id.is_some();
        if self
            .parent
            .is_some_and(|parent| Some(parent.unique_id) == self.watched_unique_id)
        {
            return Err(Refusal);
        }

        if let (ExitCPU::Verified(cpu), Ok(exit)) = (&self.cpu, self.exit_awake_ns)
            && cpu.start_awake_ns.is_some_and(|start| start > exit)
        {
            return Err(Refusal);
        }

        if matched && !watched {
            return Err(Refusal);
        }

        if !matched
            && (self.parent.is_some()
                || self.image.is_ok()
                || self.exit_awake_ns != Err(ExitTimeUnavailable::Unread))
        {
            return Err(Refusal);
        }

        if self
            .image
            .is_ok_and(|image| image.last_tick < image.first_tick)
        {
            return Err(Refusal);
        }

        self.check_cpu()
    }

    fn check_cpu(&self) -> Result<(), Refusal> {
        let matched = self.pid_version.is_some();
        let watched = self.watched_unique_id.is_some();
        // A nonzero native exit clock can overflow nanoseconds and still prove exit.
        let witnessed = matches!(
            self.exit_awake_ns,
            Ok(1..) | Err(ExitTimeUnavailable::Overflow)
        );
        let reason = match self.cpu {
            ExitCPU::Verified(_) if matched && witnessed => return Ok(()),
            // The watch's kernel ID ties the earlier read to this process, never the pid
            // alone, and a reason that names another process or no verified watch would
            // move that process's CPU onto this one. An unmatched exit's image failure comes
            // from its creation read, so a changed image says the watch changed as well.
            ExitCPU::Minimum { reason, .. }
                if watched
                    && (matched || self.image != Err(ProgramUnavailable::Changed))
                    && !matches!(
                        reason,
                        FinalCPUUnavailable::DifferentCreation
                            | FinalCPUUnavailable::UnverifiedWatch
                            | FinalCPUUnavailable::Creation(ProgramUnavailable::Changed)
                    ) =>
            {
                reason
            }
            ExitCPU::Unavailable(reason) => reason,
            ExitCPU::Verified(_) | ExitCPU::Minimum { .. } => return Err(Refusal),
        };
        match reason {
            FinalCPUUnavailable::UsageRefused | FinalCPUUnavailable::UsageGone
                if self.exit_awake_ns == Err(ExitTimeUnavailable::Unread) =>
            {
                Ok(())
            }
            FinalCPUUnavailable::Creation(_) if !matched => Ok(()),
            FinalCPUUnavailable::NoExitWitness if matched && !witnessed => Ok(()),
            FinalCPUUnavailable::UnverifiedWatch if !watched => Ok(()),
            FinalCPUUnavailable::DifferentCreation if watched && !matched => Ok(()),
            _ => Err(Refusal),
        }
    }
}
