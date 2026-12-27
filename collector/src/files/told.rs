//! What the recording process tells the app that started it, one line on its standard output
//! for each change of state or requested progress report (docs/recording-format.md, What the
//! process tells the app). The process writes these and the app reads them, so both take them
//! from here.

/// The first line, naming the protocol, so an app that reads a recording process of another
/// build says so rather than misread it.
pub const PROTOCOL: &str = "flightdeck recording process 1";
/// The line that says the recording is under way.
pub const RECORDING: &str = "recording";
/// The start of the line that says appending paused, followed by why.
pub const PAUSED: &str = "paused: ";
/// The line that says a recorded minute still awaits a later seal attempt.
pub const UNSAVED: &str = "unsaved";
/// The line that clears an earlier warning once no deferred seal remains.
pub const SAVED: &str = "saved";
/// The start of the line that says why the process is about to stop, its last.
pub const STOPPED: &str = "stopped: ";
/// The longest line with its newline, `PIPE_BUF` of <sys/syslimits.h>, so a pipe takes each
/// line in one write, never split and never cut short.
pub const LINE_BYTES_MAX: usize = 512;

const _: () = assert!(PROTOCOL.len() < LINE_BYTES_MAX);

#[cfg(test)]
mod tests;

mod apps;
pub use apps::{Apps, LINE_APPS_MAX};

mod cores;
pub use cores::{CORES_MAX, Cores};

mod progress;
pub use progress::{Progress, Reason, cleanup_encode, cleanup_parse};

mod readings;
pub use readings::{LINES, Readings};

/// Set to "1" by supervisors that can read progress in addition to the protocol 1 transitions.
pub const PROGRESS_ENV: &str = "FLIGHTDECK_RECORDING_PROGRESS";
