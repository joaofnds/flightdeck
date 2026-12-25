//! What a reader decodes one file through: the buffers a file's columns and seconds decode into,
//! kept from one file to the next.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::Points;
use super::apps::{FileOwners, RowOwners, owners_kept, row_totals};
use super::biggest::{biggest, others};
use super::question::{Asked, Question, Ranking};
use super::room::Room;
use crate::ReadAt;
use crate::apps::{AppGrouping, KeyKind};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::level::Level;
use crate::minute::members::SelectedStatuses;
use crate::minute::{MinuteFile, OwnerRows, RowReadings, SpanTotals, ids};
use crate::names::FileName;
use crate::open_file::DecodedFile;
use crate::period::{Period, PeriodFile};
use crate::summary::AppSummary;
use crate::{ReadError, Refusal};

/// The buffers one file decodes through: a minute file's prefix, header and columns, the seconds
/// and rows of a minute file, the header of an open file, and an hour and a day file's columns.
pub(super) struct FileDecoder {
    pub(super) minute: MinuteFile,
    pub(super) decoded: DecodedFile,
    /// The grouping of a minute file's processes, made at the first question its rows answer.
    grouping: Option<AppGrouping>,
    rows: OwnerRows,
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
        self.minute.reread(file)?;
        name.minute_check(self.minute.header())?;
        let mut refused = self
            .minute
            .decode_machine(file, &mut self.decoded, readings)?;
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
        let asked = points.asked();
        self.minute.load(file, &saved_columns(asked))?;
        for (question, owners) in asked.saved() {
            // The measures of one App's owners take the members column once together. A read of
            // every App streams it, since those statuses are the whole minute's.
            let mut shared = question.shares_statuses().then(SelectedStatuses::default);
            for ranking in Question::rankings(question) {
                let kept_from = points.kept_from;
                let ranked = (ranking, owners);
                let mut read = self.read_owners_minute(file, ranked, kept_from, shared.as_mut());
                if let Ok(owners) = &mut read {
                    owners.share_keys(minute.owners.last().map(Arc::as_ref));
                }
                minute.owners_take(ranking, read)?;
            }
        }
        self.read_rows_minute(file, points, &mut minute)?;
        Ok(minute)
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
        let owners = self.rows_decode(file, asked)?;
        let (tables, rows) = (&self.decoded.tables, &self.rows);
        let retention = (points.kept_from, tables.retention_offset_ns);
        for (question, owners) in asked.unsaved().zip(owners) {
            for ranking in Question::rankings(question) {
                let mut read = if rows.hold(ranking.measured()) {
                    owners.minute_seconds(tables, rows, ranking, retention)
                } else {
                    Err(ReadError::Refused)
                };
                if let Ok(owners) = &mut read {
                    owners.share_keys(minute.owners.last().map(Arc::as_ref));
                }
                minute.owners_take(ranking, read)?;
            }
        }
        Ok(())
    }

    /// What the rows of the minute file `file`, named `name`, answer of `asked` over each span of
    /// `level`, where the retention period keeps every tick of the file.
    pub(super) fn read_rows_spans(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        name: &FileName,
        asked: Asked<'_>,
        level: Level,
    ) -> Result<MinuteRows, ReadError> {
        self.minute.reread(file)?;
        name.minute_check(self.minute.header())?;
        self.minute.decode_machine(file, &mut self.decoded, &[])?;
        let owners = self.rows_decode(file, asked)?;
        let (tables, rows) = (&self.decoded.tables, &self.rows);
        let mut questions = Vec::new();
        for (question, owners) in asked.unsaved().zip(owners) {
            let mut rankings = Vec::new();
            let counted = owners.minute_counted();
            for ranking in Question::rankings(question) {
                rankings.push(if rows.hold(ranking.measured()) {
                    Some(owners.minute_spans(tables, (&counted, rows), ranking, level)?)
                } else {
                    None
                });
            }
            let rows = QuestionRows {
                keys: owners.into_keys(),
                rankings,
            };
            questions.push(if question.ranks_biggest() {
                rows.folded(question)?
            } else {
                rows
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
    ) -> Result<Vec<RowOwners>, ReadError> {
        self.rows.clear();
        let named = match self.minute.decode_owners(file, &mut self.decoded) {
            Ok(()) => true,
            Err(ReadError::Refused) => false,
            Err(error) => return Err(error),
        };
        let tables = &self.decoded.tables;
        let grouping = self.grouping.get_or_insert_with(AppGrouping::new);
        grouping.group(tables);
        let owners: Vec<_> = (asked.unsaved())
            .map(|question| RowOwners::new(question, grouping, tables))
            .collect();
        if !named {
            return Ok(owners);
        }

        let measures = asked.unsaved().flat_map(Question::rankings);
        let wanted = RowReadings::of(measures.map(Ranking::measured));
        if !owners.iter().any(RowOwners::counts_anyone) {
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

impl QuestionRows {
    /// These rows under `question`, which ranks the biggest, with the owners that did little over
    /// the minute counted together. The thread that read the minute does this, since it adds the
    /// rows to its file's answer while the threads of the file's other minutes wait.
    fn folded(self, question: &Arc<Question>) -> Result<Self, Refusal> {
        assert!(question.ranks_biggest());
        let sums = (self.rankings.iter().flatten())
            .map(|rows| rows.iter().map(|(owner, _, read)| (*owner, read.sum)));
        let apart = biggest(self.keys.len(), sums);

        let mut keys = Vec::new();
        let mut owner_of = Vec::with_capacity(self.keys.len());
        for (key, apart) in self.keys.into_iter().zip(apart) {
            owner_of.push(apart.then_some(u32_from_usize(keys.len())));
            if apart {
                keys.push(key);
            }
        }
        let together = u32_from_usize(keys.len());
        if keys.len() < owner_of.len() {
            keys.push(others());
        }

        let mut rankings = Vec::new();
        for (ranking, rows) in Question::rankings(question).zip(self.rankings) {
            let Some(rows) = rows else {
                rankings.push(None);
                continue;
            };
            let mut kept = Vec::new();
            let mut little = BTreeMap::<u64, AppSummary>::new();
            for (owner, span, summary) in rows {
                match owner_of[usize_from_u32(owner)] {
                    Some(owner) => kept.push((owner, span, summary)),
                    None => little
                        .entry(span)
                        .or_default()
                        .merge(ranking.kind(), &summary)?,
                }
            }
            kept.extend((little.into_iter()).map(|(span, summary)| (together, span, summary)));
            rankings.push(Some(kept));
        }
        Ok(Self { keys, rankings })
    }
}

/// The ids of the columns of a minute file that hold the seconds of the owners the files keep sums
/// of, under each measure `asked` ranks them under.
fn saved_columns(asked: Asked<'_>) -> Vec<u64> {
    let measures: Vec<usize> = (asked.saved())
        .flat_map(|(question, _)| question.measures().iter().copied())
        .collect();
    if measures.is_empty() {
        return Vec::new();
    }
    let mut columns = vec![ids::APPS, ids::GROUPS, crate::minute::members::MEMBERS];
    columns.extend(measures.into_iter().map(ids::group_seconds));
    columns
}

/// The owners each ranking of `asked` asks of the rows `decoded` holds of an open file, grouped
/// into Apps by `grouping`, which the first read of owners makes. Where the read `folds`, the
/// owners that did little count together. Who they are changes as the file grows, so its rows are
/// then read again from the first.
pub(super) fn rows_owners(
    grouping: &mut Option<AppGrouping>,
    decoded: &DecodedFile,
    (asked, folds): (Asked<'_>, bool),
    retention: (u64, i64),
    (points, left): (&mut Points, &mut usize),
) -> Result<(), ReadError> {
    use super::open_cache::{allocated, charge};
    // Keep source losses in place. Replace each prior ranking with one
    // including the append, using the same measure order as the first read.
    let previous: Vec<_> = points
        .owners
        .extract_if(.., |file| file.has_ticks())
        .collect();
    let mut previous = previous.iter();
    points.charge_open(left)?;
    if asked.questions.is_empty() {
        return Ok(());
    }
    let grouping = grouping.get_or_insert_with(AppGrouping::new);
    grouping.group(&decoded.tables);
    for question in asked.questions {
        let owners = RowOwners::new(question, grouping, &decoded.tables);
        let folded = folds && question.folds();
        let owners = if folded {
            owners.folded(decoded, question)
        } else {
            owners
        };
        for ranking in Question::rankings(question) {
            let first = points.owners.len();
            let before = allocated(&points.owners);
            let kept = previous.next().filter(|_| !folded).map(Arc::as_ref);
            points.owners_take(ranking, owners.seconds(decoded, ranking, retention, kept))?;
            charge(left, allocated(&points.owners).strict_sub(before))?;
            for added in &points.owners[first..] {
                charge(left, added.kept_bytes())?;
            }
        }
    }
    assert!(previous.next().is_none());
    Ok(())
}

impl Points {
    /// A refused column has no reliable member count. Count each affected
    /// tick once for this measure, including ticks sharing a wall second.
    fn owners_take(
        &mut self,
        ranking: Ranking<'_>,
        read: Result<FileOwners, ReadError>,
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
