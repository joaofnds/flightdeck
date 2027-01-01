//! What a reader decodes one file through: the buffers a file's columns and seconds decode into,
//! kept from one file to the next.
use std::cell::LazyCell;
use std::collections::BTreeMap;
use std::sync::Arc;

use super::Points;
use super::apps::{FileOwners, MinuteNames, UnnamedOwners, owners_kept, row_totals};
use super::decode_budget::DecodeBudget;
use super::open_cache::{OpenDecoded, POINT_BYTES_MAX, allocated, charge};
use super::question::{Asked, Question, Ranking};
use super::room::Room;
use crate::ReadAt;
use crate::ReadError;
use crate::apps::{AppGrouping, KeyKind};
use crate::level::Level;
use crate::minute::ids::Column;
use crate::minute::{MinuteFile, Observed, OwnerRows, RowReadings, SpanTotals};
use crate::names::FileName;
use crate::open_file::DecodedFile;
use crate::period::{Period, PeriodFile};
use crate::summary::AppSummary;

/// Bytes of rows past which a thread lets go of the buffers it decoded them in, since what it keeps
/// until its next minute counts against no budget. Most minutes take less, and a read of a day that
/// took new buffers for each of them was about a fifth slower.
const ROWS_BYTES_KEPT: usize = 6 * 1_024 * 1_024;

/// The buffers one file decodes through: a minute file's prefix, header and columns, the seconds
/// and rows of a minute file, the header of an open file, and an hour and a day file's columns.
pub(super) struct FileDecoder {
    pub(super) minute: MinuteFile,
    pub(super) decoded: DecodedFile,
    /// The grouping of a minute file's processes, made at the first question its rows answer.
    grouping: Option<AppGrouping>,
    rows: OwnerRows,
    /// What each owner of a minute read in each of its seconds under one measure, an owner's
    /// seconds together.
    pub(super) sums: Vec<Observed>,
    hour: Room<PeriodFile>,
    day: Room<PeriodFile>,
}

impl FileDecoder {
    pub(super) fn new() -> Self {
        Self {
            minute: MinuteFile::with_room(),
            decoded: DecodedFile::for_readings(),
            grouping: None,
            rows: OwnerRows::default(),
            sums: Vec::new(),
            hour: Room::new(|| PeriodFile::with_room(Period::Hour)),
            day: Room::new(|| PeriodFile::with_room(Period::Day)),
        }
    }

    /// What reads the hour or day file `name`.
    pub(super) fn period(&mut self, name: &FileName) -> &mut PeriodFile {
        match name {
            FileName::Hour { .. } => self.hour.taken(),
            FileName::Day { .. } => self.day.taken(),
            FileName::Minute { .. } | FileName::Open { .. } => {
                unreachable!("only an hour or a day file holds a period")
            }
        }
    }

    /// The points of each second of the minute file `file`, named `name`, of the lines of
    /// `points` and their readings `readings`.
    pub(super) fn read_sealed_minute(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        name: &FileName,
        points: &Points,
        readings: &[u16],
    ) -> Result<Points, ReadError> {
        let mut minute = self.read_sealed_minute_at(file, (name, points, readings), None)?;
        self.read_rows_minute(file, points, &mut minute)?;
        Ok(minute)
    }

