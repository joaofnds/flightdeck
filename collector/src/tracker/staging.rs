//! Temporary tracker records for the controlled recorder. These bytes never become
//! recording data. Each length in the checked block index selects one whole record.

mod numbers;
use crate::identity::{IdentityUnavailable, ProcessCreation, ProcessIdentity, ProgramReference};
use crate::processes::{ExitTimeUnavailable, Unreadable, Usage, UsageOverflow};
use crate::programs::Parent;
use crate::tracker::{Event, EventCreation, EventIdentity, EventObservation, ExitSource, Noticed};
use numbers::{Cursor, Writer, signed};
use recording_files::Refusal;
use std::num::NonZeroU64;

// A full exit has 14 counters, two creation IDs, a watch and an exit time.
// The pid and two pid versions each take at most five bytes, plus six tags.
pub const BYTES_MAX: usize = 18 * 9 + 3 * 5 + 6;
const _: () = assert!(BYTES_MAX <= 255);
/// Writing a record's last number can touch bytes past the record.
pub const ROOM_BYTES: usize = BYTES_MAX + numbers::SPILL_BYTES;
const START: u8 = 0;
const START_WITH_COALITION: u8 = 1;
const EXEC: u8 = 2;
const ON_EXIT: u8 = 3;
const ALREADY_EXITED: u8 = 4;

pub struct Records<'a> {
    pub lengths: &'a [u8],
    pub bytes: &'a [u8],
}

impl Records<'_> {
    /// A later record can fail. Publish the page only after the whole block succeeds.
    pub fn visit(self, mut take: impl FnMut(&EventObservation)) -> Result<(), Refusal> {
        let mut bytes = self.bytes;
        for &length in self.lengths {
            let (record, rest) = bytes.split_at_checked(usize::from(length)).ok_or(Refusal)?;
            // Borrow the decoder's result in place. Moving it copies even the unused counters.
            let Ok(observation) = &decode(record) else {
                return Err(Refusal);
            };
            if let EventCreation::Program(ProcessIdentity::Measured { program, .. }, _) =
                observation.identity.creation
                && crate::usize_from_u32(program.number())
                    >= recording_files::bounds::RUN_PROGRAMS_MAX
            {
                return Err(Refusal);
            }

            take(observation);
            bytes = rest;
        }

        if !bytes.is_empty() {
            return Err(Refusal);
        }

        Ok(())
    }
}

/// A start replaces the previous owner of the PID even without a known coalition.
/// An exit with a final reading affects which member can account for the coalition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub pid: i32,
    pub read: bool,
    pub start: Option<(u64, Option<ProcessCreation>)>,
}

pub fn encode_into(
    event: &Event,
    identity: &EventIdentity,
    buffer: &mut [u8; ROOM_BYTES],
) -> Result<usize, Refusal> {
    let mut writer = Writer::new(buffer);
    encode_pair(&mut writer, event, identity)?;

    Ok(writer.length())
}

/// Projects membership only. The caller must still decode each record before publishing.
pub fn membership(bytes: &[u8]) -> Result<Option<Change>, Refusal> {
    let mut cursor = Cursor::new(bytes);
    let (kind, pid) = decode_header(&mut cursor)?;
    if kind == EXEC {
        return Ok(None);
    }

    let mut change = Change {
        pid,
        read: false,
        start: None,
    };
    match kind {
        START => {}
        START_WITH_COALITION => {
            let coalition = cursor.unsigned()?;
            let creation = match cursor.byte()? {
                0 | 3 => None,
                1 => Some(decode_creation(&mut cursor)?),
                2 => {
                    decode_reason(cursor.byte()?)?;
                    Some(decode_creation(&mut cursor)?)
                }
                _ => return Err(Refusal),
            };
            change.start = Some((coalition, creation));
        }
        ON_EXIT | ALREADY_EXITED => {
            change.read = match cursor.byte()? {
                0 => true,
                1 | 2 => false,
                _ => return Err(Refusal),
            }
        }
        _ => return Err(Refusal),
    }

    Ok(Some(change))
}

pub fn decode(bytes: &[u8]) -> Result<EventObservation, Refusal> {
    let mut cursor = Cursor::new(bytes);
    let (kind, pid) = decode_header(&mut cursor)?;
    let event = match kind {
        START => Event::Start {
            pid,
            coalition: None,
        },
        START_WITH_COALITION => Event::Start {
            pid,
            coalition: Some(cursor.unsigned()?),
        },
        EXEC => Event::Exec { pid },
        ON_EXIT | ALREADY_EXITED => Event::Exit {
            pid,
            noticed: if kind == ON_EXIT {
                Noticed::OnExit
            } else {
                Noticed::AlreadyExited
            },
            last: decode_usage(&mut cursor)?,
        },
        _ => return Err(Refusal),
    };
    let creation = match event {
        Event::Exit { .. } => EventCreation::Exit(decode_exit(&mut cursor)?),
        Event::Start { .. } | Event::Exec { .. } => decode_program(&mut cursor)?,
    };
    if cursor.remaining() != 0 {
        return Err(Refusal);
    }

    Ok(EventObservation {
        event,
        identity: EventIdentity { pid, creation },
    })
}

