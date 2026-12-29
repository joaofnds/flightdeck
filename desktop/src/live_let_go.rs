//! What a page says of an hour older than a day, whose seconds the recording let go of and which it
//! keeps only the averages and peaks of ten seconds of (docs/recording-format.md, Retention). They
//! hold neither a single process nor a single sensor.
use crate::chart_axes::{clock, other_day};
use crate::live_board_bar::today_or;

pub(crate) const PROCESSES_LET_GO: &str = "Single processes are kept for one day";
pub(crate) const SENSORS_LET_GO: &str = "Single sensors are kept for one day";
pub(crate) const STARTERS_LET_GO: &str = "Who started a program is kept for one day";
/// Said of a graph that splits a reading by more than the averages do.
pub(crate) const SPLIT_LET_GO: &str = "Kept for one day";

/// Said of a table where a row adds several Apps up, whose highest together only the seconds tell.
pub(crate) const HIGHEST_LET_GO: &str = "The highest of some rows is kept for one day.";

/// Said where the recording keeps the processes of the last part of a range alone, which begins at
/// wall second `first`.
pub(crate) fn processes_kept_since(first: u64) -> String {
    format!("{PROCESSES_LET_GO}, here since {}", since(first))
}

/// What is left of a range, of what only single seconds tell, where the recording let go of some.
#[derive(Clone, Copy)]
pub(crate) enum Kept {
    Nothing,
    /// The part that begins at this wall second.
    Since(u64),
}

impl Kept {
    /// What stands beside the title of a graph that draws some of the range, or some of its lines
    /// over all of it.
    pub(crate) fn beside_title(self) -> String {
        match self {
            Self::Nothing => SPLIT_LET_GO.into(),
            Self::Since(first) => format!("Kept since {}", since(first)),
        }
    }
}

/// Wall second `first` as a time, with its day where that is not today.
fn since(first: u64) -> String {
    let time = clock(first, true);
    match other_day(first, today_or(first)) {
        Some(day) => format!("{day} {time}"),
        None => time,
    }
}
