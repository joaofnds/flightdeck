//! The hour file (docs/recording-format.md, The hour file): an ended wall hour's 360 ten-second
//! and 60 minute summaries for the whole Mac, its Apps and its process groups, across every run
//! that read the hour, built from the hour's minute files one column at a time.
use std::io;

use crate::Refusal;
use crate::apps::KeyKind;
use crate::bounds::NAME_BYTES_MAX;
use crate::column::{ColumnFile, ColumnFileWriter, FORM_NAMES, FORM_SIGNED, WriteAt};
use crate::machine::machine_reading;
use crate::minute::{MinuteFile, SPANS, SpanTotals, ids as minute_ids};
use crate::read_at::ReadAt;
use crate::summary::{
    AppSummary, MEASURES, Name, SeriesSummary, app_summary_decode, app_summary_encode,
    series_summary_check, series_summary_decode, series_summary_encode,
};
use crate::varint::{Cursor, Writer};

#[cfg(test)]
mod tests;

pub const HOUR_MAGIC: [u8; 8] = *b"FDHOURF1";
/// The minutes and ten-second spans of an hour.
pub const MINUTES: usize = 60;
pub const TEN_SECONDS: usize = 360;
/// The most minute files an hour build reads, and the most runs an hour names.
pub const MINUTE_FILES_MAX: usize = 120;
pub const RUNS_MAX: usize = 1_024;
/// The most Apps, and process groups, an hour keeps, and how many of the top of each ranked
/// measure it keeps where it names more.
pub const OWNERS_MAX: usize = 4_096;
pub const OWNERS_TOP: usize = 1_024;

/// The resolutions of an hour's summaries, the minute's first, so a 30-day chart's columns come
/// first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Minute,
    TenSeconds,
}

impl Resolution {
    #[must_use]
    pub fn spans(self) -> usize {
        match self {
            Self::Minute => MINUTES,
            Self::TenSeconds => TEN_SECONDS,
        }
    }

    fn code(self) -> u64 {
        match self {
            Self::Minute => 0,
            Self::TenSeconds => 1,
        }
    }

    /// The span of this resolution a minute file's ten-second span falls in.
    fn span(self, minute: usize, ten_seconds: usize) -> usize {
        match self {
            Self::Minute => minute,
            Self::TenSeconds => minute * SPANS + ten_seconds,
        }
    }
}

/// The ids of an hour file's columns: the run table, then each resolution's whole-Mac readings,
/// App table, App measures, process group table and group measures, in that order.
pub mod ids {
    use super::Resolution;

    pub const RUNS: u64 = 1 << 56;

    fn block(resolution: Resolution, section: u64, item: u64) -> u64 {
        ((0x10 + resolution.code()) << 56) | (section << 48) | item
    }

    #[must_use]
    pub fn machine(resolution: Resolution, reading: u16) -> u64 {
        block(resolution, 1, u64::from(reading))
    }

    #[must_use]
    pub fn apps(resolution: Resolution) -> u64 {
        block(resolution, 2, 0)
    }

    #[must_use]
    pub fn app_measure(resolution: Resolution, measure: usize) -> u64 {
        block(resolution, 3, u64::try_from(measure).unwrap_or(0xFFFF))
    }

    #[must_use]
    pub fn groups(resolution: Resolution) -> u64 {
        block(resolution, 4, 0)
    }

    #[must_use]
    pub fn group_measure(resolution: Resolution, measure: usize) -> u64 {
        block(resolution, 5, u64::try_from(measure).unwrap_or(0xFFFF))
    }
}

/// An App's key: its kind and its bundle's path or its executable's name.
pub type AppKey = (KeyKind, Vec<u8>);
/// A process group's key: its App's and its executable's name.
pub type GroupKey = (AppKey, Vec<u8>);

/// What an hour build left out, which the hour file records so a page can say so.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub minutes: u64,
    pub apps: u64,
    pub groups: u64,
}

