//! What a reader decodes one file through: the buffers a file's columns and seconds decode into,
//! kept from one file to the next.
use std::sync::Arc;

use super::apps::{FileOwners, OwnerMeasure, Owners, owners_kept, read_apps_rows};
use super::{Points, owners_read};
use crate::ReadAt;
use crate::ReadError;
use crate::apps::AppGrouping;
use crate::minute::{MinuteFile, SECOND_MEASURES, ids};
use crate::names::FileName;
use crate::open_file::DecodedFile;
use crate::summary::MEASURES;

/// The buffers one file decodes through: a minute file's prefix, header and columns, the seconds
/// and rows of a minute file, the header of an open file, and the grouping of a file's processes
/// into Apps.
pub(super) struct FileDecoder {
    pub(super) minute: MinuteFile,
    pub(super) decoded: DecodedFile,
    /// The grouping of a file's processes into Apps, made at the first read of Apps from rows,
    /// since most readers read none.
    pub(super) grouping: Option<AppGrouping>,
}

impl FileDecoder {
    pub(super) fn new() -> Self {
        Self {
            minute: MinuteFile::with_room(),
            decoded: DecodedFile::new(),
            grouping: None,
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
        let mut minute = points.of_file(&self.decoded, &refused)?;
        // A minute file keeps each App's seconds only of the Overview's measures, and no process
        // group's, so a read of the others groups the file's rows, decoded once for all of them.
        let (columns, rows): (Vec<_>, Vec<_>) =
            owners_read(points.asked()).partition(|&(measure, owners)| {
                owners == Owners::Apps && SECOND_MEASURES.contains(&measure)
            });
        let mut app_seconds = vec![ids::APPS];
        app_seconds.extend(
            columns
                .iter()
                .map(|&(measure, _)| ids::app_seconds(measure)),
        );
        self.minute.load(file, &app_seconds)?;
        for (measure, _) in columns {
            minute
                .owners
                .extend(owners_kept(self.read_apps_minute(file, measure))?);
        }
        if !rows.is_empty() {
            minute
                .owners
                .extend(self.read_sealed_minute_rows(file, &rows)?);
        }
        Ok(minute)
    }

    /// The owners each of `asked` names of the minute file `file`, which `self.minute` last read,
    /// grouped from its rows, which it decodes into `self.decoded` with only the process readings
    /// the measures of `asked` add up. A measure one of whose readings fails its column's checks
    /// names none, and every measure names none where the file fails the checks of a column the
    /// rows themselves need.
    fn read_sealed_minute_rows(
        &mut self,
        file: &(impl ReadAt + ?Sized),
        asked: &[OwnerMeasure<'_>],
    ) -> Result<Vec<Arc<FileOwners>>, ReadError> {
        let readings: Vec<usize> = asked
            .iter()
            .flat_map(|&(measure, _)| MEASURES[measure].readings.iter().copied())
            .collect();
        match self
            .minute
            .decode_process_rows(file, &mut self.decoded, &readings)
        {
            Ok(()) => {}
            Err(ReadError::Refused) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        }
        let decoded = &self.decoded;
        let held = asked.iter().copied().filter(|&(measure, _)| {
            MEASURES[measure]
                .readings
                .iter()
                .all(|&reading| decoded.process_reading_held(reading))
        });
        rows_owners(&mut self.grouping, decoded, held)
    }
}

/// The owners each of `asked` names of the rows `decoded` holds, of an open file or a minute file,
/// grouped into Apps by `grouping`, which the first read of owners makes. The rows hold every
/// process reading the measures of `asked` add up.
pub(super) fn rows_owners<'a>(
    grouping: &mut Option<AppGrouping>,
    decoded: &DecodedFile,
    asked: impl IntoIterator<Item = OwnerMeasure<'a>>,
) -> Result<Vec<Arc<FileOwners>>, ReadError> {
    let mut owners = Vec::new();
    for owner in asked {
        let grouping = grouping.get_or_insert_with(AppGrouping::new);
        owners.extend(owners_kept(read_apps_rows(grouping, decoded, owner))?);
    }
    Ok(owners)
}
