//! The Apps page's process group table of the App it drew, at the newest second the files hold, in
//! the shape the worker's table gives the live Mac's, so the page shows both alike.
use std::collections::BTreeMap;

use recording_files::apps::KeyKind;
use recording_files::read::{OwnerReading, Points};

use super::FilesError;
use super::rankings::reading_known;
use crate::live_executables::{Executable, Subtotal};
use crate::live_projection::{APP_LIST_ROUTE, app_display_name, measure_index};
use crate::live_source::app_key_bytes_hex;

/// A column of the table the files fill: the measure of `MEASURES` it reads, and the reading of
/// a group it fills.
struct TableColumn {
    measure: &'static str,
    subtotal: fn(&mut Executable) -> &mut Subtotal,
}

/// The table's columns. The table shows no disk reads, writes or page-ins apart, so the files'
/// table reads none of them.
const TABLE_COLUMNS: [TableColumn; 7] = [
    TableColumn {
        measure: "cpu_ns",
        subtotal: |group| &mut group.cpu_ns,
    },
    TableColumn {
        measure: "resident_bytes",
        subtotal: |group| &mut group.resident_bytes,
    },
    TableColumn {
        measure: "footprint_bytes",
        subtotal: |group| &mut group.footprint_bytes,
    },
    TableColumn {
        measure: "disk_bytes",
        subtotal: |group| &mut group.disk_io_bytes,
    },
    TableColumn {
        measure: "energy_nj",
        subtotal: |group| &mut group.energy_nj,
    },
    TableColumn {
        measure: "idle_wakeups",
        subtotal: |group| &mut group.idle_wakeups,
    },
    TableColumn {
        measure: "threads",
        subtotal: |group| &mut group.threads,
    },
];

// CPU time comes first, so the table holds the groups in its order, highest first, then by their
// executables' names, and a group with no CPU time read after them, the worker's table's order
// wherever the names are UTF-8, since the worker orders equal CPU by the names it displays.
const _: () = assert!(matches!(TABLE_COLUMNS[0].measure.as_bytes(), b"cpu_ns"));

/// The measures of `MEASURES` whose process groups the readouts of page `route` read at its newest
/// second, whether or not its charts are in view: on the Apps page those its process group table
/// shows, and none elsewhere.
pub fn readout_group_measures(route: &str) -> Vec<usize> {
    if route != APP_LIST_ROUTE {
        return Vec::new();
    }
    TABLE_COLUMNS
        .iter()
        .map(|column| measure_index(column.measure))
        .collect()
}

/// The process groups of the App whose groups `seconds` rank, a read at the second level, at the
/// newest second they hold, in the worker's table's order: none where they rank no App's groups
/// or hold no second.
pub fn second_executables(seconds: &Points) -> Result<Vec<Executable>, FilesError> {
    let (Some(_), Some(newest)) = (seconds.grouped_app(), seconds.count().checked_sub(1)) else {
        return Ok(Vec::new());
    };
    let second = seconds.wall_second(newest);

    let mut groups: Vec<Executable> = Vec::new();
    let mut places: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    for column in &TABLE_COLUMNS {
        let ranked = seconds
            .ranked_groups_in(measure_index(column.measure), second..second + 1)
            .map_err(FilesError::Read)?;
        for group in ranked.ranked() {
            let index = *places.entry(group.key.clone()).or_insert_with(|| {
                groups.push(second_executables_group(group.kind, &group.key, &ranked));
                groups.len() - 1
            });
            let reading = ranked.reading(group);
            let executable = &mut groups[index];
            executable.instances = executable.instances.max(reading_members(reading)?);
            *(column.subtotal)(executable) = subtotal(reading)?;
        }
    }

    Ok(groups)
}

/// The group of executable `name`, of kind `kind`, before any of its readings, its rates over the
/// nanoseconds `ranked` read.
fn second_executables_group(
    kind: KeyKind,
    name: &[u8],
    ranked: &recording_files::read::RankedOwners,
) -> Executable {
    assert!(
        kind == KeyKind::Executable,
        "the page reads no App's groups of the processes of no App"
    );
    Executable::new(
        format!("hex:{}", app_key_bytes_hex(name)),
        app_display_name(kind, name),
        Some(ranked.elapsed_ns()),
    )
}

/// A group's reading as the worker's table adds it up: the readings of its processes the second
/// knew, how many those were, and how many it did not know.
fn subtotal(reading: OwnerReading) -> Result<Subtotal, FilesError> {
    let known = u64::try_from(reading.sum).map_err(|_| {
        FilesError::Chart("A process group's reading in the recording's files is below zero".into())
    })?;
    Ok(Subtotal {
        known,
        measured: members(reading_known(reading.known))?,
        unavailable: members(reading.unknown)?,
        overflowed: false,
    })
}

/// The processes of a group `reading` read, those whose reading the second knew and those it did
/// not.
fn reading_members(reading: OwnerReading) -> Result<u32, FilesError> {
    members(reading_known(reading.known).strict_add(reading.unknown))
}

/// `count` processes, as the table counts them.
fn members(count: u64) -> Result<u32, FilesError> {
    u32::try_from(count).map_err(|_| {
        FilesError::Chart("A process group in the recording's files has too many processes".into())
    })
}
