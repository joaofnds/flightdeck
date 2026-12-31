//! The generation a detail page belongs to. An append changes an open file in place.
//! A seal or expiry can change which files supply the same seconds.
use std::collections::BTreeMap;
use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::directory::{Directory, Listing};
use crate::level::Level;
use crate::lifecycle::{DAY_ENTRIES_MAX, OPEN_ENTRIES_MAX};
use crate::minute::MinuteFile;
use crate::names::{FileName, Name, WALL_DAY_END, date_name, name_parse};
use crate::open_file::DecodedFile;
use crate::read::{MINUTE_SECONDS, Plan, ReadWindow, day_opened, regular_file_opened};
use crate::{ReadError, Refusal};

mod journal;
pub(super) use journal::Decoder;
#[cfg(test)]
mod tests;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Parts {
    pub(super) root: (u64, u64),
    held: Option<([u8; 16], u32)>,
    window: ReadWindow,
    files: Vec<Part>,
}

#[derive(Debug, PartialEq, Eq)]
struct Part {
    name: FileName,
    /// The wall minute the name gives, an open file's the newest it can be.
    wall_minute: u64,
    version: Version,
    page: Option<journal::Page>,
}

#[derive(Debug, PartialEq, Eq)]
struct Version {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

const HOUR_SECONDS: u64 = 3_600;
const DAY_SECONDS: u64 = 86_400;
// Even a new part each second of the hour fits. Beyond this bound refuse the read
// rather than returning a prefix that looks like the whole incident.
pub(super) const PARTS_MAX: usize = 4_096;
const _: () =
    assert!(size_of::<Part>() * (PARTS_MAX + crate::bounds::EVENT_PAGES_MAX) <= 1_152 * 1_024);

/// Visit the sample counters and the actual event sequence of a stopped trial.
/// Use the incident reader's checks even after a restart sealed the sampled part.
#[cfg(feature = "fixtures")]
pub fn visit_trial(
    path: &Path,
    seconds: Range<u64>,
    mut visit: impl FnMut(super::Place, &DecodedFile, &crate::open_file::DecodedSecond),
) -> Result<(), ReadError> {
    if !super::history_trial(path) {
        return Err(ReadError::Refused);
    }
    let parts = Parts::read(path, &seconds, None)?;
    let mut reader = Decoder::new();
    let mut decoded = DecodedFile::new();
    for index in parts.recorded_order() {
        parts.decode_with(
            path,
            index,
            &mut reader,
            &mut decoded,
            MinuteFile::decode_whole,
        )?;
        for (tick, second) in decoded.tables.ticks.iter().zip(&decoded.seconds) {
            let place = super::place_of(&decoded.tables, tick);
            if seconds.contains(&place.name().wall_second)
                && super::stamp_of(decoded.tables.retention_offset_ns, tick.continuous_ns)
                    >= parts.kept_from()
            {
                visit(place, &decoded, second);
            }
        }
    }
    if !parts.held_by(&Parts::read(path, &seconds, None)?) {
        return Err(ReadError::Refused);
    }
    Ok(())
}

impl Parts {
    pub(super) fn read(
        path: &Path,
        seconds: &Range<u64>,
        held: Option<&super::ReadingName>,
    ) -> Result<Self, ReadError> {
        if seconds.is_empty()
            || seconds.end > WALL_DAY_END * DAY_SECONDS
            || seconds.end.strict_sub(seconds.start) > HOUR_SECONDS
        {
            return Err(ReadError::Refused);
        }

        let root = Directory::open(path).map_err(|error| ReadError::of(&error))?;
        let mut parts = Self {
            root: location(&root)?,
            held: held.map(|name| (name.run, name.part)),
            window: ReadWindow::saved(&root),
            files: Vec::new(),
        };
        // A change on a part boundary may follow an overflow in the previous part.
        let range = held.map_or_else(
            || seconds.start.saturating_sub(1)..seconds.end,
            // Across sleep or a clock correction, the preceding tick can be in a
            // different minute. Still select only the named part and its predecessor.
            |name| {
                name.wall_second.saturating_sub(HOUR_SECONDS)
                    ..name
                        .wall_second
                        .strict_add(HOUR_SECONDS)
                        .min(WALL_DAY_END * DAY_SECONDS)
            },
        );
        let plan = Plan::new(&range, Level::Second, parts.window.kept_from);
        let mut listing = Listing::new();
        let open = root
            .open_real_directory(&Name::text("open"))
            .map_err(|error| ReadError::of(&error))?;
        parts.read_directory(&mut listing, &open, "open", OPEN_ENTRIES_MAX, &plan)?;
        for day in plan.days() {
            if let Some(directory) = day_opened(&root, day)? {
                parts.read_directory(
                    &mut listing,
                    &directory,
                    date_name(day).as_str(),
                    DAY_ENTRIES_MAX,
                    &plan,
                )?;
            }
        }

        parts.read_one_copy()?;
        parts.read_overflow(&root, &mut listing)?;
        #[cfg(feature = "fixtures")]
        if path.ends_with("files") || super::history_trial(path) {
            parts.read_journal(&root, &mut listing, &plan)?;
        }
        Ok(parts)
    }

