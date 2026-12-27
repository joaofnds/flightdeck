//! An event page has no process readings or future ticks. Store each creation
//! beside its event and build the process table only if someone reads the page.
use std::io::{self, Write};

use super::{Counts, OpenHeader, PIECE_LAST, ProgramIndex, Programs, RecordWriter, tick_encode};
use crate::Refusal;
use crate::bounds::{
    FACTS_BYTES_MAX, PIECE_RAW_BYTES_MAX, PIECES_MAX, PROGRAM_TEXT_BYTES_MAX, RUN_PROGRAMS_MAX,
};
use crate::convert::{u64_from_usize, usize_from_u32};
use crate::read::incident::TRIAL_PAGE_EVENTS;
use crate::second::{EventKind, ExitNoticed, PROGRAM_UNREAD, ProcessIdentity, Second, SecondEvent};
use crate::varint::{VARINT_BYTES_MAX, Writer, zigzag};

pub(super) const ITEM_RUN: u8 = 13;
pub(super) const RUN_MAX: usize = 512;
pub(super) const EVIDENCE: u8 = 8;
// Tag, count and first number, then kind, four identity fields, program,
// coalition and exit payload. The last two never occur together.
const RUN_BYTES_MAX: usize =
    1 + 2 * VARINT_BYTES_MAX + RUN_MAX * (1 + 6 * VARINT_BYTES_MAX + crate::exit::EXIT_BYTES_MAX);
const _: () = assert!(RUN_BYTES_MAX <= PIECE_RAW_BYTES_MAX);
const _: () = assert!(TRIAL_PAGE_EVENTS <= crate::bounds::SECOND_EVENTS_MAX);
// One tick, shared program text, and a tag, a flag and two lengths per name.
// Each subsequent run can force at most one more piece.
const PREFIX_MAX: usize =
    super::ITEM_BYTES_MAX + PROGRAM_TEXT_BYTES_MAX + TRIAL_PAGE_EVENTS * (2 + 2 * VARINT_BYTES_MAX);
const _: () = assert!(
    1 + PREFIX_MAX / (PIECE_RAW_BYTES_MAX - super::ITEM_BYTES_MAX)
        + TRIAL_PAGE_EVENTS.div_ceil(RUN_MAX)
        <= PIECES_MAX
);

// Deltas are modulo the field width. Even a reused PID or a transition
// across the signed boundary recovers all the bits of the original value.
pub(super) const BASE: ProcessIdentity = ProcessIdentity {
    pid: 0,
    unique_id: 0,
    pid_version: 0,
    start_awake_ns: 0,
};

pub struct JournalPageWriter {
    records: RecordWriter,
    programs: ProgramIndex,
}

impl JournalPageWriter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            records: RecordWriter::new(),
            programs: ProgramIndex::new(TRIAL_PAGE_EVENTS),
        }
    }

    /// The caller publishes only whole pages. An error leaves the sink unpublished.
    pub fn write(
        &mut self,
        header: &OpenHeader<'_>,
        page: &Second,
        programs: &impl Programs,
        sink: &mut impl Write,
    ) -> io::Result<()> {
        if !(1..=TRIAL_PAGE_EVENTS).contains(&page.events.len())
            || !page.machine.is_empty()
            || !page.labels.is_empty()
            || !page.label_text.is_empty()
            || !page.processes.is_empty()
            || !page.network.is_empty()
            || !page.coalitions.is_empty()
            || header.facts.len() > FACTS_BYTES_MAX
            || header.wall_minute != page.tick.wall_ns / super::reader::MINUTE_NS
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }

        self.programs.undo();
        self.records.header(header, sink)?;
        self.records
            .item(sink, |writer| tick_encode(page, writer))?;
        let mut counts = Counts::default();
        for event in &page.events {
            if event.program != PROGRAM_UNREAD && usize_from_u32(event.program) >= RUN_PROGRAMS_MAX
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let (_, new) = self.programs.number(&mut counts, event.program, programs);
            if let Some(entry) = new {
                self.records.program_item(entry, programs, sink)?;
            }
        }

        let first = page.events[0].number;
        for (index, events) in page.events.chunks(RUN_MAX).enumerate() {
            let offset = index.strict_mul(RUN_MAX);
            let start = first.checked_add(u64_from_usize(offset)).ok_or(Refusal)?;
            self.records.bounded_item::<RUN_BYTES_MAX>(sink, |writer| {
                write_run(
                    events,
                    start,
                    page.tick.tick,
                    &self.programs.entries,
                    writer,
                )
            })?;
        }
        self.records.flush_piece(PIECE_LAST, sink)?;
        Ok(())
    }
}

impl Default for JournalPageWriter {
    fn default() -> Self {
        Self::new()
    }
}

fn write_run(
    events: &[SecondEvent],
    first: u64,
    tick: u64,
    programs: &[u32],
    writer: &mut Writer<'_>,
) -> Result<(), Refusal> {
    writer.byte(ITEM_RUN)?;
    writer.unsigned(u64_from_usize(events.len()))?;
    writer.unsigned(first)?;
    let mut previous = BASE;
    for (index, event) in events.iter().enumerate() {
        if first == 0 || first.checked_add(u64_from_usize(index)) != Some(event.number) {
            return Err(Refusal);
        }

        let slot = if event.program == PROGRAM_UNREAD {
            0
        } else {
            programs[usize_from_u32(event.program)]
        };
        write_run_identity(event, &previous, slot, writer)?;
        previous = event.identity;
        write_kind(event, tick, writer)?;
    }
    Ok(())
}

fn write_run_identity(
    event: &SecondEvent,
    previous: &ProcessIdentity,
    slot: u32,
    writer: &mut Writer<'_>,
) -> Result<(), Refusal> {
    let identity = &event.identity;
    let fields = [
        zigzag(i64::from(identity.pid.wrapping_sub(previous.pid))),
        zigzag(
            identity
                .unique_id
                .wrapping_sub(previous.unique_id)
                .cast_signed(),
        ),
        zigzag(i64::from(identity.pid_version)),
        zigzag(
            identity
                .start_awake_ns
                .wrapping_sub(previous.start_awake_ns)
                .cast_signed(),
        ),
        if slot == super::PROGRAM_LEFT_OUT {
            0
        } else {
            u64::from(slot)
        },
    ];

    // Adjacent events often need just one byte per field. Check room once for all five.
    if fields.iter().fold(0, |bits, field| bits | field) < 128 {
        return writer.bytes(&fields.map(|field| field.to_le_bytes()[0]));
    }

    for field in fields {
        writer.unsigned(field)?;
    }

    Ok(())
}

fn write_kind(event: &SecondEvent, tick: u64, writer: &mut Writer<'_>) -> Result<(), Refusal> {
    match (event.kind, &event.exit) {
        (EventKind::Start { coalition }, None) => {
            writer.byte(1)?;
            writer.unsigned(coalition)
        }
        (EventKind::Exec, None) => writer.byte(2),
        (EventKind::Exit(how), exit) => {
            let kind = match how {
                ExitNoticed::OnExit => 3,
                ExitNoticed::AlreadyExited => 4,
            };
            if let Some(evidence) = exit {
                evidence.check_event(
                    &event.identity,
                    event.program != PROGRAM_UNREAD,
                    tick,
                    event.kind.noticed_code(),
                )?;
                writer.byte(kind | EVIDENCE)?;
                evidence.write(writer)
            } else {
                writer.byte(kind)
            }
        }
        _ => Err(Refusal),
    }
}
