//! The retention clock and period (docs/recording-format.md, Retention): a clock of elapsed time
//! that follows the continuous clock within a boot and the wall clock only across a reboot, saved
//! at each seal, and the period the app writes, which the process reads at each seal.
use std::io;

use crate::crc::crc32c;
use crate::directory::Directory;
use crate::names::Name;
use crate::read_at::ReadAt;

#[cfg(test)]
mod tests;

pub(crate) const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;
const CLOCK_MAGIC: [u8; 8] = *b"FDCLOCK2";
/// The clock file: its magic, value, boot, continuous and wall clocks, and the CRC32C of what
/// comes before it.
const CLOCK_BYTES: usize = 52;
const CLOCK_CRC_AT: usize = 48;
const PERIOD_DIGITS_MAX: usize = 20;
/// The largest stamp, in seconds, whose place in nanoseconds a clock's offset, an `i64`, holds:
/// the year 2262. It floors.
pub const STAMP_MAX: u64 = i64::MAX.unsigned_abs() / NANOSECONDS_PER_SECOND;

/// What the Mac's clocks read at one moment: the boot, as the 128 bits of its session UUID,
/// which a step of the wall clock leaves as it is, and the continuous and wall clocks in
/// nanoseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockReading {
    pub boot: u128,
    pub continuous_ns: u64,
    pub wall_ns: u64,
}

/// The retention clock: elapsed time that only moves forward, and the moment it last moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    progress_ns: u64,
    at: ClockReading,
}

impl Clock {
    /// A clock that starts at the wall clock, as a recording's first does.
    #[must_use]
    pub fn started_at(now: &ClockReading) -> Self {
        Self {
            progress_ns: now.wall_ns,
            at: *now,
        }
    }

    /// The clock at `now`: the continuous time since it last moved within a boot, and the wall
    /// time across a reboot, none where the wall clock went back.
    #[must_use]
    pub fn advanced_to(&self, now: &ClockReading) -> Self {
        let elapsed_ns = if now.boot == self.at.boot {
            now.continuous_ns.saturating_sub(self.at.continuous_ns)
        } else {
            now.wall_ns.saturating_sub(self.at.wall_ns)
        };
        Self {
            progress_ns: self.progress_ns.saturating_add(elapsed_ns),
            at: *now,
        }
    }

    /// The clock `root` saved, advanced to `now`. A clock that is gone or whose bytes do not
    /// read as one is lost. A clock file that fails to open or read is an error, after which
    /// the caller takes the lost clock too.
    pub fn read(root: &Directory, now: &ClockReading, newest_stamp: u64) -> io::Result<Self> {
        Ok(Self::resume(root, now, newest_stamp)?.0)
    }

    /// Keep the boot that last published the clock, before advancing to this one.
    pub(crate) fn resume(
        root: &Directory,
        now: &ClockReading,
        newest_stamp: u64,
    ) -> io::Result<(Self, Option<u128>)> {
        Ok(match Self::saved(root)? {
            Some(saved) => (saved.advanced_to(now), Some(saved.boot())),
            None => (Self::lost(now, newest_stamp), None),
        })
    }

    /// The clock `root` saved, none where it is gone or its bytes do not read as one. A clock
    /// file that fails to open or read is an error.
    pub fn saved(root: &Directory) -> io::Result<Option<Self>> {
        let mut bytes = [0_u8; CLOCK_BYTES + 1];
        let length = match bounded_read(root, &Name::text("clock"), &mut bytes) {
            Ok(length) => length,
            // A file longer than a clock is damage, as a wrong magic is.
            Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
            Err(error) => return Err(error),
        };
        let whole = length == Some(CLOCK_BYTES)
            && bytes[..8] == CLOCK_MAGIC
            && crc32c(&bytes[..CLOCK_CRC_AT]).to_le_bytes() == bytes[CLOCK_CRC_AT..CLOCK_BYTES];
        if !whole {
            return Ok(None);
        }
        Ok(Some(Self {
            progress_ns: word(&bytes, 8),
            at: ClockReading {
                boot: crate::open_file::boot_of(&bytes[16..32]),
                continuous_ns: word(&bytes, 32),
                wall_ns: word(&bytes, 40),
            },
        }))
    }