    /// Puts the parts in order and leaves one copy of each. A run advances its part even when the
    /// wall clock goes back. A seal leaves a part in both listings while it verifies the minute,
    /// which then supplies every page, since it stays once the seal ends. Any other two copies
    /// cannot safely supply one incident.
    fn read_one_copy(&mut self) -> Result<(), ReadError> {
        self.files
            .sort_unstable_by_key(|part| (identity(&part.name), part.is_open()));
        self.files.dedup_by(|part, before| {
            identity(&part.name) == identity(&before.name) && part.is_open() && !before.is_open()
        });

        let mut pairs = self.files.windows(2);
        if pairs.any(|pair| identity(&pair[0].name) == identity(&pair[1].name)) {
            return Err(ReadError::Refused);
        }
        Ok(())
    }

    pub(super) fn len(&self) -> usize {
        self.files.len()
    }

    /// The parts as they were recorded, each run's after those of the runs before it. Runs have
    /// no number, so the earliest minute of its parts places each.
    pub(super) fn recorded_order(&self) -> Vec<usize> {
        let mut runs = BTreeMap::new();
        for part in &self.files {
            let earliest = runs
                .entry(identity(&part.name).0)
                .or_insert(part.wall_minute);
            *earliest = part.wall_minute.min(*earliest);
        }
        let mut indexes: Vec<_> = (0..self.files.len()).collect();
        // The parts of a run stand in order already, which a stable sort keeps.
        indexes.sort_by_key(|&index| {
            let (run, _) = identity(&self.files[index].name);
            (runs[&run], run)
        });
        indexes
    }

    pub(super) fn is_sample_part(&self, index: usize) -> bool {
        self.files[index].page.is_none()
    }

    /// Whether the recording listed as `now` still holds every byte of these parts, so what was
    /// read of them stands. The collector may have appended to the open ones since.
    pub(super) fn held_by(&self, now: &Self) -> bool {
        self.root == now.root
            && self.window == now.window
            && self.held == now.held
            && self.files.len() == now.files.len()
            && self
                .files
                .iter()
                .zip(&now.files)
                .all(|(part, now)| part.held_by(now))
    }

    pub(super) fn is_predecessor(&self, index: usize) -> bool {
        // Earlier journal pages establish event continuity. Unlike the
        // optional preceding sample, they must decode even for a hold.
        if !self.is_sample_part(index) {
            return false;
        }
        self.held
            .is_some_and(|(_, part)| identity(&self.files[index].name).1 < part)
    }

    pub(super) fn kept_from(&self) -> u64 {
        self.window.kept_from
    }

    pub(super) fn checked_file(&self, path: &Path, index: usize) -> Result<File, ReadError> {
        let part = self.files.get(index).ok_or(Refusal)?;
        let root = Directory::open(path).map_err(|error| ReadError::of(&error))?;
        if location(&root)? != self.root || ReadWindow::saved(&root) != self.window {
            return Err(ReadError::Refused);
        }

        if let Some(page) = part.page {
            let file = page.open(&root, part.name)?;
            part.version.check(&file)?;
            return Ok(file);
        }

        let directory = match part.name {
            FileName::Open { .. } => Name::text("open"),
            FileName::Minute { wall_minute, .. } => {
                date_name(wall_minute / (DAY_SECONDS / MINUTE_SECONDS)) // floors to the day
            }
            _ => unreachable!("only open and minute files hold process rows"),
        };
        let directory = root
            .open_real_directory(&directory)
            .map_err(|error| ReadError::of(&error))?;
        let file = regular_file_opened(&directory, &part.name)?;
        part.check(&file)?;
        Ok(file)
    }

    pub(super) fn decode(
        &self,
        path: &Path,
        index: usize,
        reader: &mut Decoder,
        decoded: &mut DecodedFile,
    ) -> Result<(), ReadError> {
        self.decode_with(path, index, reader, decoded, MinuteFile::decode_processes)
    }