fn decode_header(cursor: &mut Cursor<'_>) -> Result<(u8, i32), Refusal> {
    let kind = cursor.byte()?;
    let pid = cursor.signed_i32()?;
    if !(0..=crate::processes::PID_MAX).contains(&pid) {
        return Err(Refusal);
    }

    Ok((kind, pid))
}

fn encode_pair(
    writer: &mut Writer<'_>,
    event: &Event,
    identity: &EventIdentity,
) -> Result<(), Refusal> {
    let header = |writer: &mut Writer<'_>, kind: u8, pid: i32| {
        if pid != identity.pid || !(0..=crate::processes::PID_MAX).contains(&pid) {
            return Err(Refusal);
        }

        writer.byte(kind);
        writer.numbers([signed(pid)]);

        Ok(())
    };

    match event {
        Event::Start { pid, coalition } => {
            if let Some(coalition) = coalition {
                header(writer, START_WITH_COALITION, *pid)?;
                writer.numbers([*coalition]);
            } else {
                header(writer, START, *pid)?;
            }

            encode_program(writer, &identity.creation)
        }
        Event::Exec { pid } => {
            header(writer, EXEC, *pid)?;
            encode_program(writer, &identity.creation)
        }
        Event::Exit { pid, last, noticed } => {
            let EventCreation::Exit(source) = &identity.creation else {
                return Err(Refusal);
            };
            let kind = match noticed {
                Noticed::OnExit => ON_EXIT,
                Noticed::AlreadyExited => ALREADY_EXITED,
            };
            header(writer, kind, *pid)?;
            encode_usage(writer, last);
            encode_exit(writer, source);

            Ok(())
        }
    }
}

fn encode_program(writer: &mut Writer<'_>, observed: &EventCreation) -> Result<(), Refusal> {
    let (identity, parent) = match observed {
        EventCreation::NotApplicable => {
            writer.byte(0);
            return Ok(());
        }
        EventCreation::Program(identity, parent) => (identity, parent),
        EventCreation::Exit(_) => return Err(Refusal),
    };

    match identity {
        ProcessIdentity::Measured { creation, program } => {
            writer.byte(1);
            encode_creation(writer, *creation);
            writer.numbers([u64::from(program.number())]);
        }
        ProcessIdentity::Unavailable { creation, reason } => {
            writer.byte(if creation.is_some() { 2 } else { 3 });
            writer.byte(encode_reason(*reason));
            if let Some(creation) = creation {
                encode_creation(writer, *creation);
            }
        }
    }

    encode_parent(writer, *parent);

    Ok(())
}

fn decode_program(cursor: &mut Cursor<'_>) -> Result<EventCreation, Refusal> {
    let identity = match cursor.byte()? {
        0 => return Ok(EventCreation::NotApplicable),
        1 => ProcessIdentity::Measured {
            creation: decode_creation(cursor)?,
            program: ProgramReference::entry(cursor.unsigned_u32()?),
        },
        code @ (2 | 3) => ProcessIdentity::Unavailable {
            reason: decode_reason(cursor.byte()?)?,
            creation: if code == 2 {
                Some(decode_creation(cursor)?)
            } else {
                None
            },
        },
        _ => return Err(Refusal),
    };

    Ok(EventCreation::Program(identity, decode_parent(cursor)?))
}

fn encode_usage(writer: &mut Writer<'_>, last: &Result<Usage, Unreadable>) {
    let usage = match last {
        Ok(usage) => usage,
        Err(Unreadable::Refused) => return writer.byte(1),
        Err(Unreadable::Gone) => return writer.byte(2),
    };

    writer.byte(0);
    writer.numbers([
        usage.awake_ns_at_start,
        usage.user_ns,
        usage.system_ns,
        usage.energy_nj,
        usage.instructions,
        usage.fastest_ns,
        usage.cycles,
        usage.idle_wakeups,
        usage.interrupt_wakeups,
        usage.pageins,
        usage.resident_bytes,
        usage.footprint_bytes,
        usage.disk_read_bytes,
        usage.disk_written_bytes,
    ]);
}

