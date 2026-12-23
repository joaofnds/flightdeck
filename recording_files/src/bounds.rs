//! The format's bounds (docs/recording-format.md, Bounds and what the writer does at each). A
//! decoder refuses a file past one, and the writer never writes past one: it opens a new file
//! with the next part, or it leaves something out and counts it.

/// The most raw bytes of one piece of a second, and so of the buffer a decoder decompresses a
/// piece into.
pub const PIECE_RAW_BYTES_MAX: usize = 256 * 1024;
/// The most bytes a zstd frame of a piece takes, `ZSTD_COMPRESSBOUND` of a piece.
pub const PIECE_FRAME_BYTES_MAX: usize = PIECE_RAW_BYTES_MAX + (PIECE_RAW_BYTES_MAX >> 8);
/// The bytes of a record's head: its length and CRC32C.
pub const RECORD_HEAD_BYTES: usize = 8;
/// The bytes after a record's head and before its frame: kind, piece and raw length.
pub const RECORD_FIELDS_BYTES: usize = 6;
/// The most a record's length field may say: its fields and a piece's frame.
pub const RECORD_LENGTH_MAX: usize = RECORD_FIELDS_BYTES + PIECE_FRAME_BYTES_MAX;
/// The most pieces one second takes, which the piece byte's seven low bits number.
pub const PIECES_MAX: usize = 128;

/// The most seconds a file holds.
pub const SECONDS_MAX: usize = 120;
/// The most process rows a file holds over all its seconds, and so the most processes in its
/// table.
pub const PROCESS_ROWS_MAX: usize = 131_072;
/// The same for coalitions.
pub const COALITION_ROWS_MAX: usize = 131_072;
/// An App's members are processes and coalitions.
pub const MEMBER_ROWS_MAX: usize = PROCESS_ROWS_MAX + COALITION_ROWS_MAX;
/// The most events a file holds.
pub const EVENTS_MAX: usize = 131_072;
/// The most programs in a file's table, and the bytes of all their names together.
pub const PROGRAMS_MAX: usize = 16_384;
pub const PROGRAM_TEXT_BYTES_MAX: usize = 4 * 1024 * 1024;
/// The most bytes of a name or a path, the program path bound (`PROGRAM_PATH_BYTES_MAX`).
pub const NAME_BYTES_MAX: usize = 4_095;
/// The most whole-Mac values one second holds, and the most whole-Mac series a file names.
pub const MACHINE_VALUES_PER_SECOND_MAX: usize = 4_096;
pub const MACHINE_SERIES_MAX: usize = 16_384;
/// The most instance labels, such as an interface's name, a file holds, and their text.
pub const LABELS_MAX: usize = 16_384;
pub const LABEL_TEXT_BYTES_MAX: usize = 1024 * 1024;
/// The busiest measured tick had 20,459 events. This leaves room for one process and
/// coalition row per event beside 12,000 live rows while their sum still fits a u16.
pub const SECOND_EVENTS_MAX: usize = 20_736;
pub const SECOND_PROCESSES_MAX: usize = 12_000 + SECOND_EVENTS_MAX;
pub const SECOND_COALITIONS_MAX: usize = 12_000 + SECOND_EVENTS_MAX;
pub const SECOND_MEMBERS_MAX: usize = SECOND_PROCESSES_MAX + SECOND_COALITIONS_MAX;

/// The most bytes of the machine's facts an open file's header holds.
pub const FACTS_BYTES_MAX: usize = 16 * 1024;
/// The entries of a run's program dictionary, from 0.
pub const RUN_PROGRAMS_MAX: usize = 65_536;

/// The bytes of a minute or hour file's prefix.
pub const PREFIX_BYTES: usize = 64;
/// The most bytes of a minute or hour file's header, its column directory included.
pub const HEADER_BYTES_MAX: usize = 1024 * 1024;
/// The most columns a file's directory lists.
pub const COLUMNS_MAX: usize = 30_000;
/// The bytes of one entry of a column directory.
pub const DIRECTORY_ENTRY_BYTES: usize = 32;
/// The most bytes a column takes, stored or decompressed.
pub const COLUMN_BYTES_MAX: usize = 32 * 1024 * 1024;
/// The most values a column holds: an hour's ranking of its ten-second spans, two values a span
/// for each of the most Apps a period keeps, fits, as does a chunk of whole-Mac summaries.
pub const COLUMN_VALUES_MAX: usize = 4_194_304;
/// The most bytes a minute or hour file takes, so every offset fits a `u32`.
pub const FILE_BYTES_MAX: usize = 1024 * 1024 * 1024;
/// The bytes of a column below which it is stored raw rather than compressed.
pub const COLUMN_RAW_BELOW: usize = 64;
/// The most Apps, and process groups, an hour or day file keeps, and so the most rows of a frames
/// column, one an App or a group.
pub const OWNERS_MAX: usize = 4_096;
pub const FRAME_ROWS_MAX: usize = OWNERS_MAX;
/// The most decompressed bytes of one row of a frames column: an App's spans of one measure at
/// one level, at most 360 spans of at most 9 varints each.
pub const FRAME_RAW_BYTES_MAX: usize = 64 * 1024;
/// The most values one frames row holds: each span's flag, partial count, flag of its highest and
/// its highest's six values, over the most spans a level of a period has.
pub const FRAME_ROW_VALUES_MAX: usize = 9 * 360;
/// The most bytes a frames row takes stored, a zstd frame of the most raw bytes.
pub const FRAME_STORED_BYTES_MAX: usize = compress_bound(FRAME_RAW_BYTES_MAX);
/// A frames column's bounds, its rows' times the most rows. A reader decompresses one row at a
/// time, so nothing holds a frames column decompressed whole.
pub const FRAMES_VALUES_MAX: usize = FRAME_ROWS_MAX * FRAME_ROW_VALUES_MAX;
pub const FRAMES_DECOMPRESSED_BYTES_MAX: usize = FRAME_ROWS_MAX * FRAME_RAW_BYTES_MAX;
pub const FRAMES_STORED_BYTES_MAX: usize = FRAME_ROWS_MAX * FRAME_STORED_BYTES_MAX;
/// The most minute files an hour build reads, and the most hour files a day build reads.
pub const HOUR_INPUTS_MAX: u64 = 120;
pub const DAY_INPUTS_MAX: u64 = 48;
/// The largest a sum a minute file keeps may be, in either sign: a span's second count or
/// elapsed time, and an App's or a process group's sum, withheld time or partial count. A day's
/// sums of hour sums of minute sums then never pass an `i64`, so a build adds its inputs without
/// a check that could fail. It is far past what a Mac reaches: an App busy on 1,024 cores for a
/// minute spends 6.1e13 ns of CPU, against 1.6e15.
pub const MINUTE_SUM_MAX: u64 = i64::MAX.cast_unsigned() / (HOUR_INPUTS_MAX * DAY_INPUTS_MAX);
/// The same for an hour file, which sums at most `HOUR_INPUTS_MAX` minute files.
pub const HOUR_SUM_MAX: u64 = MINUTE_SUM_MAX * HOUR_INPUTS_MAX;
/// The same for a day file, which sums at most `DAY_INPUTS_MAX` hour files.
pub const DAY_SUM_MAX: u64 = HOUR_SUM_MAX * DAY_INPUTS_MAX;
/// The bytes a reader takes at a file's start in its first read: the prefix and a header the
/// size this Mac's minute files have.
pub const FIRST_READ_BYTES: usize = 64 * 1024;