    fn decode_with(
        &self,
        path: &Path,
        index: usize,
        reader: &mut Decoder,
        decoded: &mut DecodedFile,
        sealed: impl FnOnce(&mut MinuteFile, &File, &mut DecodedFile) -> Result<(), ReadError>,
    ) -> Result<(), ReadError> {
        let file = self.checked_file(path, index)?;
        let part = &self.files[index];
        if part.is_open() {
            // The seconds the collector appends from here on are not of the generation listed.
            let recovered = match part {
                Part { page: Some(_), .. } => reader.open.read_journal(&file, decoded),
                _ => reader.open.read_first(&file, part.version.bytes, decoded),
            };
            if let Some(kind) = recovered.unreadable {
                return Err(ReadError::Unreadable(kind));
            }

            if !recovered.header
                || recovered.stopped_early
                || recovered.whole_length != part.version.bytes
            {
                return Err(ReadError::Refused);
            }

            if let Some(page) = part.page {
                page.check(decoded)?;
            }
            part.name.open_check(&decoded.tables)?;
            decoded.tables.retention_offset_ns = self.window.open_offset_ns(&decoded.tables);
        } else {
            let mut minute = MinuteFile::read(&file)?;
            part.name.minute_check(minute.header())?;
            sealed(&mut minute, &file, decoded)?;
            crate::read::sealed_clock(decoded, minute.header().stamp)?;
        }

        reader.check(part, self.files.get(index.strict_add(1)), decoded)?;
        part.check(&file)
    }

    fn read_directory(
        &mut self,
        listing: &mut Listing,
        directory: &Directory,
        name: &str,
        bound: usize,
        plan: &Plan,
    ) -> Result<(), ReadError> {
        let seconds = plan.seconds();
        let first = seconds.start / MINUTE_SECONDS; // floors to the containing minute
        let minutes = first..seconds.end.div_ceil(MINUTE_SECONDS);
        let mut names = Vec::new();
        let listed = listing
            .list(directory, bound, |entry| {
                let Ok(file) = name_parse(name, entry) else {
                    return;
                };

                let selected = match file {
                    FileName::Open { minute_of_day, .. } => plan.takes_open(minute_of_day),
                    FileName::Minute {
                        wall_minute, stamp, ..
                    } => minutes.contains(&wall_minute) && stamp >= self.window.kept_from,
                    FileName::Day { .. } | FileName::Hour { .. } => false,
                };
                if selected
                    && self.held.is_none_or(|(run, part)| {
                        let (candidate, number) = identity(&file);
                        run == candidate && (part == number || part.checked_sub(1) == Some(number))
                    })
                    && names.len() <= PARTS_MAX
                {
                    names.push(file);
                }
            })
            .map_err(|error| ReadError::of(&error))?;
        if listed.past_bound || self.files.len().strict_add(names.len()) > PARTS_MAX {
            return Err(ReadError::Refused);
        }

        for name in names {
            let file = regular_file_opened(directory, &name)?;
            let wall_minute = match name {
                FileName::Open { minute_of_day, .. } => plan.open_minute(minute_of_day),
                FileName::Minute { wall_minute, .. } => wall_minute,
                _ => unreachable!("only open and minute files hold process rows"),
            };
            self.files.push(Part {
                name,
                wall_minute,
                version: Version::read(&file)?,
                page: None,
            });
        }

        Ok(())
    }
}

fn identity(name: &FileName) -> ([u8; 16], u32) {
    match *name {
        FileName::Open { run, part, .. } | FileName::Minute { run, part, .. } => (run, part),
        _ => unreachable!("only open and minute files hold process rows"),
    }
}

fn location(root: &Directory) -> Result<(u64, u64), ReadError> {
    let metadata = root
        .file()
        .metadata()
        .map_err(|error| ReadError::of(&error))?;
    Ok((metadata.dev(), metadata.ino()))
}

impl Part {
    const fn is_open(&self) -> bool {
        matches!(self.name, FileName::Open { .. })
    }

    fn check(&self, file: &File) -> Result<(), ReadError> {
        if self.starts(&Version::read(file)?) {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    fn held_by(&self, now: &Self) -> bool {
        if self.page != now.page {
            return false;
        }
        self.name == now.name && self.starts(&now.version)
    }

    /// Whether the file `now` found under this part's name starts with the bytes listed: the same
    /// file, unchanged, or an open one the collector has only appended to since.
    fn starts(&self, now: &Version) -> bool {
        if self.version == *now {
            return true;
        }
        if self.page.is_some() {
            return false;
        }
        self.is_open()
            && self.version.device == now.device
            && self.version.inode == now.inode
            && self.version.bytes < now.bytes
    }
}

impl Version {
    fn check(&self, file: &File) -> Result<(), ReadError> {
        if Self::read(file)? == *self {
            Ok(())
        } else {
            Err(ReadError::Refused)
        }
    }

    fn read(file: &File) -> Result<Self, ReadError> {
        let metadata = file.metadata().map_err(|error| ReadError::of(&error))?;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            bytes: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}
