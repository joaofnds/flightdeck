//! Reads a minute file back: its header, any one column, its summaries, or the whole minute as
//! the open file held it. Every count, index and offset taken from the file is checked against
//! the file and against the other columns before it is used.
use super::{MINUTE_MAGIC, SPANS, SpanTotals, ids};
use crate::Refusal;
use crate::apps::KeyKind;
use crate::bounds::{FACTS_BYTES_MAX, NAME_BYTES_MAX, PROGRAMS_MAX, SECONDS_MAX};
use crate::column::{ColumnFile, Entry};
use crate::compression::Decompressor;
use crate::machine::machine_reading;
use crate::read_at::ReadAt;
use crate::summary::{
    AppSummary, SeriesSummary, app_summary_decode, series_summary_check, series_summary_decode,
};
use crate::varint::Cursor;

/// A minute file's header fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinuteHeader {
    pub run: [u8; 16],
    pub part: u32,
    pub wall_minute: u64,
    pub boot: u64,
    pub retention_offset_ns: i64,
    pub stamp: u64,
    pub facts: Vec<u8>,
    pub seconds: usize,
    /// The six ten-second spans' totals, then the minute's.
    pub spans: [SpanTotals; SPANS + 1],
}

/// A minute file whose header a reader has checked, and the buffers it reads columns through.
pub struct MinuteFile {
    pub columns: ColumnFile,
    pub header: MinuteHeader,
    decompressor: Decompressor,
    stored: Vec<u8>,
    output: Vec<u8>,
}

impl MinuteFile {
    /// Reads and checks the prefix and header of a minute file.
    pub fn read(source: &(impl ReadAt + ?Sized)) -> Result<Self, Refusal> {
        let mut columns = ColumnFile::new();
        columns.read(source, MINUTE_MAGIC)?;
        let header = header_decode(&columns.fields)?;
        Ok(Self {
            columns,
            header,
            decompressor: Decompressor::new(),
            stored: Vec::new(),
            output: Vec::new(),
        })
    }

    /// Reads the columns `ids` names in as few reads as lie between them, so the columns read
    /// after it take no read of their own.
    pub fn load(&mut self, source: &(impl ReadAt + ?Sized), ids: &[u64]) -> Result<(), Refusal> {
        self.columns.load(source, ids)
    }

    /// The decompressed bytes of column `id` and its entry.
    pub fn column(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        id: u64,
    ) -> Result<(Entry, &[u8]), Refusal> {
        let entry = *self.columns.entry(id).ok_or(Refusal)?;
        self.columns.column_read(
            source,
            &entry,
            &mut self.decompressor,
            &mut self.stored,
            &mut self.output,
        )?;
        Ok((entry, &self.output))
    }

    /// The summaries of each instance of whole-Mac reading `code`: its instance and its six
    /// spans.
    pub fn machine_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        code: u16,
    ) -> Result<Vec<(u32, [SeriesSummary; SPANS])>, Refusal> {
        let seconds = self.header.seconds;
        let kind = machine_reading(code).ok_or(Refusal)?.kind;
        let (entry, bytes) = self.column(source, ids::machine_summary(ids::TEN_SECONDS, code))?;
        let mut cursor = Cursor::new(bytes);
        let mut read = 0;
        let mut summaries = Vec::new();
        let mut last = None;
        while !cursor.is_empty() {
            let instance = cursor.unsigned_u32()?;
            if last.is_some_and(|last| instance <= last) {
                return Err(Refusal);
            }
            last = Some(instance);
            read += 1;
            let mut spans = [SeriesSummary::default(); SPANS];
            for span in &mut spans {
                let (summary, count) = series_summary_decode(&mut cursor)?;
                summary_check(&summary, seconds)?;
                series_summary_check(kind, &summary)?;
                *span = summary;
                read += count;
            }
            summaries.push((instance, spans));
        }
        values_counted(read, &entry)?;
        Ok(summaries)
    }

    /// The summaries of measure `measure` for each App of the file, or each process group, in
    /// table order, none for a span the App had no member in.
    pub fn app_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        measure: usize,
        groups: bool,
        owners: usize,
    ) -> Result<Vec<[Option<AppSummary>; SPANS]>, Refusal> {
        let seconds = self.header.seconds;
        let id = if groups {
            ids::group_summary(ids::TEN_SECONDS, measure)
        } else {
            ids::app_summary(ids::TEN_SECONDS, measure)
        };
        let (entry, bytes) = self.column(source, id)?;
        let mut cursor = Cursor::new(bytes);
        let mut read = 0;
        let mut summaries = Vec::with_capacity(owners);
        for _owner in 0..owners {
            let mut spans = [None; SPANS];
            for span in &mut spans {
                read += 1;
                match cursor.unsigned()? {
                    0 => {}
                    1 => {
                        let (summary, count) = app_summary_decode(&mut cursor)?;
                        if let Some(high) = summary.high {
                            name_check(high.name, seconds)?;
                        }
                        *span = Some(summary);
                        read += count;
                    }
                    _ => return Err(Refusal),
                }
            }
            summaries.push(spans);
        }
        if !cursor.is_empty() {
            return Err(Refusal);
        }
        values_counted(read, &entry)?;
        Ok(summaries)
    }

    /// The file's Apps, each its key's kind and bytes, in table order.
    pub fn apps(
        &mut self,
        source: &(impl ReadAt + ?Sized),
    ) -> Result<Vec<(KeyKind, Vec<u8>)>, Refusal> {
        let (entry, bytes) = self.column(source, ids::APPS)?;
        let mut cursor = Cursor::new(bytes);
        let mut apps = Vec::new();
        for _app in 0..entry.value_count {
            let kind = KeyKind::from_code(u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?)
                .ok_or(Refusal)?;
            let length = cursor.index(NAME_BYTES_MAX + 1)?;
            apps.push((kind, cursor.take(length)?.to_vec()));
            if apps.len() > PROGRAMS_MAX + 1 {
                return Err(Refusal);
            }
        }
        if !cursor.is_empty() || !keys_sorted(&apps) {
            return Err(Refusal);
        }
        Ok(apps)
    }
}