    /// The clock where the saved one is lost: the wall clock, and no lower than `newest_stamp`,
    /// the largest stamp in the newest day directory's names, so a lost clock cannot make a
    /// file look young.
    #[must_use]
    pub fn lost(now: &ClockReading, newest_stamp: u64) -> Self {
        Self {
            progress_ns: now
                .wall_ns
                .max(newest_stamp.saturating_mul(NANOSECONDS_PER_SECOND)),
            at: *now,
        }
    }

    /// Saves the clock to `root`. Losing the write loses nothing, since the next read advances
    /// the older value to the same place.
    pub fn write(&self, root: &Directory) -> io::Result<()> {
        let mut bytes = [0_u8; CLOCK_BYTES];
        bytes[..8].copy_from_slice(&CLOCK_MAGIC);
        bytes[16..32].copy_from_slice(&self.at.boot.to_be_bytes());
        for (offset, value) in [
            (8_usize, self.progress_ns),
            (32, self.at.continuous_ns),
            (40, self.at.wall_ns),
        ] {
            bytes[offset..offset.strict_add(8)].copy_from_slice(&value.to_be_bytes());
        }
        let crc = crc32c(&bytes[..CLOCK_CRC_AT]);
        bytes[CLOCK_CRC_AT..].copy_from_slice(&crc.to_le_bytes());
        replace(root, &Name::text("clock"), &bytes)
    }

    /// The clock, raised to `stamp` where it is behind it, so a file it stamps is never older
    /// than a second a run placed at `stamp`, which is within `STAMP_MAX`.
    #[must_use]
    pub fn raised_to(&self, stamp: u64) -> Self {
        assert!(stamp <= STAMP_MAX);
        Self {
            progress_ns: self
                .progress_ns
                .max(stamp.strict_mul(NANOSECONDS_PER_SECOND)),
            at: self.at,
        }
    }

    #[must_use]
    pub fn progress_ns(&self) -> u64 {
        self.progress_ns
    }

    /// The clock's value less the continuous clock it was read at: what a run adds to a second's
    /// continuous clock to place it on this clock.
    #[must_use]
    pub fn offset_ns(&self) -> i64 {
        let progress = i128::from(self.progress_ns);
        let continuous = i128::from(self.at.continuous_ns);
        // Each is below 2^64, so the difference is within an i64 for any clock of this era, and
        // a value past it is clamped rather than wrapped.
        let offset = progress.strict_sub(continuous);
        i64::try_from(offset).unwrap_or(if offset < 0 { i64::MIN } else { i64::MAX })
    }

    pub(crate) fn boot(&self) -> u128 {
        self.at.boot
    }

    /// A delayed repair can raise the clock after an open part recorded its offset.
    /// Only continuous readings from this boot can use the correction.
    pub(crate) fn open_offset_ns(&self, boot: u128, recorded: i64) -> i64 {
        if self.boot() == boot {
            recorded.max(self.offset_ns())
        } else {
            recorded
        }
    }

    /// The stamp of a file whose newest second is now: the clock in whole seconds.
    #[must_use]
    pub fn stamp(&self) -> u64 {
        self.progress_ns / NANOSECONDS_PER_SECOND
    }

    /// Whether a file stamped `stamp` has outlived `period`.
    #[must_use]
    pub fn expired(&self, stamp: u64, period: RetentionPeriod) -> bool {
        stamp < self.kept_from(period)
    }

    /// The oldest stamp `period` keeps.
    #[must_use]
    pub fn kept_from(&self, period: RetentionPeriod) -> u64 {
        self.stamp().saturating_sub(period.seconds)
    }
}

/// The place of a second on the retention clock, in whole seconds: its run's offset plus its
/// continuous clock.
#[must_use]
pub fn stamp_of(offset_ns: i64, continuous_ns: u64) -> u64 {
    let place = i128::from(offset_ns).strict_add(i128::from(continuous_ns));
    let place = u64::try_from(place.max(0)).unwrap_or(u64::MAX);
    place / NANOSECONDS_PER_SECOND
}