/// The most bytes a zstd frame of `size` bytes of input takes, `ZSTD_COMPRESSBOUND` of zstd.h,
/// which `Compressor::output_bound` gives at run time.
#[must_use]
pub const fn compress_bound(size: usize) -> usize {
    let small = if size < 128 * 1024 {
        (128 * 1024_usize).strict_sub(size) >> 11
    } else {
        0
    };
    size.strict_add(size >> 8).strict_add(small)
}

/// The bytes a varint takes at most.
const VARINT_BYTES: usize = 10;
/// The most spans a level of a period has, an hour's ten-second spans.
const PERIOD_SPANS_MAX: usize = 360;

const _: () = assert!(RECORD_LENGTH_MAX < 0xFFFF_FFFF);
// An hour's ranking column, two varints a ten-second span for each App it keeps.
const _: () = assert!(OWNERS_MAX * PERIOD_SPANS_MAX * 2 <= COLUMN_VALUES_MAX);
const _: () = assert!(OWNERS_MAX * PERIOD_SPANS_MAX * 2 * VARINT_BYTES <= COLUMN_BYTES_MAX);
// A frames row, and a frames column of the most rows, whose stored bytes fit a file and whose
// lengths fit an entry's fields.
const _: () = assert!(FRAME_ROW_VALUES_MAX * VARINT_BYTES <= FRAME_RAW_BYTES_MAX);
const _: () = assert!(FRAMES_STORED_BYTES_MAX < FILE_BYTES_MAX);
const _: () = assert!(FRAMES_DECOMPRESSED_BYTES_MAX < 0xFFFF_FFFF);
const _: () = assert!(FRAMES_VALUES_MAX < 0xFFFF_FFFF);
// The App and process group tables of a period, a key of at most a name's bytes and two
// varints each.
const _: () = assert!(OWNERS_MAX * (NAME_BYTES_MAX + 2 * VARINT_BYTES) <= COLUMN_BYTES_MAX);
// A minute's App table, its program text and two varints a program.
const _: () =
    assert!(PROGRAM_TEXT_BYTES_MAX + (PROGRAMS_MAX + 1) * 2 * VARINT_BYTES <= COLUMN_BYTES_MAX);
// A minute's per-row columns.
const _: () = assert!(PROCESS_ROWS_MAX <= COLUMN_VALUES_MAX);
const _: () = assert!(PROCESS_ROWS_MAX * VARINT_BYTES <= COLUMN_BYTES_MAX);
// The members column, whose every row can have an owner of its own: an App, a group and a count,
// then a second and a status.
const _: () = assert!(MEMBER_ROWS_MAX <= COLUMN_VALUES_MAX);
const _: () = assert!(MEMBER_ROWS_MAX * 5 * VARINT_BYTES <= COLUMN_BYTES_MAX);
const _: () = assert!(EVENTS_MAX * 6 <= COLUMN_VALUES_MAX);
const _: () = assert!(FILE_BYTES_MAX < 0xFFFF_FFFF);
const _: () = assert!(PREFIX_BYTES + HEADER_BYTES_MAX < FILE_BYTES_MAX);
const _: () = assert!(COLUMNS_MAX * DIRECTORY_ENTRY_BYTES < HEADER_BYTES_MAX);
const _: () = assert!(FIRST_READ_BYTES >= PREFIX_BYTES);
const _: () = assert!(SECOND_PROCESSES_MAX <= PROCESS_ROWS_MAX);
const _: () = assert!(SECOND_COALITIONS_MAX <= COALITION_ROWS_MAX);
const _: () = assert!(SECOND_EVENTS_MAX <= EVENTS_MAX);
const _: () = assert!(SECONDS_MAX <= 128);
const _: () = assert!(FRAME_RAW_BYTES_MAX >= 360 * 9 * 10);
const _: () = assert!(FRAME_RAW_BYTES_MAX < COLUMN_BYTES_MAX);
const _: () = assert!(DAY_SUM_MAX <= i64::MAX.cast_unsigned());