/// A minute file of the hour as the build reads it: where it falls in the hour, its run's
/// index, and where its Apps and groups land in the hour's tables.
struct HourInput<'source, Source: ReadAt + ?Sized> {
    file: MinuteFile,
    source: &'source Source,
    minute: usize,
    run: u32,
    apps: Vec<AppKey>,
    groups: Vec<GroupKey>,
    app_rows: Vec<Option<u32>>,
    group_rows: Vec<Option<u32>>,
}

/// Builds the hour file of wall hour `wall_hour`, retained at `stamp`, from its minute files,
/// and returns what it left out. A minute file that fails its checks, of another hour, or past
/// the 120th, is left out and counted.
pub fn hour_build<Source: ReadAt + ?Sized>(
    sources: &[&Source],
    wall_hour: u64,
    stamp: u64,
    out: &mut impl WriteAt,
) -> io::Result<LeftOut> {
    let refused = |_: Refusal| io::Error::from(io::ErrorKind::InvalidData);
    let mut left_out = LeftOut::default();
    let mut minutes = minutes_read(sources, wall_hour, &mut left_out);
    let runs = runs_number(&mut minutes, &mut left_out);
    let (apps, groups) = owners_union(&mut minutes, &mut left_out).map_err(refused)?;
    let totals = totals_of(&minutes);
    let codes = reading_codes(&minutes);
    let column_count = 1 + 2 * (codes.len() + 2 + 2 * MEASURES.len());
    let mut writer = ColumnFileWriter::new(3);
    writer
        .begin(column_count, |fields| {
            header_encode(wall_hour, stamp, left_out, &totals, fields)
        })
        .map_err(refused)?;
    writer.column(out, ids::RUNS, FORM_NAMES, |values| {
        for run in &runs {
            values.bytes(run)?;
        }
        Ok(runs.len())
    })?;
    for resolution in [Resolution::Minute, Resolution::TenSeconds] {
        for &code in &codes {
            let merged = machine_merged(&mut minutes, code, resolution).map_err(refused)?;
            writer.column(out, ids::machine(resolution, code), FORM_SIGNED, |values| {
                machine_encode(&merged, values)
            })?;
        }
        for groups_too in [false, true] {
            let table = if groups_too {
                ids::groups(resolution)
            } else {
                ids::apps(resolution)
            };
            writer.column(out, table, FORM_NAMES, |values| {
                if groups_too {
                    groups_encode(&apps, &groups, values)
                } else {
                    apps_encode(&apps, values)
                }
            })?;
            let owners = if groups_too { groups.len() } else { apps.len() };
            for measure in 0..MEASURES.len() {
                let merged = owners_merged(&mut minutes, measure, groups_too, owners, resolution)
                    .map_err(refused)?;
                let id = if groups_too {
                    ids::group_measure(resolution, measure)
                } else {
                    ids::app_measure(resolution, measure)
                };
                writer.column(out, id, FORM_SIGNED, |values| {
                    owners_encode(&merged, resolution.spans(), values)
                })?;
            }
        }
    }
    writer.finish(out, HOUR_MAGIC)?;
    Ok(left_out)
}

fn minutes_read<'source, Source: ReadAt + ?Sized>(
    sources: &[&'source Source],
    wall_hour: u64,
    left_out: &mut LeftOut,
) -> Vec<HourInput<'source, Source>> {
    let mut minutes = Vec::new();
    for (index, &source) in sources.iter().enumerate() {
        let file = if index < MINUTE_FILES_MAX {
            MinuteFile::read(source).ok()
        } else {
            None
        };
        match file {
            Some(file) if file.header.wall_minute / 60 == wall_hour => {
                let minute = usize::try_from(file.header.wall_minute % 60).unwrap_or(0);
                minutes.push(HourInput {
                    file,
                    source,
                    minute,
                    run: 0,
                    apps: Vec::new(),
                    groups: Vec::new(),
                    app_rows: Vec::new(),
                    group_rows: Vec::new(),
                });
            }
            Some(_) | None => left_out.minutes += 1,
        }
    }
    minutes
}

