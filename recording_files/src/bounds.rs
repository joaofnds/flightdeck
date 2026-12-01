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
/// The most events a file holds.
pub const EVENTS_MAX: usize = 131_072;
/// The most programs in a file's table, and the bytes of all their names together.
pub const PROGRAMS_MAX: usize = 16_384;
pub const PROGRAM_TEXT_BYTES_MAX: usize = 4 * 1024 * 1024;
/// The most bytes of a name or a path, the program path bound of today's ring.
pub const NAME_BYTES_MAX: usize = 4_095;
/// The most whole-Mac values one second holds, and the most whole-Mac series a file names.
pub const MACHINE_VALUES_PER_SECOND_MAX: usize = 4_096;
pub const MACHINE_SERIES_MAX: usize = 16_384;
/// The most instance labels, such as an interface's name, a file holds, and their text.
pub const LABELS_MAX: usize = 16_384;
pub const LABEL_TEXT_BYTES_MAX: usize = 1024 * 1024;
/// The most rows of each kind one second holds: a tick reads at most 28,384 processes and
/// coalitions, which `kern.maxproc` and the coalition reader bound, and the tracker drains at most
/// 16,384 events.
pub const SECOND_PROCESSES_MAX: usize = 28_384;
pub const SECOND_COALITIONS_MAX: usize = 28_384;
pub const SECOND_EVENTS_MAX: usize = 16_384;
/// The most bytes of the machine's facts an open file's header holds.
pub const FACTS_BYTES_MAX: usize = 16 * 1024;
/// The entries of a run's program dictionary, from 0 (collector/src/ring/identity.rs).
pub const RUN_PROGRAMS_MAX: usize = 65_536;

const _: () = assert!(RECORD_LENGTH_MAX < 0xFFFF_FFFF);
const _: () = assert!(SECOND_PROCESSES_MAX <= PROCESS_ROWS_MAX);
const _: () = assert!(SECOND_COALITIONS_MAX <= COALITION_ROWS_MAX);
const _: () = assert!(SECOND_EVENTS_MAX <= EVENTS_MAX);
const _: () = assert!(SECONDS_MAX <= 128);
