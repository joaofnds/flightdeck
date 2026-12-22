//! What a reader decodes one file through: the buffers a file's columns and seconds decode into,
//! kept from one file to the next.
use std::sync::Arc;

use super::apps::{FileOwners, OwnerMeasure, Owners, owners_kept, read_apps_rows};
use super::{Points, owners_read};
use crate::ReadAt;
use crate::ReadError;
use crate::apps::AppGrouping;
use crate::minute::members::SelectedStatuses;
use crate::minute::{MinuteFile, ids};
use crate::names::FileName;
use crate::open_file::DecodedFile;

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
            decoded: DecodedFile::for_readings(),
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
        let asked: Vec<_> = owners_read(points.asked()).collect();
        let mut columns = vec![ids::APPS, ids::GROUPS];
        if !asked.is_empty() {
            columns.push(crate::minute::members::MEMBERS);
        }
        columns.extend(
            asked
                .iter()
                .map(|&(measure, _)| ids::group_seconds(measure)),
        );
        self.minute.load(file, &columns)?;
        // A ranked App's groups asked under several measures read the members column once for
        // all of them. Every other read streams it, as a single measure needs it once.
        let gather = points
            .asked()
            .2
            .is_some_and(|groups| groups.measures.len() > 1);
        let mut selected = SelectedStatuses::default();
        for owner in asked {
            let selected =
                (gather && matches!(owner.1, Owners::GroupsOf(_))).then_some(&mut selected);
            let read = self.read_owners_minute(file, owner, points.kept_from, selected);
            minute.owners_take(owner, read)?;
        }
        Ok(minute)
    }
}

/// The owners each of `asked` names of the rows `decoded` holds of an open file, grouped into Apps
/// by `grouping`, which the first read of owners makes.
pub(super) fn rows_owners<'a>(
    grouping: &mut Option<AppGrouping>,
    decoded: &DecodedFile,
    asked: impl IntoIterator<Item = OwnerMeasure<'a>>,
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
    let mut asked = asked.into_iter().peekable();
    if asked.peek().is_none() {
        return Ok(());
    }
    let grouping = grouping.get_or_insert_with(AppGrouping::new);
    grouping.group(&decoded.tables);
    for owner in asked {
        let first = points.owners.len();
        let before = allocated(&points.owners);
        let kept = previous.next().map(Arc::as_ref);
        points.owners_take(
            owner,
            read_apps_rows(grouping, decoded, owner, retention, kept),
        )?;
        charge(left, allocated(&points.owners).strict_sub(before))?;
        for added in &points.owners[first..] {
            charge(left, added.kept_bytes())?;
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
        owner: OwnerMeasure<'_>,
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
                    owner,
                    name.wall_second,
                    Some(&name),
                    &lost,
                )));
            }
        }
        Ok(())
    }
}