/// A prior boot's last tick is dated at recovery. Preserve subsecond precision
/// when its original offset already puts it in the stamped second.
pub(crate) fn sealed_offset_ns(
    recorded: i64,
    last_continuous_ns: u64,
    stamp: u64,
) -> Result<i64, crate::Refusal> {
    let newest = i128::from(stamp).strict_mul(i128::from(NANOSECONDS_PER_SECOND));
    let offset = newest.strict_sub(i128::from(last_continuous_ns));
    if stamp_of(recorded, last_continuous_ns) == stamp {
        return Ok(recorded);
    }
    i64::try_from(offset).map_err(|_| crate::Refusal)
}

/// How long the recording keeps each reading, in seconds, from a minute to ten years.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetentionPeriod {
    seconds: u64,
}

impl RetentionPeriod {
    pub const DEFAULT: Self = Self { seconds: 86_400 };
    const SECONDS_MIN: u64 = 60;
    /// The longest period, which bounds the range a read covers.
    pub const SECONDS_MAX: u64 = 10 * 366 * 86_400;

    #[must_use]
    pub fn from_seconds(seconds: u64) -> Option<Self> {
        (Self::SECONDS_MIN..=Self::SECONDS_MAX)
            .contains(&seconds)
            .then_some(Self { seconds })
    }

    #[must_use]
    pub const fn seconds(self) -> u64 {
        self.seconds
    }

    /// The period `root` holds, a day where it holds none. A period that does not read is
    /// `InvalidData`, which says nothing of how long the user meant, so a caller keeps every file
    /// rather than take a default period.
    pub fn read(root: &Directory) -> io::Result<Self> {
        Ok(Self::saved(root)?.unwrap_or(Self::DEFAULT))
    }

    /// The period saved to `root`, none where none was saved, `InvalidData` where it does not
    /// read, as `read` says.
    pub fn saved(root: &Directory) -> io::Result<Option<Self>> {
        let mut text = [0_u8; PERIOD_DIGITS_MAX + 2];
        let Some(length) = bounded_read(root, &Name::text("period"), &mut text)? else {
            return Ok(None);
        };
        std::str::from_utf8(text[..length].trim_ascii_end())
            .ok()
            .and_then(|digits| digits.parse().ok())
            .and_then(Self::from_seconds)
            .map(Some)
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    /// Saves the period to `root`, as the app does.
    pub fn write(self, root: &Directory) -> io::Result<()> {
        let digits = Name::decimal(self.seconds);
        replace(root, &Name::text("period"), digits.as_str().as_bytes())
    }
}

/// Reads the file `name` of `root` into `bytes`, giving its length, or `None` where it is gone.
/// A file longer than `bytes` less one, or one that is not a regular file, such as a directory or
/// a link a crafted recording puts in its place, is `InvalidData`.
fn bounded_read(root: &Directory, name: &Name, bytes: &mut [u8]) -> io::Result<Option<usize>> {
    let file = match root.open_regular(name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut length = 0_usize;
    for _read in 0..bytes.len() {
        let count = ReadAt::read_at(
            &file,
            &mut bytes[length..],
            crate::convert::u64_from_usize(length),
        )?;
        if count == 0 {
            break;
        }
        length = length.strict_add(count);
        if length == bytes.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(Some(length))
}

/// Writes `bytes` under a temporary name and renames it over `name`, so a reader finds the old
/// file or the new one.
fn replace(root: &Directory, name: &Name, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let temporary = name.temporary();
    match root.remove(&temporary) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = root.create_file(&temporary)?;
    file.write_all(bytes)?;
    drop(file);
    root.rename(&temporary, root, name)
}

fn word(bytes: &[u8], offset: usize) -> u64 {
    let mut word = [0_u8; 8];
    word.copy_from_slice(&bytes[offset..offset.strict_add(8)]);
    u64::from_be_bytes(word)
}
