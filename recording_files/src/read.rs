//! Reads the lines a chart draws from the recording's files (docs/recording-format.md, Which file
//! a reader takes).
use std::io;
use std::ops::Range;
use std::path::Path;

use crate::ReadError;
use crate::convert::usize_from_u32;
use crate::directory::{Directory, Listing};
use crate::lifecycle::{DAY_ENTRIES_MAX, OPEN_ENTRIES_MAX};
use crate::lines::{Line, SecondReadings, line_readings, line_value};
use crate::minute::MinuteFile;
use crate::names::{FileName, Name, date_name, name_parse};
use crate::open_file::{DecodedFile, OpenFileReader};

#[cfg(test)]
mod tests;

const SECOND_NS: u64 = 1_000_000_000;
const MINUTE_SECONDS: u64 = 60;
const DAY_SECONDS: u64 = 86_400;
const DAY_MINUTES: u64 = 1_440;

/// The points of a chart's lines, oldest first.
pub struct Points {
    lines: Vec<Line>,
    places: Vec<Place>,
    /// Each point's value of each line, point by point, in the order of `lines`.
    values: Vec<Option<f64>>,
}

/// Where a reading stands: its wall clock, and the run, part and tick that name it
/// (docs/recording-format.md, Two ticks in one wall second).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    wall_ns: u64,
    run: [u8; 16],
    part: u32,
    tick: u64,
}

impl Place {
    /// The order of readings: earliest wall second, then the run whose bits sort first, then the
    /// lowest part, then the lowest tick.
    fn order(&self) -> (u64, [u8; 16], u32, u64) {
        (self.wall_ns / SECOND_NS, self.run, self.part, self.tick)
    }
}

impl Points {
    #[must_use]
    pub fn new(lines: &[Line]) -> Self {
        Self {
            lines: lines.to_vec(),
            places: Vec::new(),
            values: Vec::new(),
        }
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.places.len()
    }

    /// The wall clock of point `index`, in nanoseconds.
    #[must_use]
    pub fn wall_ns(&self, index: usize) -> u64 {
        self.places[index].wall_ns
    }

    /// What `line` reads at point `index`, none where the points hold no such line.
    #[must_use]
    pub fn value(&self, index: usize, line: Line) -> Option<f64> {
        let position = self.lines.iter().position(|&each| each == line)?;
        self.values[index.strict_mul(self.lines.len()).strict_add(position)]
    }

    /// The whole-Mac readings the lines read.
    fn readings(&self) -> Vec<u16> {
        let mut readings: Vec<u16> = self
            .lines
            .iter()
            .flat_map(|&line| line_readings(line).iter().copied())
            .collect();
        readings.sort_unstable();
        readings.dedup();
        readings
    }

    fn clear(&mut self) {
        self.places.clear();
        self.values.clear();
    }

    /// Adds a point of each second of `file` within wall seconds `seconds`.
    fn add(&mut self, file: &DecodedFile, seconds: &Range<u64>) {
        for (tick, second) in file.tables.ticks.iter().zip(&file.seconds) {
            if !seconds.contains(&(tick.wall_ns / SECOND_NS)) {
                continue;
            }
            let readings = SecondReadings {
                tick,
                machine: &file.machine
                    [usize_from_u32(second.machine.start)..usize_from_u32(second.machine.end)],
                levels: None,
            };
            self.places.push(Place {
                wall_ns: tick.wall_ns,
                run: file.tables.run,
                part: file.tables.part,
                tick: tick.tick,
            });
            for &line in &self.lines {
                self.values.push(line_value(line, &readings));
            }
        }
    }

    /// Puts the points in the order of their places.
    fn sort(&mut self) {
        let mut order: Vec<usize> = (0..self.count()).collect();
        order.sort_by_key(|&index| self.places[index].order());
        let lines = self.lines.len();
        let places = order.iter().map(|&index| self.places[index]).collect();
        let values = order
            .iter()
            .flat_map(|&index| {
                let start = index.strict_mul(lines);
                self.values[start..start.strict_add(lines)].iter().copied()
            })
            .collect();
        self.places = places;
        self.values = values;
    }
}

/// Reads the recording's files through buffers it keeps from one read to the next.
pub struct Reader {
    listing: Listing,
    minute: MinuteFile,
    open: OpenFileReader,
    decoded: DecodedFile,
}

impl Reader {
    #[must_use]
    pub fn new() -> Self {
        Self {
            listing: Listing::new(),
            minute: MinuteFile::with_room(),
            open: OpenFileReader::new(),
            decoded: DecodedFile::new(),
        }
    }

