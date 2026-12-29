//! Bound the buffer payload of one active query with the prior page released.
//! Parts share a single decoder. Open runs add metadata, never another decoded file.
use super::super::open_cache::{DECODERS, POINT_BYTES_MAX};
use super::parts::PARTS_MAX;
use super::search::RANKING_BYTES_MAX;
use super::{Observation, PAGE_ROWS_MAX};
use crate::bounds::{
    COALITION_ROWS_MAX, COLUMN_BYTES_MAX, COLUMNS_MAX, EVENTS_MAX, FACTS_BYTES_MAX,
    HEADER_BYTES_MAX, LABEL_TEXT_BYTES_MAX, LABELS_MAX, MACHINE_VALUES_PER_SECOND_MAX,
    PIECE_RAW_BYTES_MAX, PROCESS_ROWS_MAX, PROGRAM_TEXT_BYTES_MAX, PROGRAMS_MAX, RECORD_HEAD_BYTES,
    RECORD_LENGTH_MAX, SECOND_PROCESSES_MAX, SECONDS_MAX,
};
use crate::column::Entry;
use crate::open_file::{
    DecodedCoalition, DecodedEvent, DecodedProcess, DecodedSecond, FileCoalition, FileProcess,
    FileProgram, FileStarter,
};
use crate::second::{Label, MachineValue, NetworkRow, PROCESS_GAUGES, ProcessIdentity, Tick};

const MIB: usize = 1_024 * 1_024;
const DECODED: usize = FACTS_BYTES_MAX
    + PROGRAMS_MAX * size_of::<FileProgram>()
    + PROGRAM_TEXT_BYTES_MAX
    + PROCESS_ROWS_MAX
        * (size_of::<FileProcess>() + size_of::<FileStarter>() + size_of::<DecodedProcess>())
    + COALITION_ROWS_MAX * (size_of::<FileCoalition>() + size_of::<DecodedCoalition>())
    + LABELS_MAX * size_of::<Label>()
    + LABEL_TEXT_BYTES_MAX
    + SECONDS_MAX * (size_of::<Tick>() + size_of::<DecodedSecond>())
    + SECONDS_MAX * MACHINE_VALUES_PER_SECOND_MAX * size_of::<MachineValue>()
    + EVENTS_MAX * size_of::<DecodedEvent>();

const OPEN: usize = RECORD_HEAD_BYTES
    + RECORD_LENGTH_MAX
    + PIECE_RAW_BYTES_MAX
    + (PROCESS_ROWS_MAX + SECOND_PROCESSES_MAX) * size_of::<bool>()
    + PROCESS_ROWS_MAX * (size_of::<[i64; PROCESS_GAUGES]>() + 1);
const MINUTE: usize =
    2 * HEADER_BYTES_MAX + COLUMNS_MAX * size_of::<Entry>() + PROCESS_ROWS_MAX * size_of::<u32>();
const QUERY: usize = PAGE_ROWS_MAX * size_of::<Observation>()
    + PROCESS_ROWS_MAX * size_of::<(ProcessIdentity, [bool; 2])>()
    + PARTS_MAX * size_of::<([u8; 16], u64, u64)>();

/// One chart reader's open decoders and retained points. Include both the
/// previous points and their replacement. Sealed charts have separate caches.
pub const OPEN_CACHE_BYTES_MAX: usize = 184 * MIB;
const _: () = {
    let rows = DECODED - EVENTS_MAX * size_of::<DecodedEvent>();
    let decoders = DECODERS * (rows + OPEN);
    assert!(decoders + 2 * POINT_BYTES_MAX <= OPEN_CACHE_BYTES_MAX);
};

/// Conservative heap budget in bytes for one incident reader and its current page.
/// Includes transient growth of the decoder, column cache and placement buffers.
/// Excludes the caller's selection, any retained results and allocator overhead.
pub const INCIDENT_BYTES_MAX: usize = 487 * MIB;

// Account for the previous allocation during growth and up to twice the logical
// length for the replacement. Allow 16 MiB for both part listings, directory scratch,
// the selected column offsets, facts, and the two static zstd workspaces.
const _: () = {
    assert!(crate::minute::DETAIL_PREFETCH_BYTES_MAX <= 8 * 1_024 * 1_024);
    assert!(PARTS_MAX <= 4_096);
    let detail = DECODED + PROCESS_ROWS_MAX * size_of::<NetworkRow>();
    // Stored and decompressed columns can both retain twice their limit, but
    // only one can be growing and still hold its previous allocation.
    let columns = (2 * 2 + 1) * COLUMN_BYTES_MAX;
    let read = OPEN + columns + 3 * (detail + MINUTE + 8 * MIB);
    assert!(read + 3 * QUERY + 16 * MIB <= INCIDENT_BYTES_MAX);
    // A search holds its ranking where a page holds its rows, and lets no buffer of it grow.
    assert!(read + RANKING_BYTES_MAX + 16 * MIB <= INCIDENT_BYTES_MAX);
};