fn decode_usage(cursor: &mut Cursor<'_>) -> Result<Result<Usage, Unreadable>, Refusal> {
    match cursor.byte()? {
        0 => {
            let [
                awake_ns_at_start,
                user_ns,
                system_ns,
                energy_nj,
                instructions,
                fastest_ns,
                cycles,
                idle_wakeups,
                interrupt_wakeups,
                pageins,
                resident_bytes,
                footprint_bytes,
                disk_read_bytes,
                disk_written_bytes,
            ] = cursor.numbers()?;
            Ok(Ok(Usage {
                awake_ns_at_start,
                user_ns,
                system_ns,
                energy_nj,
                instructions,
                fastest_ns,
                cycles,
                idle_wakeups,
                interrupt_wakeups,
                pageins,
                resident_bytes,
                footprint_bytes,
                disk_read_bytes,
                disk_written_bytes,
            }))
        }
        1 => Ok(Err(Unreadable::Refused)),
        2 => Ok(Err(Unreadable::Gone)),
        _ => Err(Refusal),
    }
}

fn encode_exit(writer: &mut Writer<'_>, source: &ExitSource) {
    match source.creation {
        Ok(creation) => {
            writer.byte(0);
            encode_creation(writer, creation);
        }
        Err(reason) => writer.byte(encode_reason(reason)),
    }
    encode_parent(writer, source.parent);
    writer.byte(u8::from(source.watched_unique_id.is_some()));
    if let Some(watched) = source.watched_unique_id {
        writer.numbers([watched]);
    }

    match source.exit_awake_ns {
        Ok(time) => {
            writer.byte(0);
            writer.numbers([time]);
        }
        Err(ExitTimeUnavailable::Unread) => writer.byte(1),
        Err(ExitTimeUnavailable::Live) => writer.byte(2),
        Err(ExitTimeUnavailable::Overflow) => writer.byte(3),
    }
    let UsageOverflow {
        start,
        user,
        system,
    } = source.overflow;

    writer.byte(u8::from(start) | u8::from(user) << 1 | u8::from(system) << 2);
}

fn decode_exit(cursor: &mut Cursor<'_>) -> Result<ExitSource, Refusal> {
    let creation = match cursor.byte()? {
        0 => Ok(decode_creation(cursor)?),
        code => Err(decode_reason(code)?),
    };
    let parent = decode_parent(cursor)?;
    let watched_unique_id = match cursor.byte()? {
        0 => None,
        1 => Some(cursor.unsigned()?),
        _ => return Err(Refusal),
    };
    let exit_awake_ns = match cursor.byte()? {
        0 => Ok(cursor.unsigned()?),
        1 => Err(ExitTimeUnavailable::Unread),
        2 => Err(ExitTimeUnavailable::Live),
        3 => Err(ExitTimeUnavailable::Overflow),
        _ => return Err(Refusal),
    };
    let flags = cursor.byte()?;
    if flags > 7 {
        return Err(Refusal);
    }

    Ok(ExitSource {
        creation,
        parent,
        watched_unique_id,
        exit_awake_ns,
        overflow: UsageOverflow {
            start: flags & 1 != 0,
            user: flags & 2 != 0,
            system: flags & 4 != 0,
        },
    })
}

fn encode_creation(writer: &mut Writer<'_>, creation: ProcessCreation) {
    writer.numbers([creation.unique_id, signed(creation.pid_version)]);
}

fn decode_creation(cursor: &mut Cursor<'_>) -> Result<ProcessCreation, Refusal> {
    Ok(ProcessCreation {
        unique_id: cursor.unsigned()?,
        pid_version: cursor.signed_i32()?,
    })
}

fn encode_parent(writer: &mut Writer<'_>, parent: Option<Parent>) {
    let Some(parent) = parent else {
        return writer.numbers([0]);
    };

    writer.numbers([parent.unique_id.get(), signed(parent.original_pid_version)]);
}

fn decode_parent(cursor: &mut Cursor<'_>) -> Result<Option<Parent>, Refusal> {
    let Some(unique_id) = NonZeroU64::new(cursor.unsigned()?) else {
        return Ok(None);
    };

    Ok(Some(Parent {
        unique_id,
        original_pid_version: cursor.signed_i32()?,
    }))
}

fn encode_reason(reason: IdentityUnavailable) -> u8 {
    match reason {
        IdentityUnavailable::Refused => 1,
        IdentityUnavailable::Gone => 2,
        IdentityUnavailable::Unsupported => 3,
        IdentityUnavailable::Changed => 4,
        IdentityUnavailable::Invalid => 5,
        IdentityUnavailable::Exhausted => 6,
    }
}

fn decode_reason(code: u8) -> Result<IdentityUnavailable, Refusal> {
    match code {
        1 => Ok(IdentityUnavailable::Refused),
        2 => Ok(IdentityUnavailable::Gone),
        3 => Ok(IdentityUnavailable::Unsupported),
        4 => Ok(IdentityUnavailable::Changed),
        5 => Ok(IdentityUnavailable::Invalid),
        6 => Ok(IdentityUnavailable::Exhausted),
        _ => Err(Refusal),
    }
}

#[cfg(test)]
pub(crate) mod tests;