    /// Reads into `points` each second of wall seconds `seconds` that the recording at
    /// `recording` holds, from its minute files and its open files.
    pub fn read(
        &mut self,
        recording: &Path,
        seconds: Range<u64>,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        assert!(seconds.start <= seconds.end);
        points.clear();
        let root = Directory::open(recording).map_err(|error| ReadError::of(&error))?;
        let readings = points.readings();
        // A seal renames a minute file in before it deletes its open file, so listing `open/`
        // first finds each minute in at least one of the two listings.
        let open = root
            .open_directory(&Name::text("open"))
            .map_err(|error| ReadError::of(&error))?;
        let opens = self.open_names(&open, &seconds)?;

        let mut sealed = Vec::new();
        for wall_day in days(&seconds) {
            let day = match root.open_directory(&date_name(wall_day)) {
                Ok(day) => day,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(ReadError::of(&error)),
            };
            for name in self.minute_names(&day, wall_day, &seconds)? {
                let file = day
                    .open_file(&name.name())
                    .map_err(|error| ReadError::of(&error))?;
                self.minute.reread(&file)?;
                name.minute_check(self.minute.header())?;
                self.minute
                    .decode_machine(&file, &mut self.decoded, &readings)?;
                points.add(&self.decoded, &seconds);
                sealed.push(minute_of(&self.decoded));
            }
        }

        for name in &opens {
            let file = open
                .open_file(&name.name())
                .map_err(|error| ReadError::of(&error))?;
            self.open.read(&file, &mut self.decoded);
            name.open_check(&self.decoded.tables)?;
            // A minute file replaces the open file of its minute, run and part.
            if !sealed.contains(&minute_of(&self.decoded)) {
                points.add(&self.decoded, &seconds);
            }
        }

        points.sort();
        Ok(())
    }

    /// The open files of `open` whose minute of the day falls within `seconds`.
    fn open_names(
        &mut self,
        open: &Directory,
        seconds: &Range<u64>,
    ) -> Result<Vec<FileName>, ReadError> {
        let mut names = Vec::new();
        self.listing
            .list(open, OPEN_ENTRIES_MAX, |name| {
                if let Ok(parsed @ FileName::Open { minute_of_day, .. }) = name_parse("open", name)
                {
                    if minute_of_day_within(minute_of_day, seconds) {
                        names.push(parsed);
                    }
                }
            })
            .map_err(|error| ReadError::of(&error))?;
        Ok(names)
    }

    /// The minute files of `day`, the directory of `wall_day`, whose minute falls within
    /// `seconds`.
    fn minute_names(
        &mut self,
        day: &Directory,
        wall_day: u64,
        seconds: &Range<u64>,
    ) -> Result<Vec<FileName>, ReadError> {
        let date = date_name(wall_day);
        let mut names = Vec::new();
        self.listing
            .list(day, DAY_ENTRIES_MAX, |name| {
                if let Ok(parsed @ FileName::Minute { wall_minute, .. }) =
                    name_parse(date.as_str(), name)
                {
                    if minute_within(wall_minute, seconds) {
                        names.push(parsed);
                    }
                }
            })
            .map_err(|error| ReadError::of(&error))?;
        Ok(names)
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

/// The minute, run and part of the seconds of `file`.
fn minute_of(file: &DecodedFile) -> (u64, [u8; 16], u32) {
    (file.tables.wall_minute, file.tables.run, file.tables.part)
}

/// The wall days that hold a second of `seconds`.
fn days(seconds: &Range<u64>) -> Range<u64> {
    seconds.start / DAY_SECONDS..seconds.end.div_ceil(DAY_SECONDS)
}

/// Whether wall minute `wall_minute` holds a second of `seconds`.
fn minute_within(wall_minute: u64, seconds: &Range<u64>) -> bool {
    let start = wall_minute.strict_mul(MINUTE_SECONDS);
    start < seconds.end && start.strict_add(MINUTE_SECONDS) > seconds.start
}

/// Whether a wall minute that holds a second of `seconds` is minute `minute_of_day` of its day.
fn minute_of_day_within(minute_of_day: u64, seconds: &Range<u64>) -> bool {
    let first = seconds.start / MINUTE_SECONDS;
    let minutes = seconds.end.div_ceil(MINUTE_SECONDS).strict_sub(first);
    if minutes >= DAY_MINUTES {
        return true;
    }
    let since_first = minute_of_day
        .strict_add(DAY_MINUTES)
        .strict_sub(first % DAY_MINUTES)
        % DAY_MINUTES;
    since_first < minutes
}