/// Numbers the hour's runs in the order of their bits, and drops the minute files of runs past
/// the run table's bound.
fn runs_number<Source: ReadAt + ?Sized>(
    minutes: &mut Vec<HourInput<'_, Source>>,
    left_out: &mut LeftOut,
) -> Vec<[u8; 16]> {
    let mut runs: Vec<[u8; 16]> = minutes
        .iter()
        .map(|minute| minute.file.header.run)
        .collect();
    runs.sort_unstable();
    runs.dedup();
    runs.truncate(RUNS_MAX);
    let before = minutes.len();
    minutes.retain(|minute| runs.binary_search(&minute.file.header.run).is_ok());
    left_out.minutes += u64::try_from(before - minutes.len()).unwrap_or(0);
    for minute in minutes.iter_mut() {
        let index = runs.binary_search(&minute.file.header.run).unwrap_or(0);
        minute.run = u32::try_from(index).unwrap_or(u32::MAX);
    }
    runs
}

fn totals_of<Source: ReadAt + ?Sized>(
    minutes: &[HourInput<'_, Source>],
) -> ([SpanTotals; TEN_SECONDS], [SpanTotals; MINUTES]) {
    let mut ten_seconds = [SpanTotals::default(); TEN_SECONDS];
    let mut whole = [SpanTotals::default(); MINUTES];
    for minute in minutes {
        let spans = &minute.file.header.spans;
        for (span, totals) in spans[..SPANS].iter().enumerate() {
            let target = &mut ten_seconds[minute.minute * SPANS + span];
            target.seconds += totals.seconds;
            target.elapsed_ns += totals.elapsed_ns;
        }
        whole[minute.minute].seconds += spans[SPANS].seconds;
        whole[minute.minute].elapsed_ns += spans[SPANS].elapsed_ns;
    }
    (ten_seconds, whole)
}

/// The whole-Mac readings any of the hour's minute files summarizes, which this build knows.
fn reading_codes<Source: ReadAt + ?Sized>(minutes: &[HourInput<'_, Source>]) -> Vec<u16> {
    let summaries = minute_ids::machine_summary(minute_ids::TEN_SECONDS, 0);
    let mut codes: Vec<u16> = minutes
        .iter()
        .flat_map(|minute| minute.file.columns.entries.iter())
        .filter(|entry| entry.id & !0xFFFF == summaries)
        .filter_map(|entry| u16::try_from(entry.id & 0xFFFF).ok())
        .filter(|&code| machine_reading(code).is_some())
        .collect();
    codes.sort_unstable();
    codes.dedup();
    codes
}

fn header_encode(
    wall_hour: u64,
    stamp: u64,
    left_out: LeftOut,
    (ten_seconds, minutes): &([SpanTotals; TEN_SECONDS], [SpanTotals; MINUTES]),
    fields: &mut Writer<'_>,
) -> Result<(), Refusal> {
    fields.unsigned(wall_hour)?;
    fields.unsigned(stamp)?;
    fields.unsigned(left_out.minutes)?;
    fields.unsigned(left_out.apps)?;
    fields.unsigned(left_out.groups)?;
    for totals in ten_seconds.iter().chain(minutes.iter()) {
        fields.unsigned(totals.seconds)?;
        fields.unsigned(totals.elapsed_ns)?;
    }
    Ok(())
}

/// The hour's Apps and process groups, the union of its minute files' tables sorted by key,
/// each minute file's rows mapped onto them, and the union cut to its bound by ranking.
fn owners_union<Source: ReadAt + ?Sized>(
    minutes: &mut [HourInput<'_, Source>],
    left_out: &mut LeftOut,
) -> Result<(Vec<AppKey>, Vec<GroupKey>), Refusal> {
    for minute in minutes.iter_mut() {
        minute.apps = minute.file.apps(minute.source)?;
        let groups = minute.file.groups(minute.source, minute.apps.len())?;
        minute.groups = groups
            .into_iter()
            .map(|(app, name)| (minute.apps[usize::try_from(app).unwrap_or(0)].clone(), name))
            .collect();
    }
    let mut apps: Vec<AppKey> = minutes
        .iter()
        .flat_map(|minute| minute.apps.clone())
        .collect();
    apps.sort_unstable();
    apps.dedup();
    let mut groups: Vec<GroupKey> = minutes
        .iter()
        .flat_map(|minute| minute.groups.clone())
        .collect();
    groups.sort_unstable();
    groups.dedup();
    let app_scores = owners_scores(minutes, apps.len(), false, |minute, owner| {
        apps.binary_search(&minute.apps[owner]).ok()
    })?;
    left_out.apps = owners_cut(&mut apps, &app_scores);
    let group_scores = owners_scores(minutes, groups.len(), true, |minute, owner| {
        groups.binary_search(&minute.groups[owner]).ok()
    })?;
    left_out.groups = owners_cut(&mut groups, &group_scores);
    for minute in minutes.iter_mut() {
        minute.app_rows = minute
            .apps
            .iter()
            .map(|key| {
                apps.binary_search(key)
                    .ok()
                    .and_then(|row| u32::try_from(row).ok())
            })
            .collect();
        minute.group_rows = minute
            .groups
            .iter()
            .map(|key| {
                groups
                    .binary_search(key)
                    .ok()
                    .and_then(|row| u32::try_from(row).ok())
            })
            .collect();
    }
    Ok((apps, groups))
}

/// Each key's scores under the four ranked measures: CPU, power and disk by their sums, and
/// memory by its highest, over the hour. `row_of` gives a minute file's owner's row among the
/// `keys` keys.
fn owners_scores<Source: ReadAt + ?Sized>(
    minutes: &mut [HourInput<'_, Source>],
    keys: usize,
    groups: bool,
    row_of: impl Fn(&HourInput<'_, Source>, usize) -> Option<usize>,
) -> Result<Vec<[i64; 4]>, Refusal> {
    let mut scores = vec![[0_i64; 4]; keys];
    if keys <= OWNERS_MAX {
        return Ok(scores);
    }
    for minute in minutes.iter_mut() {
        let owners = if groups {
            minute.groups.len()
        } else {
            minute.apps.len()
        };
        for (slot, measure) in [0, 1, 2, 3].into_iter().enumerate() {
            let summaries = minute
                .file
                .app_summaries(minute.source, measure, groups, owners)?;
            for (owner, spans) in summaries.iter().enumerate() {
                let Some(row) = row_of(minute, owner) else {
                    continue;
                };
                for summary in spans.iter().flatten() {
                    let score = &mut scores[row][slot];
                    *score = if MEASURES[measure].kind == crate::machine::Kind::Gauge {
                        (*score).max(summary.high.map_or(0, |high| high.reading.value))
                    } else {
                        score.saturating_add(summary.sum)
                    };
                }
            }
        }
    }
    Ok(scores)
}

/// Cuts `keys` to the union of the top of each ranked measure where they pass the bound, and
/// returns how many it left out.
fn owners_cut<Key>(keys: &mut Vec<Key>, scores: &[[i64; 4]]) -> u64 {
    if keys.len() <= OWNERS_MAX {
        return 0;
    }
    let mut kept = vec![false; keys.len()];
    let mut order: Vec<usize> = (0..keys.len()).collect();
    for slot in [0, 1, 2, 3] {
        order.sort_by_key(|&row| std::cmp::Reverse(scores[row][slot]));
        for &row in order.iter().take(OWNERS_TOP) {
            kept[row] = true;
        }
    }
    let before = keys.len();
    let mut row = 0;
    keys.retain(|_| {
        row += 1;
        kept[row - 1]
    });
    u64::try_from(before - keys.len()).unwrap_or(0)
}

/// A minute file's name of a reading, as the hour names it: its offset in the hour and its
/// run's index in the hour's run table.
fn name_in_hour(name: Name, minute: usize, run: u32) -> Name {
    Name {
        offset: u32::try_from(minute * 60).unwrap_or(0) + name.offset,
        run,
        part: name.part,
        tick: name.tick,
    }
}

/// The hour's summaries of each instance of a whole-Mac reading, at one resolution. A minute
/// file whose column fails its checks adds nothing.
fn machine_merged<Source: ReadAt + ?Sized>(
    minutes: &mut [HourInput<'_, Source>],
    code: u16,
    resolution: Resolution,
) -> Result<Vec<(u32, Vec<SeriesSummary>)>, Refusal> {
    let kind = machine_reading(code).ok_or(Refusal)?.kind;
    let mut merged: Vec<(u32, Vec<SeriesSummary>)> = Vec::new();
    for minute in minutes.iter_mut() {
        let Ok(summaries) = minute.file.machine_summaries(minute.source, code) else {
            continue;
        };
        for (instance, spans) in summaries {
            let row = match merged.binary_search_by_key(&instance, |(known, _)| *known) {
                Ok(row) => row,
                Err(row) => {
                    let empty = vec![SeriesSummary::default(); resolution.spans()];
                    merged.insert(row, (instance, empty));
                    row
                }
            };
            for (span, summary) in spans.iter().enumerate() {
                let renamed = SeriesSummary {
                    first: summary.first.map(|mut named| {
                        named.name = name_in_hour(named.name, minute.minute, minute.run);
                        named
                    }),
                    high: summary.high.map(|mut named| {
                        named.name = name_in_hour(named.name, minute.minute, minute.run);
                        named
                    }),
                };
                merged[row].1[resolution.span(minute.minute, span)].merge(kind, &renamed);
            }
        }
    }
    Ok(merged)
}

fn machine_encode(
    merged: &[(u32, Vec<SeriesSummary>)],
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    let mut written = 0;
    for (instance, spans) in merged {
        values.unsigned(u64::from(*instance))?;
        written += 1;
        for span in spans {
            written += series_summary_encode(span, values)?;
        }
    }
    Ok(written)
}

fn apps_encode(apps: &[AppKey], values: &mut Writer<'_>) -> Result<usize, Refusal> {
    for (kind, key) in apps {
        values.unsigned(u64::from(kind.code()))?;
        name_encode(key, values)?;
    }
    Ok(apps.len())
}

fn groups_encode(
    apps: &[AppKey],
    groups: &[GroupKey],
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    for (app, name) in groups {
        // A group whose App the cut left out names the App table's length, which no reader
        // takes for an App.
        let row = apps.binary_search(app).unwrap_or(apps.len());
        values.unsigned(u64::try_from(row).unwrap_or(u64::MAX))?;
        name_encode(name, values)?;
    }
    Ok(groups.len())
}

fn name_encode(name: &[u8], values: &mut Writer<'_>) -> Result<(), Refusal> {
    if name.len() > NAME_BYTES_MAX {
        return Err(Refusal);
    }
    values.unsigned(u64::try_from(name.len()).unwrap_or(u64::MAX))?;
    values.bytes(name)
}

/// The hour's summaries of one measure for each App or group it keeps, at one resolution, none
/// for a span it had no member in.
fn owners_merged<Source: ReadAt + ?Sized>(
    minutes: &mut [HourInput<'_, Source>],
    measure: usize,
    groups: bool,
    owners: usize,
    resolution: Resolution,
) -> Result<Vec<Option<AppSummary>>, Refusal> {
    let kind = MEASURES[measure].kind;
    let spans = resolution.spans();
    let mut merged: Vec<Option<AppSummary>> = vec![None; owners * spans];
    for minute in minutes.iter_mut() {
        let rows = if groups {
            &minute.group_rows
        } else {
            &minute.app_rows
        };
        let Ok(summaries) = minute
            .file
            .app_summaries(minute.source, measure, groups, rows.len())
        else {
            continue;
        };
        for (owner, owner_spans) in summaries.iter().enumerate() {
            let Some(row) = rows[owner] else { continue };
            for (span, summary) in owner_spans.iter().enumerate() {
                let Some(summary) = summary else { continue };
                let mut renamed = *summary;
                renamed.high = renamed.high.map(|mut named| {
                    named.name = name_in_hour(named.name, minute.minute, minute.run);
                    named
                });
                let slot = &mut merged[usize::try_from(row).unwrap_or(0) * spans
                    + resolution.span(minute.minute, span)];
                match slot {
                    Some(mine) => mine.merge(kind, &renamed)?,
                    None => *slot = Some(renamed),
                }
            }
        }
    }
    Ok(merged)
}

fn owners_encode(
    merged: &[Option<AppSummary>],
    spans: usize,
    values: &mut Writer<'_>,
) -> Result<usize, Refusal> {
    assert_eq!(merged.len() % spans, 0);
    let mut written = 0;
    for summary in merged {
        written += 1;
        if let Some(summary) = summary {
            values.unsigned(1)?;
            written += app_summary_encode(summary, values)?;
        } else {
            values.unsigned(0)?;
        }
    }
    Ok(written)
}

/// An hour file whose header a reader has checked.
pub struct HourFile {
    pub columns: ColumnFile,
    pub wall_hour: u64,
    pub stamp: u64,
    pub left_out: LeftOut,
    pub ten_seconds: Vec<SpanTotals>,
    pub minutes: Vec<SpanTotals>,
    decompressor: crate::compression::Decompressor,
    stored: Vec<u8>,
    output: Vec<u8>,
}

impl HourFile {
    pub fn read(source: &(impl ReadAt + ?Sized)) -> Result<Self, Refusal> {
        let mut columns = ColumnFile::new();
        columns.read(source, HOUR_MAGIC)?;
        let mut cursor = Cursor::new(&columns.fields);
        let wall_hour = cursor.unsigned()?;
        let stamp = cursor.unsigned()?;
        let left_out = LeftOut {
            minutes: cursor.unsigned()?,
            apps: cursor.unsigned()?,
            groups: cursor.unsigned()?,
        };
        let mut totals = Vec::with_capacity(TEN_SECONDS + MINUTES);
        for _span in 0..TEN_SECONDS + MINUTES {
            totals.push(SpanTotals {
                seconds: cursor.unsigned()?,
                elapsed_ns: cursor.unsigned()?,
            });
        }
        if !cursor.is_empty() || wall_hour.checked_mul(3_600_000_000_000).is_none() {
            return Err(Refusal);
        }
        let minutes = totals.split_off(TEN_SECONDS);
        Ok(Self {
            columns,
            wall_hour,
            stamp,
            left_out,
            ten_seconds: totals,
            minutes,
            decompressor: crate::compression::Decompressor::new(),
            stored: Vec::new(),
            output: Vec::new(),
        })
    }

    fn column(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        id: u64,
    ) -> Result<(u32, &[u8]), Refusal> {
        let entry = *self.columns.entry(id).ok_or(Refusal)?;
        self.columns.column_read(
            source,
            &entry,
            &mut self.decompressor,
            &mut self.stored,
            &mut self.output,
        )?;
        Ok((entry.value_count, &self.output))
    }

    /// The hour's runs, in the order their indices name them.
    pub fn runs(&mut self, source: &(impl ReadAt + ?Sized)) -> Result<Vec<[u8; 16]>, Refusal> {
        let (count, bytes) = self.column(source, ids::RUNS)?;
        let count = usize::try_from(count).map_err(|_| Refusal)?;
        if count > RUNS_MAX || bytes.len() != count * 16 {
            return Err(Refusal);
        }
        let runs: Vec<[u8; 16]> = bytes.as_chunks::<16>().0.to_vec();
        if runs.windows(2).all(|pair| pair[0] < pair[1]) {
            Ok(runs)
        } else {
            Err(Refusal)
        }
    }
}

impl HourFile {
    /// The hour's summaries of each instance of whole-Mac reading `code` at `resolution`, each
    /// kept reading's name checked against the hour and its `runs`.
    pub fn machine_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        resolution: Resolution,
        code: u16,
        runs: usize,
    ) -> Result<Vec<(u32, Vec<SeriesSummary>)>, Refusal> {
        let kind = machine_reading(code).ok_or(Refusal)?.kind;
        let (count, bytes) = self.column(source, ids::machine(resolution, code))?;
        let mut cursor = Cursor::new(bytes);
        let mut read = 0;
        let mut summaries: Vec<(u32, Vec<SeriesSummary>)> = Vec::new();
        while !cursor.is_empty() {
            let instance = cursor.unsigned_u32()?;
            if summaries.last().is_some_and(|(last, _)| instance <= *last) {
                return Err(Refusal);
            }
            read += 1;
            let mut spans = Vec::with_capacity(resolution.spans());
            for _span in 0..resolution.spans() {
                let (summary, values) = series_summary_decode(&mut cursor)?;
                for named in [summary.first, summary.high].into_iter().flatten() {
                    name_check(named.name, runs)?;
                }
                series_summary_check(kind, &summary)?;
                spans.push(summary);
                read += values;
            }
            summaries.push((instance, spans));
        }
        counted(read, count)?;
        Ok(summaries)
    }

    /// The hour's Apps at `resolution`, in table order.
    pub fn apps(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        resolution: Resolution,
    ) -> Result<Vec<AppKey>, Refusal> {
        let (count, bytes) = self.column(source, ids::apps(resolution))?;
        let mut cursor = Cursor::new(bytes);
        let mut apps: Vec<AppKey> = Vec::new();
        for _app in 0..count {
            let code = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
            let kind = KeyKind::from_code(code).ok_or(Refusal)?;
            let length = cursor.index(NAME_BYTES_MAX + 1)?;
            let key = (kind, cursor.take(length)?.to_vec());
            if apps.last().is_some_and(|last| *last >= key) || apps.len() == OWNERS_MAX {
                return Err(Refusal);
            }
            apps.push(key);
        }
        if cursor.is_empty() {
            Ok(apps)
        } else {
            Err(Refusal)
        }
    }

    /// The hour's summaries of `measure` for each of its `owners` Apps or groups at
    /// `resolution`, none for a span the owner had no member in.
    pub fn owner_summaries(
        &mut self,
        source: &(impl ReadAt + ?Sized),
        resolution: Resolution,
        (measure, groups): (usize, bool),
        owners: usize,
        runs: usize,
    ) -> Result<Vec<Vec<Option<AppSummary>>>, Refusal> {
        if owners > OWNERS_MAX {
            return Err(Refusal);
        }
        let id = if groups {
            ids::group_measure(resolution, measure)
        } else {
            ids::app_measure(resolution, measure)
        };
        let (count, bytes) = self.column(source, id)?;
        let mut cursor = Cursor::new(bytes);
        let mut read = 0;
        let mut summaries = Vec::with_capacity(owners);
        for _owner in 0..owners {
            let mut spans = Vec::with_capacity(resolution.spans());
            for _span in 0..resolution.spans() {
                read += 1;
                spans.push(match cursor.unsigned()? {
                    0 => None,
                    1 => {
                        let (summary, values) = app_summary_decode(&mut cursor)?;
                        if let Some(high) = summary.high {
                            name_check(high.name, runs)?;
                        }
                        read += values;
                        Some(summary)
                    }
                    _ => return Err(Refusal),
                });
            }
            summaries.push(spans);
        }
        if !cursor.is_empty() {
            return Err(Refusal);
        }
        counted(read, count)?;
        Ok(summaries)
    }
}

/// Checks a kept reading's name against an hour: its offset within the hour and its run within
/// the run table.
fn name_check(name: Name, runs: usize) -> Result<(), Refusal> {
    let run = usize::try_from(name.run).map_err(|_| Refusal)?;
    if name.offset < 3_600 && run < runs {
        Ok(())
    } else {
        Err(Refusal)
    }
}

fn counted(read: usize, count: u32) -> Result<(), Refusal> {
    if usize::try_from(count) == Ok(read) {
        Ok(())
    } else {
        Err(Refusal)
    }
}
