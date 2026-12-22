//! The Apps page's process group table of the App it drew, at the newest second the files hold, in
//! the shape the page shows.
use std::collections::BTreeMap;

use recording_files::apps::KeyKind;
use recording_files::read::{OwnerReading, Points, ReadingName};

use super::FilesError;
use super::rankings::{
    coalitions_refused, counted, processes_counted, reading_members, reading_sum,
    with_coalitions_refused,
};
use crate::live_executables::{Executable, Subtotal};
use crate::live_projection::{APP_LIST_ROUTE, app_display_name, measure_index};
use crate::live_request::app_key_bytes_hex;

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
// executables' names, and a group with no CPU time read after them.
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

/// The process groups of the App whose groups `seconds` rank, a read at the second level, in the
/// reading `shown` names, in the table's order: none where they rank no App's groups or it names
/// no reading.
pub fn second_executables(
    seconds: &Points,
    shown: Option<ReadingName>,
) -> Result<Vec<Executable>, FilesError> {
    let (Some(_), Some(reading)) = (seconds.grouped_app(), shown) else {
        return Ok(Vec::new());
    };

    let mut groups: Vec<Executable> = Vec::new();
    let mut places: BTreeMap<Vec<u8>, usize> = BTreeMap::new();
    let mut members: Vec<[u64; TABLE_COLUMNS.len()]> = Vec::new();
    let mut losses = [None; TABLE_COLUMNS.len()];
    for (place, column) in TABLE_COLUMNS.iter().enumerate() {
        let measure = measure_index(column.measure);
        let ranked = seconds
            .ranked_groups_of(measure, reading)
            .map_err(FilesError::Read)?;
        losses[place] = super::rankings::column_loss(&ranked);
        for group in ranked.ranked() {
            let index = *places.entry(group.key.clone()).or_insert_with(|| {
                groups.push(second_executables_group(group.kind, &group.key, &ranked));
                members.push([0; TABLE_COLUMNS.len()]);
                groups.len() - 1
            });
            let reading = ranked.reading(group);
            members[index][place] = reading_members(&reading);
            let executable = &mut groups[index];
            let instances = processes_counted(measure, &reading)
                .map(counted)
                .transpose()?;
            executable.instances = executable.instances.max(instances);
            *(column.subtotal)(executable) = subtotal(&reading)?;
        }
    }

    for (group, members) in groups.iter_mut().zip(&members) {
        second_executables_complete(group, members, &losses)?;
    }
    Ok(groups)
}

/// Gives `group` the loss of each column the recording lost, which `losses` holds, and marks each
/// other column that misses a coalition macOS refused. `members` holds how many of the group's
/// members each column counts.
fn second_executables_complete(
    group: &mut Executable,
    members: &[u64; TABLE_COLUMNS.len()],
    losses: &[Option<OwnerReading>; TABLE_COLUMNS.len()],
) -> Result<(), FilesError> {
    let measures = TABLE_COLUMNS.map(|column| measure_index(column.measure));
    let coalitions = coalitions_refused(measures.into_iter().zip(*members));

    for (place, column) in TABLE_COLUMNS.iter().enumerate() {
        let reading = (column.subtotal)(group);
        if let Some(loss) = &losses[place] {
            *reading = subtotal(loss)?;
        } else {
            reading.evidence =
                with_coalitions_refused(measures[place], reading.evidence, coalitions);
        }
    }
    Ok(())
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

/// A group's reading as the table adds it up: the readings of its processes the second knew, how
/// many those were, and how many it did not know.
fn subtotal(reading: &OwnerReading) -> Result<Subtotal, FilesError> {
    let known = reading_sum(reading.sum)?;
    Ok(Subtotal {
        known,
        evidence: reading.evidence,
    })
}