    /// The same, without what only the rows of the file answer. The owners are those of its
    /// seconds, or over the spans of `level`, for a read of spans whose retention period keeps
    /// every tick of the file.
    pub(super) fn read_sealed_minute_at(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        (name, points, readings): (&FileName, &Points, &[u16]),
        level: Option<Level>,
    ) -> Result<Points, ReadError> {
        self.minute.reread(file)?;
        name.minute_check(self.minute.header())?;
        let asked = points.asked();
        let measures: Vec<usize> = (asked.saved())
            .flat_map(|(question, _)| question.measures().iter().copied())
            .collect();
        let of_owners = |column| match column {
            Column::GroupNames | Column::GroupMembers => !measures.is_empty(),
            Column::GroupSums(measure) => measures.contains(&measure),
            _ => false,
        };
        let decoded = &mut self.decoded;
        let mut refused =
            (self.minute).decode_machine_beside(file, decoded, readings, of_owners)?;
        super::sealed_clock(&mut self.decoded, self.minute.header().stamp)?;
        let labelled = points.labelled();
        if !labelled.is_empty() {
            match self.minute.decode_labels(file, &mut self.decoded) {
                Ok(()) => {}
                // A line that reads a label it lacks reads no value, so a failed labels column
                // costs the lines that read labels, as a failed column of their readings would.
                Err(ReadError::Refused) => refused.extend(labelled),
                Err(error) => return Err(error),
            }
        }
        let mut minute = points.of_file(
            &self.decoded,
            &refused,
            self.decoded.tables.retention_offset_ns,
        )?;
        self.read_owners_saved(file, (points, level), &mut minute)?;
        Ok(minute)
    }

    /// Adds to `minute` the owners of each question of `points` that `file`, the minute file
    /// `read_sealed_minute_at` is reading, keeps sums for: those of its seconds, or over the spans
    /// of `level`.
    fn read_owners_saved(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        (points, level): (&Points, Option<Level>),
        minute: &mut Points,
    ) -> Result<(), ReadError> {
        let mut names = None;
        for (question, asked) in points.asked().saved() {
            let names = names.get_or_insert_with(|| MinuteNames::read(&mut self.minute, file));
            let owners = match names {
                Ok(names) => names.owners(asked),
                Err(error) => Err(*error),
            };
            for ranking in Question::rankings(question) {
                let mut read = match (&owners, level) {
                    (Err(error), _) => Err(*error),
                    (Ok(owners), None) => {
                        self.read_owners_minute(file, (ranking, owners), points.kept_from)
                    }
                    (Ok(owners), Some(level)) => {
                        self.read_owners_minute_spans(file, (ranking, owners), level)
                    }
                };
                if let Ok(owners) = &mut read {
                    owners.share_keys(minute.owners.last().map(Arc::as_ref));
                }
                minute.owners_take(ranking, read.map(Arc::new))?;
            }
        }
        Ok(())
    }

    /// Adds to `minute` the owners of each question of `points` that only the rows of `file`, the
    /// minute file `read_sealed_minute` is reading, answer.
    fn read_rows_minute(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        points: &Points,
        minute: &mut Points,
    ) -> Result<(), ReadError> {
        let asked = points.asked();
        if asked.unsaved().next().is_none() {
            return Ok(());
        }
        // Naming the owners takes about the room of the rows, so each thread of a read would hold
        // both at once if the last minute's rows kept theirs.
        self.rows = OwnerRows::default();
        let owners = self.rows_decode(file, asked)?;
        let (tables, rows) = (&self.decoded.tables, &self.rows);
        let grouping = self.grouping.get_or_insert_with(AppGrouping::new);
        let retention = (points.kept_from, tables.retention_offset_ns);
        for (question, owners) in asked.unsaved().zip(owners) {
            let owners = owners.named(question, (grouping, tables));
            for ranking in Question::rankings(question) {
                let mut read = if rows.hold(ranking.measured()) {
                    owners.minute_seconds(tables, rows, ranking, retention)
                } else {
                    Err(ReadError::Refused)
                };
                if let Ok(owners) = &mut read {
                    owners.share_keys(minute.owners.last().map(Arc::as_ref));
                }
                minute.owners_take(ranking, read.map(Arc::new))?;
            }
        }
        Ok(())
    }

