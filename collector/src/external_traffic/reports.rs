//! The reports the program prints, taken apart as they come. A read of the pipe can end anywhere,
//! even in a number.
use super::Error;
use crate::child_program::PrintingProgram;
use crate::push_without_growing;

/// A quarter of an hour. The program says the time of the place macOS is set to, and every place's
/// clock is a whole number of quarters from every other's.
pub(super) const QUARTER_NS: u64 = 15 * 60 * SECOND_NS;
const SECOND_NS: u64 = 1_000_000_000;

/// The line above each report.
const HEADING: &[u8] = b"time,,bytes_in,bytes_out,";
/// The most bytes of a line, over twice what its fields can take.
pub(super) const LINE_BYTES_MAX: usize = 256;
/// Room for the start of a line and what the next read gives.
const PRINTED_BYTES: usize = 16_384;
/// The most reads before the program gets to print on, far more than empty its pipe.
const DRAIN_READS_MAX: usize = 256;

const _: () = assert!(LINE_BYTES_MAX < PRINTED_BYTES);

pub(super) struct Reports {
    printed: Box<[u8]>,
    length: usize,
    rows: Vec<Row>,
}

/// What a process received and sent.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Bytes {
    pub(super) received: u64,
    pub(super) sent: u64,
}

impl Bytes {
    /// A sum past a `u64` stays at its largest, which no reading holds either.
    pub(super) fn plus(self, other: Self) -> Self {
        Self {
            received: self.received.saturating_add(other.received),
            sent: self.sent.saturating_add(other.sent),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Row {
    pub(super) pid: i32,
    /// None where the process may have moved more than the reports say.
    bytes: Option<Bytes>,
    /// What it moved by the report of the tick before, which had no row of it yet.
    early: Bytes,
    /// The process row that took these bytes.
    pub(super) taken_by: Option<usize>,
    /// Whether they count for the coalition of a process macOS refuses.
    pub(super) refused: bool,
}

impl Row {
    fn new(pid: i32, bytes: Option<Bytes>) -> Self {
        Self {
            pid,
            bytes,
            early: Bytes::default(),
            taken_by: None,
            refused: false,
        }
    }

    /// All the process moved that no row had before, none where that may be more.
    pub(super) fn total(&self) -> Option<Bytes> {
        self.bytes.map(|bytes| bytes.plus(self.early))
    }
}

/// What came since the last tick.
#[derive(Clone, Copy, Default)]
pub(super) struct Drained {
    /// The reports that began.
    pub(super) begun: u32,
    /// How far into a quarter of an hour the last of them was taken, none where it lists no
    /// process.
    pub(super) into_quarter_ns: Option<u64>,
}

impl Reports {
    pub(super) fn new(rows_max: usize) -> Self {
        assert!(rows_max > 0);

        Self {
            printed: vec![0; PRINTED_BYTES].into_boxed_slice(),
            length: 0,
            rows: Vec::with_capacity(rows_max),
        }
    }

    /// Drops what an earlier run printed.
    pub(super) fn discard(&mut self, program: &mut dyn PrintingProgram) -> Result<(), Error> {
        self.length = 0;
        self.rows.clear();
        for _ in 0..DRAIN_READS_MAX {
            if program.read(&mut self.printed)? == 0 {
                return Ok(());
            }
        }
        Err(Error::TooLong)
    }

    /// Adds what `program` printed to what the tick `drained`, and gives whether that was anything.
    /// Rows before the first heading are the end of the report before or were kept by
    /// `keep_early`, and stay only where `keeps_rest` says so.
    pub(super) fn drain(
        &mut self,
        program: &mut dyn PrintingProgram,
        keeps_rest: bool,
        drained: &mut Drained,
    ) -> Result<bool, Error> {
        for reads in 0..DRAIN_READS_MAX {
            let length = program.read(&mut self.printed[self.length..])?;
            if length == 0 {
                return Ok(reads > 0);
            }
            self.length += length;
            assert!(self.length <= self.printed.len());

            let mut line_start = 0;
            while let Some(line) = line_of(&self.printed[line_start..self.length]) {
                line_start += line.len() + 1;
                if line == HEADING {
                    if drained.begun > 0 || !keeps_rest {
                        self.rows.clear();
                    }
                    drained.begun = drained.begun.saturating_add(1);
                    drained.into_quarter_ns = None;
                    continue;
                }
                let (into_quarter_ns, row) = row_of(line).ok_or(Error::Layout)?;
                if !self.push(row) {
                    return Err(Error::TooLong);
                }
                drained.into_quarter_ns = Some(into_quarter_ns);
            }
            self.printed.copy_within(line_start..self.length, 0);
            self.length -= line_start;
            if self.length > LINE_BYTES_MAX {
                return Err(Error::TooLong);
            }
        }
        Ok(true)
    }

    /// Gives whether there was room for `row`.
    fn push(&mut self, row: Row) -> bool {
        let room = self.rows.len() < self.rows.capacity();
        if room {
            push_without_growing(&mut self.rows, row);
        }
        room
    }

    /// Says that process `pid` may have moved more than the reports say, and gives whether there
    /// was room to.
    pub(super) fn doubt(&mut self, pid: i32) -> bool {
        self.push(Row::new(pid, None))
    }

    /// Adds up the rows of each process, so `row_of_pid` finds one for each.
    pub(super) fn settle(&mut self) {
        self.rows.sort_unstable_by_key(|row| row.pid);
        self.rows.dedup_by(|later, first| {
            let same = later.pid == first.pid;
            if same {
                first.bytes = first.bytes.zip(later.bytes).map(|(a, b)| a.plus(b));
                first.early = first.early.plus(later.early);
            }
            same
        });
    }

    /// The row of `pid`, none where the reports list no traffic of it.
    pub(super) fn row_of_pid(&mut self, pid: i32) -> Option<&mut Row> {
        let index = self.rows.binary_search_by_key(&pid, |row| row.pid).ok()?;
        Some(&mut self.rows[index])
    }

    /// Keeps the bytes no row took for the tick after, and those of the report before no longer. A
    /// process that started once the tick had listed them has its first row there.
    pub(super) fn keep_early(&mut self) {
        self.rows.retain_mut(|row| {
            let bytes = row.bytes.take().unwrap_or_default();
            let kept = row.taken_by.is_none() && !row.refused && bytes != Bytes::default();
            *row = Row {
                early: bytes,
                ..Row::new(row.pid, Some(Bytes::default()))
            };
            kept
        });
    }

    pub(super) fn clear_rows(&mut self) {
        self.rows.clear();
    }
}

/// The first line of `printed`, none while its end is yet to come.
fn line_of(printed: &[u8]) -> Option<&[u8]> {
    let end = printed.iter().position(|&byte| byte == b'\n')?;
    Some(&printed[..end])
}

/// A row such as `20:15:11.939697,python3.15.17872,860,540,`, and how far into a quarter of an
/// hour it was taken. The name can hold any character that parts the fields, so they are read from
/// both ends.
fn row_of(line: &[u8]) -> Option<(u64, Row)> {
    let (time, rest) = line.split_at_checked(TIME_LENGTH)?;
    let into_quarter_ns = into_quarter_ns(time)?;
    let rest = rest.strip_prefix(b",")?.strip_suffix(b",")?;
    let (rest, sent) = split_last(rest, b',')?;
    let (process, received) = split_last(rest, b',')?;
    let (_name, pid) = split_last(process, b'.')?;
    let bytes = Bytes {
        received: number_of(received)?,
        sent: number_of(sent)?,
    };
    let pid = i32::try_from(number_of(pid)?).ok()?;
    Some((into_quarter_ns, Row::new(pid, Some(bytes))))
}

const TIME_LENGTH: usize = 15;

/// How far into a quarter of an hour a time such as `20:15:11.939697` is.
fn into_quarter_ns(time: &[u8]) -> Option<u64> {
    const MICROSECOND_NS: u64 = 1_000;

    let (hour, rest) = time.split_at_checked(2)?;
    let (minute, rest) = rest.strip_prefix(b":")?.split_at_checked(2)?;
    let (second, rest) = rest.strip_prefix(b":")?.split_at_checked(2)?;
    let micros = number_of(rest.strip_prefix(b".")?)?;
    let [hour, minute, second] = [hour, minute, second].map(number_of);
    if hour? >= 24 || minute? >= 60 || second? >= 60 {
        return None;
    }
    let into_quarter_s = minute?.strict_rem(15).strict_mul(60).strict_add(second?);
    let into_second_ns = micros.strict_mul(MICROSECOND_NS);
    Some(
        into_quarter_s
            .strict_mul(SECOND_NS)
            .strict_add(into_second_ns),
    )
}

fn split_last(text: &[u8], separator: u8) -> Option<(&[u8], &[u8])> {
    let at = text.iter().rposition(|&byte| byte == separator)?;
    Some((&text[..at], &text[at + 1..]))
}

/// A number of digits alone, where `parse` would take a sign too.
fn number_of(digits: &[u8]) -> Option<u64> {
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}
