//! Reads the lines a chart draws from the recording's files (docs/recording-format.md, Which file
//! a reader takes).
use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::Path;

use crate::ReadError;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::directory::{Directory, Listing};
use crate::facts::{Level, facts_decode};
use crate::lifecycle::{DAY_ENTRIES_MAX, OPEN_ENTRIES_MAX};
use crate::lines::{Line, SecondReadings, line_readings, line_value};
use crate::minute::MinuteFile;
use crate::names::{FileName, Name, date_name, name_parse};
use crate::open_file::{DecodedFile, OpenFileReader};
use crate::retention::RetentionPeriod;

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
    /// The levels the facts of the file that holds the newest point name, and that point's place.
    levels: Option<(Place, [NamedLevel; 2])>,
}

/// One performance level of the chip, as a file's facts name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedLevel {
    pub name: String,
    pub logical_cpus: u32,
}

/// Where a reading stands: its wall clock, the boot its run read in, and the run, part and tick
/// that name it (docs/recording-format.md, Two ticks in one wall second).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub wall_ns: u64,
    pub boot: u128,
    pub run: [u8; 16],
    pub part: u32,
    pub tick: u64,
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
            levels: None,
        }
    }

    #[must_use]
    pub fn count(&self) -> usize {
        self.places.len()
    }

    /// Where point `index` stands.
    #[must_use]
    pub fn place(&self, index: usize) -> &Place {
        &self.places[index]
    }

    /// What `line`, which the points hold, reads at point `index`.
    #[must_use]
    pub fn value(&self, index: usize, line: Line) -> Option<f64> {
        let Some(position) = self.lines.iter().position(|&each| each == line) else {
            unreachable!("the points hold the line");
        };
        self.values[index.strict_mul(self.lines.len()).strict_add(position)]
    }

    /// The chip's two performance levels, the fastest first, as the facts of the file that
    /// holds the newest point name them.
    #[must_use]
    pub fn levels(&self) -> Option<&[NamedLevel; 2]> {
        self.levels.as_ref().map(|(_, levels)| levels)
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
        self.levels = None;
    }

    /// The points of each second of `file`, of the lines of these points.
    fn of_file(&self, file: &DecodedFile) -> Result<Self, ReadError> {
        // Every decoded second has its tick, so the zip below leaves none out.
        assert_eq!(file.tables.ticks.len(), file.seconds.len());
        let mut points = Self::new(&self.lines);
        let named = of_file_levels(&file.tables.facts)?;
        let levels = named
            .as_ref()
            .map(|levels| levels.each_ref().map(|level| level.logical_cpus));
        let mut labels = file.tables.labels.clone();
        labels.sort_unstable_by_key(|label| label.series);
        for (tick, second) in file.tables.ticks.iter().zip(&file.seconds) {
            let machine = &file.machine
                [usize_from_u32(second.machine.start)..usize_from_u32(second.machine.end)];
            let readings = SecondReadings::new(tick, machine, levels, &labels);
            points.places.push(Place {
                wall_ns: tick.wall_ns,
                boot: file.tables.boot,
                run: file.tables.run,
                part: file.tables.part,
                tick: tick.tick,
            });
            for &line in &points.lines {
                points.values.push(line_value(line, &readings));
            }
        }
        if let (Some(named), Some(&newest)) = (named, points.places.last()) {
            points.levels = Some((newest, named));
        }
        Ok(points)
    }

    /// Adds the points of `other` within wall seconds `seconds`.
    fn extend(&mut self, other: &Self, seconds: &Range<u64>) {
        assert_eq!(other.lines, self.lines);
        let lines = self.lines.len();
        let mut newest = None;
        for (index, place) in other.places.iter().enumerate() {
            if seconds.contains(&(place.wall_ns / SECOND_NS)) {
                let start = index.strict_mul(lines);
                self.places.push(*place);
                self.values
                    .extend_from_slice(&other.values[start..start.strict_add(lines)]);
                newest = Some(*place);
            }
        }
        if let (Some(newest), Some((_, levels))) = (newest, &other.levels) {
            let newer = self
                .levels
                .as_ref()
                .is_none_or(|(held, _)| newest.order() > held.order());
            if newer {
                self.levels = Some((newest, levels.clone()));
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
    /// The files the reader has opened.
    files_read: u64,
    /// The points of each sealed minute file the last read used, which a later read takes
    /// rather than read the file again, since a sealed file never changes.
    sealed: Vec<SealedMinute>,
}

/// A sealed minute file a read used: its name, the minute, run and part of its seconds, and
/// their points.
struct SealedMinute {
    name: FileName,
    minute: Minute,
    points: Points,
}

/// The wall minute, run and part of a file's seconds, which a minute file and the open file it
/// replaces share.
type Minute = (u64, [u8; 16], u32);

impl Reader {
    #[must_use]
    pub fn new() -> Self {
        Self {
            listing: Listing::new(),
            minute: MinuteFile::with_room(),
            open: OpenFileReader::new(),
            decoded: DecodedFile::new(),
            files_read: 0,
            sealed: Vec::new(),
        }
    }

    /// The files the reader has opened since it was made.
    #[must_use]
    pub fn files_read(&self) -> u64 {
        self.files_read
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
        // A recording keeps no reading longer than its retention period, so a longer range is a
        // caller's bug, and the bound bounds the days the read lists.
        assert!(
            seconds.end.strict_sub(seconds.start) <= RetentionPeriod::SECONDS_MAX,
            "a read covers at most the longest retention period"
        );
        points.clear();
        let root = Directory::open(recording).map_err(|error| ReadError::of(&error))?;
        // A seal renames a minute file in before it deletes its open file, so reading the open
        // files before listing the days finds each minute in at least one of the two.
        let opens = self.read_opens(&root, &seconds, points)?;
        self.read_sealed(&root, &seconds, points)?;

        for (minute, file) in &opens {
            // A minute file replaces the open file of its minute, run and part.
            if !self.sealed.iter().any(|sealed| sealed.minute == *minute) {
                points.extend(file, &seconds);
            }
        }
        points.sort();
        Ok(())
    }

    /// The minute and the points of each open file whose minute falls within `seconds`, of the
    /// lines of `points`.
    fn read_opens(
        &mut self,
        root: &Directory,
        seconds: &Range<u64>,
        points: &Points,
    ) -> Result<Vec<(Minute, Points)>, ReadError> {
        let open = root
            .open_directory(&Name::text("open"))
            .map_err(|error| ReadError::of(&error))?;
        let mut opens = Vec::new();
        for name in self.read_opens_names(&open, seconds)? {
            if let Some(file) = self.read_opens_file(&open, &name, points)? {
                opens.push(file);
            }
        }
        Ok(opens)
    }

    /// The minute and the points of the open file `name` in `open`, of the lines of `points`,
    /// none where the file holds nothing.
    fn read_opens_file(
        &mut self,
        open: &Directory,
        name: &FileName,
        points: &Points,
    ) -> Result<Option<(Minute, Points)>, ReadError> {
        let file = match open.open_file(&name.name()) {
            Ok(file) => file,
            // A seal deleted the file after the listing, once it had renamed in the minute file
            // the read finds when it lists the days.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ReadError::of(&error)),
        };
        regular_check(&file)?;
        self.files_read = self.files_read.strict_add(1);
        let recovered = self.open.read(&file, &mut self.decoded);
        if let Some(kind) = recovered.unreadable {
            return Err(ReadError::Unreadable(kind));
        }
        if !recovered.header {
            // The appender has made the file and not yet written its header, and a seal takes
            // such a file to hold nothing.
            return Ok(None);
        }

        name.open_check(&self.decoded.tables)?;
        read_opens_file_sort(&mut self.decoded);
        Ok(Some((
            read_opens_file_minute(&self.decoded),
            points.of_file(&self.decoded)?,
        )))
    }

    /// Adds to `points` each second of `seconds` the minute files hold, and keeps the points of
    /// each minute file for the next read.
    fn read_sealed(
        &mut self,
        root: &Directory,
        seconds: &Range<u64>,
        points: &mut Points,
    ) -> Result<(), ReadError> {
        let readings = points.readings();
        let mut sealed = Vec::new();
        for wall_day in read_sealed_days(seconds) {
            let day = match root.open_directory(&date_name(wall_day)) {
                Ok(day) => day,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(ReadError::of(&error)),
            };
            for (name, minute) in self.read_sealed_names(&day, wall_day, seconds)? {
                let kept = self
                    .sealed
                    .iter()
                    .position(|kept| kept.name == name && kept.points.lines == points.lines);
                let file = match kept {
                    Some(index) => self.sealed.swap_remove(index).points,
                    None => self.read_sealed_minute(&day, &name, points, &readings)?,
                };
                points.extend(&file, seconds);
                sealed.push(SealedMinute {
                    name,
                    minute,
                    points: file,
                });
            }
        }
        self.sealed = sealed;
        Ok(())
    }

    /// The points of each second of the minute file `name` in `day`, of the lines of `points`.
    fn read_sealed_minute(
        &mut self,
        day: &Directory,
        name: &FileName,
        points: &Points,
        readings: &[u16],
    ) -> Result<Points, ReadError> {
        let file = day
            .open_file(&name.name())
            .map_err(|error| ReadError::of(&error))?;
        regular_check(&file)?;
        self.files_read = self.files_read.strict_add(1);
        self.minute.reread(&file)?;
        name.minute_check(self.minute.header())?;
        self.minute
            .decode_machine(&file, &mut self.decoded, readings)?;
        points.of_file(&self.decoded)
    }

    /// The open files of `open` whose minute of the day falls within `seconds`.
    fn read_opens_names(
        &mut self,
        open: &Directory,
        seconds: &Range<u64>,
    ) -> Result<Vec<FileName>, ReadError> {
        let mut names = Vec::new();
        let listed = self
            .listing
            .list(open, OPEN_ENTRIES_MAX, |name| {
                if let Ok(parsed @ FileName::Open { minute_of_day, .. }) = name_parse("open", name)
                {
                    if read_opens_names_within(minute_of_day, seconds) {
                        names.push(parsed);
                    }
                }
            })
            .map_err(|error| ReadError::of(&error))?;
        if listed.past_bound {
            // The listing stopped at its bound, so it may have left out a file of the range, and
            // a recording never holds that many entries.
            return Err(ReadError::Refused);
        }
        Ok(names)
    }

    /// The minute files of `day`, the directory of `wall_day`, whose minute falls within
    /// `seconds`.
    fn read_sealed_names(
        &mut self,
        day: &Directory,
        wall_day: u64,
        seconds: &Range<u64>,
    ) -> Result<Vec<(FileName, Minute)>, ReadError> {
        let date = date_name(wall_day);
        let mut names = Vec::new();
        let listed = self
            .listing
            .list(day, DAY_ENTRIES_MAX, |name| {
                if let Ok(
                    parsed @ FileName::Minute {
                        wall_minute,
                        run,
                        part,
                        ..
                    },
                ) = name_parse(date.as_str(), name)
                {
                    if read_sealed_names_within(wall_minute, seconds) {
                        names.push((parsed, (wall_minute, run, part)));
                    }
                }
            })
            .map_err(|error| ReadError::of(&error))?;
        if listed.past_bound {
            // The listing stopped at its bound, so it may have left out a file of the range, and
            // a recording never holds that many entries.
            return Err(ReadError::Refused);
        }
        Ok(names)
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

/// The performance levels, the fastest first, that `facts` name, none where they name none.
fn of_file_levels(facts: &[u8]) -> Result<Option<[NamedLevel; 2]>, ReadError> {
    let Some([fastest, slower]) = facts_decode(facts)?.levels else {
        return Ok(None);
    };
    Ok(Some([
        of_file_levels_level(fastest)?,
        of_file_levels_level(slower)?,
    ]))
}

/// The level `level` names, refused where its name is not UTF-8, which macOS never gives.
fn of_file_levels_level(level: Level<'_>) -> Result<NamedLevel, ReadError> {
    let name = std::str::from_utf8(level.name).map_err(|_| ReadError::Refused)?;
    Ok(NamedLevel {
        name: name.to_owned(),
        logical_cpus: level.logical_cpus,
    })
}

/// Refuses `file` unless it is a regular file, since a reader never waits on a FIFO or reads a
/// device a crafted recording names (docs/recording-format.md, Every read checks its bytes and
/// bounds).
fn regular_check(file: &File) -> Result<(), ReadError> {
    let metadata = file.metadata().map_err(|error| ReadError::of(&error))?;
    if metadata.file_type().is_file() {
        Ok(())
    } else {
        Err(ReadError::Refused)
    }
}

/// Sorts the whole-Mac values of each second of `file` by series, the order a line reads them
/// in, and keeps the first of a series a second holds twice, as a minute file's columns give
/// them. An open file holds them in the order the collector filled them.
fn read_opens_file_sort(file: &mut DecodedFile) {
    let mut kept = 0_usize;
    for second in &mut file.seconds {
        let values = usize_from_u32(second.machine.start)..usize_from_u32(second.machine.end);
        // A file's seconds hold their values in turn, so none is moved over one not yet read.
        assert!(kept <= values.start);
        // A stable sort keeps a series' values in the file's order, so the first stays first.
        file.machine[values.clone()].sort_by_key(|value| value.series);
        let start = kept;
        for index in values {
            let value = file.machine[index];
            if kept > start && file.machine[kept.strict_sub(1)].series == value.series {
                continue;
            }
            file.machine[kept] = value;
            kept = kept.strict_add(1);
        }
        second.machine = u32_from_usize(start)..u32_from_usize(kept);
    }
    file.machine.truncate(kept);
}

/// The minute, run and part of the seconds of `file`.
fn read_opens_file_minute(file: &DecodedFile) -> Minute {
    (file.tables.wall_minute, file.tables.run, file.tables.part)
}

/// The wall days that hold a second of `seconds`.
fn read_sealed_days(seconds: &Range<u64>) -> Range<u64> {
    seconds.start / DAY_SECONDS..seconds.end.div_ceil(DAY_SECONDS)
}

/// Whether wall minute `wall_minute` holds a second of `seconds`.
fn read_sealed_names_within(wall_minute: u64, seconds: &Range<u64>) -> bool {
    let start = wall_minute.strict_mul(MINUTE_SECONDS);
    start < seconds.end && start.strict_add(MINUTE_SECONDS) > seconds.start
}

/// Whether a wall minute that holds a second of `seconds` is minute `minute_of_day` of its day.
fn read_opens_names_within(minute_of_day: u64, seconds: &Range<u64>) -> bool {
    let first = seconds.start / MINUTE_SECONDS;
    let minutes = seconds.end.div_ceil(MINUTE_SECONDS).strict_sub(first);
    let since_first = minute_of_day
        .strict_add(DAY_MINUTES)
        .strict_sub(first % DAY_MINUTES)
        % DAY_MINUTES;
    since_first < minutes
}