impl MinuteFile {
    /// The file's process groups, each its App's index and its executable's name, in table
    /// order.
    pub fn groups(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        apps: usize,
    ) -> Result<Vec<(u32, Vec<u8>)>, Refusal> {
        let (entry, bytes) = self.column(source, ids::GROUPS)?;
        let mut cursor = Cursor::new(bytes);
        let mut groups: Vec<(u32, Vec<u8>)> = Vec::new();
        for _group in 0..entry.value_count {
            let app = u32::try_from(cursor.index(apps)?).map_err(|_| Refusal)?;
            let length = cursor.index(NAME_BYTES_MAX + 1)?;
            let name = cursor.take(length)?.to_vec();
            if groups
                .last()
                .is_some_and(|last| (last.0, &last.1) >= (app, &name))
            {
                return Err(Refusal);
            }
            groups.push((app, name));
            if groups.len() > PROGRAMS_MAX + 1 {
                return Err(Refusal);
            }
        }
        if cursor.is_empty() {
            Ok(groups)
        } else {
            Err(Refusal)
        }
    }
}

fn keys_sorted(apps: &[(KeyKind, Vec<u8>)]) -> bool {
    apps.windows(2).all(|pair| pair[0] < pair[1])
}

/// Checks that a column held exactly the values its entry counts.
fn values_counted(read: usize, entry: &Entry) -> Result<(), Refusal> {
    if usize::try_from(entry.value_count) == Ok(read) {
        Ok(())
    } else {
        Err(Refusal)
    }
}

fn summary_check(summary: &SeriesSummary, seconds: usize) -> Result<(), Refusal> {
    for named in [summary.first, summary.high].into_iter().flatten() {
        name_check(named.name, seconds)?;
    }
    Ok(())
}

/// Checks a kept reading's name against a minute: its offset within the minute and its run the
/// file's own.
fn name_check(name: crate::summary::Name, seconds: usize) -> Result<(), Refusal> {
    if name.offset < 60 && name.run == 0 && seconds > 0 {
        Ok(())
    } else {
        Err(Refusal)
    }
}

fn header_decode(fields: &[u8]) -> Result<MinuteHeader, Refusal> {
    let mut cursor = Cursor::new(fields);
    let mut run = [0; 16];
    run.copy_from_slice(cursor.take(16)?);
    let part = cursor.unsigned_u32()?;
    let wall_minute = cursor.unsigned()?;
    let boot = cursor.unsigned()?;
    let retention_offset_ns = cursor.signed()?;
    let stamp = cursor.unsigned()?;
    let facts_length = cursor.index(FACTS_BYTES_MAX + 1)?;
    let facts = cursor.take(facts_length)?.to_vec();
    let seconds = cursor.index(SECONDS_MAX + 1)?;
    let mut spans = [SpanTotals::default(); SPANS + 1];
    for span in &mut spans {
        span.seconds = cursor.unsigned()?;
        span.elapsed_ns = cursor.unsigned()?;
    }
    let seconds_count = u64::try_from(seconds).map_err(|_| Refusal)?;
    if !cursor.is_empty() || seconds == 0 || spans[SPANS].seconds != seconds_count {
        return Err(Refusal);
    }
    let in_spans: u64 = spans[..SPANS].iter().map(|span| span.seconds).sum();
    if in_spans != spans[SPANS].seconds || wall_minute.checked_mul(60_000_000_000).is_none() {
        return Err(Refusal);
    }
    Ok(MinuteHeader {
        run,
        part,
        wall_minute,
        boot,
        retention_offset_ns,
        stamp,
        facts,
        seconds,
        spans,
    })
}