    /// What the rows of the minute file `file`, named `name`, answer of `asked` over each span of
    /// `level`, where the retention period keeps every tick of the file. Decodes them in bytes it
    /// takes from `budget`.
    pub(super) fn read_rows_spans(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        (name, asked, level): (&FileName, Asked<'_>, Level),
        budget: &DecodeBudget,
    ) -> Result<MinuteRows, ReadError> {
        self.minute.reread(file)?;
        name.minute_check(self.minute.header())?;
        let bytes = self.minute.owner_rows_bytes(rows_wanted(asked));
        let taken = budget.take(bytes, || self.rows_release());
        let read = self.read_rows_spans_decode(file, asked, level);
        if bytes > ROWS_BYTES_KEPT {
            self.rows_release();
        }
        drop(taken);
        read
    }

    /// Lets go of what the rows of the last minute were decoded in.
    fn rows_release(&mut self) {
        self.decoded = DecodedFile::for_readings();
        self.grouping = None;
        self.rows = OwnerRows::default();
    }

    fn read_rows_spans_decode(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        asked: Asked<'_>,
        level: Level,
    ) -> Result<MinuteRows, ReadError> {
        self.minute.decode_machine(file, &mut self.decoded, &[])?;
        let owners = self.rows_decode(file, asked)?;
        let (tables, rows) = (&self.decoded.tables, &self.rows);
        let grouping = self.grouping.get_or_insert_with(AppGrouping::new);
        let mut questions = Vec::new();
        for (question, owners) in asked.unsaved().zip(owners) {
            // The thread that read the minute does this, since it adds the rows to its file's
            // answer while the threads of the file's other minutes wait.
            let owners = if question.ranks_biggest() {
                owners.minute_folded(question, (grouping, tables), rows)?
            } else {
                owners.named(question, (grouping, tables))
            };
            let mut rankings = Vec::new();
            let counted = owners.minute_counted();
            for ranking in Question::rankings(question) {
                rankings.push(if rows.hold(ranking.measured()) {
                    Some(owners.minute_spans(tables, (&counted, rows), ranking, level)?)
                } else {
                    None
                });
            }
            questions.push(QuestionRows {
                keys: owners.into_keys(),
                rankings,
            });
        }
        Ok(MinuteRows {
            totals: row_totals(&tables.ticks, level)?,
            questions,
        })
    }

    /// Reads into `self.rows` the rows that answer the questions of `asked` the files keep no sums
    /// for, of the minute whose seconds `self.decoded` holds. Returns each question's owners. A
    /// table or a bitmap that failed its checks costs every row, so the rows then hold no reading.
    fn rows_decode(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        asked: Asked<'_>,
    ) -> Result<Vec<UnnamedOwners>, ReadError> {
        self.rows.clear();
        let starters = asked.unsaved().any(|question| question.asks_starters());
        let named = match (self.minute).decode_owners(file, &mut self.decoded, starters) {
            Ok(()) => true,
            Err(ReadError::Refused) => false,
            Err(error) => return Err(error),
        };
        let tables = &self.decoded.tables;
        let grouping = self.grouping.get_or_insert_with(AppGrouping::new);
        grouping.group(tables);
        let owners: Vec<_> = (asked.unsaved())
            .map(|question| UnnamedOwners::new(question, grouping, tables))
            .collect();
        if !named {
            return Ok(owners);
        }

        let wanted = rows_wanted(asked);
        if !owners.iter().any(UnnamedOwners::counts_anyone) {
            // Most minutes of a long range never ran the one process a graph follows.
            self.rows.hold_nobody(wanted);
            return Ok(owners);
        }
        let rows = &mut self.rows;
        match (self.minute).decode_owner_rows(file, &self.decoded, wanted, rows) {
            Ok(()) | Err(ReadError::Refused) => Ok(owners),
            Err(error) => Err(error),
        }
    }
}

/// The readings of the rows that answer the questions of `asked` the files keep no sums for.
fn rows_wanted(asked: Asked<'_>) -> RowReadings {
    let rankings = asked.unsaved().flat_map(Question::rankings);
    RowReadings::of(rankings.map(Ranking::measured))
}

/// What the rows of one minute answer.
pub(super) struct MinuteRows {
    /// The seconds of each of the minute's spans, by the span's first wall second.
    pub(super) totals: BTreeMap<u64, SpanTotals>,
    /// The answer to each question only rows answer.
    pub(super) questions: Vec<QuestionRows>,
}

pub(super) struct QuestionRows {
    pub(super) keys: Vec<(KeyKind, Vec<u8>)>,
    /// Under each of the question's measures, the summary of each owner, by its index in `keys`,
    /// over each span it had a member in, none under a measure whose readings failed their checks.
    pub(super) rankings: Vec<Option<Vec<(u32, u64, AppSummary)>>>,
}

/// The owners each ranking of `asked` asks of the rows of the open file `open`, grouped into Apps
/// by `grouping`, which the first read of owners makes. A read reads the rows of the ticks since
/// one last grouped them alike. Where the read `folds`, the owners that did little count together.
/// Who they are changes as the file grows, so its rows are then read again from the first.
pub(super) fn rows_owners(
    grouping: &mut Option<AppGrouping>,
    open: &mut OpenDecoded,
    (asked, folds): (Asked<'_>, bool),
    retention: (u64, i64),
    (points, left): (&mut Points, &mut usize),
) -> Result<(), ReadError> {
    // Keep source losses in place, before the rankings, which each cover every tick.
    points.owners.retain(|file| !file.has_ticks());
    points.charge_open(left)?;
    if asked.questions.is_empty() {
        return Ok(());
    }
    let (decoded, grouped) = (open.read.file(), &mut open.grouped);
    let ticks = decoded.seconds.len();
    let grouping = grouping.get_or_insert_with(AppGrouping::new);
    grouping.group(&decoded.tables);
    grouped.go_on(&decoded.tables);
    for question in asked.questions {
        let folded = folds && question.folds();
        // A cutoff through the file changes the indexing of its retained ticks. No later read goes
        // on from the owners of some seconds, since the next second's read names others.
        let every_second = question.takes_every_second();
        let grows = !folded && every_second && points.places.len() == ticks;
        let named = LazyCell::new(|| {
            let owners = UnnamedOwners::new(question, grouping, &decoded.tables);
            if folded {
                owners.folded(question, grouping, decoded)
            } else {
                owners.named(question, (grouping, &decoded.tables))
            }
        });
        for ranking in Question::rankings(question) {
            let kept = grows.then(|| grouped.take(ranking, ticks)).flatten();
            let read = match kept {
                Some(kept) if kept.tick_count() == ticks => Ok(kept.asked_as(ranking)),
                kept => (named.seconds(decoded, ranking, retention, kept.as_deref())).map(Arc::new),
            };
            if grows && let Ok(read) = &read {
                grouped.keep(Arc::clone(read));
                grouped.trim(POINT_BYTES_MAX);
            }
            points.owners_charge(ranking, read, left)?;
        }
    }
    Ok(())
}

impl Points {
    /// Takes the owners `read` of an open file for `ranking`, and charges their room to `left`.
    fn owners_charge(
        &mut self,
        ranking: Ranking<'_>,
        read: Result<Arc<FileOwners>, ReadError>,
        left: &mut usize,
    ) -> Result<(), ReadError> {
        let first = self.owners.len();
        let before = allocated(&self.owners);
        self.owners_take(ranking, read)?;
        charge(left, allocated(&self.owners).strict_sub(before))?;
        for added in &self.owners[first..] {
            charge(left, added.kept_bytes())?;
        }
        Ok(())
    }

    /// A refused column has no reliable member count. Count each affected
    /// tick once for this measure, including ticks sharing a wall second.
    fn owners_take(
        &mut self,
        ranking: Ranking<'_>,
        read: Result<Arc<FileOwners>, ReadError>,
    ) -> Result<(), ReadError> {
        if let Some(result) = owners_kept(read)? {
            self.owners.push(result);
        } else {
            self.incomplete = true;
            let lost = super::Losses {
                anyone: super::Evidence {
                    refused: 1,
                    ..super::Evidence::default()
                },
                ..super::Losses::default()
            };
            for place in &self.places {
                let name = place.name();
                self.owners.push(Arc::new(FileOwners::loss(
                    ranking,
                    name.wall_second,
                    Some(&name),
                    &lost,
                )));
            }
        }
        Ok(())
    }
}
