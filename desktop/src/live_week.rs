//! What the whole Mac and its Apps read in each minute of the last week. What keeps coming back is
//! counted in these minutes whatever range the graphs show, so a stretch of time holds as much of
//! it over a day as over a week.
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use num_traits::ToPrimitive;
use recording_files::ReadError;
use recording_files::apps::KeyKind;
use recording_files::level::Level;
use recording_files::lines::Line;
use recording_files::read::{OwnerLine, Points, Reader};

use crate::charts::facts::{LineStretch, seconds_f32};
use crate::live_graph_readings::processor_units;
use crate::live_happened::{AppReads, Line as Told, LinesOf};
use crate::live_projection::files_projection::cpu_count;
use crate::live_projection::{AppKeyed, app_known, app_name, measure_index};

pub(crate) const MINUTE: u64 = 60;
pub(crate) const HOUR: u64 = 60 * MINUTE;
pub(crate) const DAY: u64 = 24 * HOUR;
const HOUR_MINUTES: usize = 60;
/// How far back the minutes reach: seven days, the hour the clock may have been put back in them,
/// and time enough before them that what began then is whole.
pub(crate) const KEPT_SECONDS: u64 = 7 * DAY + 4 * HOUR;
/// The most hours one read takes, whose Apps fit in what a read may hold many times over.
const READ_HOURS_MAX: u64 = 3;
/// How long after a minute its last readings are there.
const LATE_SECONDS: u64 = 3;
/// How far past an hour the recording has to be before the hour is read for the last time.
const SETTLED_SECONDS: u64 = 2 * MINUTE;

const GIBIBYTE: f64 = 1_073_741_824.0;
const MEGABYTE: f64 = 1e6;
/// What a minute has to read of an App for the App to be kept in its hour, which leaves out those
/// that never come near what did most.
const PERCENT_MIN: f32 = 0.5;
const DISK_MEGABYTES_MIN: f32 = 1.0;
const NETWORK_MEGABYTES_MIN: f32 = 0.1;
const GIGABYTES_MIN: f32 = 0.125;

/// A reading of each minute of an hour, none for one nobody read.
type Minutes = [Option<f32>; HOUR_MINUTES];

/// What an App read in each minute of an hour, zero where it did not run or was not read.
#[derive(Clone, Debug, PartialEq)]
struct AppMinutes {
    app: AppKeyed,
    read: [f32; HOUR_MINUTES],
}

/// What the Apps did of one kind, in the units of the graph of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Did {
    /// In percent of the whole processor.
    Processor,
    /// In megabytes a second.
    Disk,
    Network,
    /// In gigabytes held.
    Memory,
}

impl Did {
    const ALL: [Self; 4] = [Self::Processor, Self::Disk, Self::Network, Self::Memory];

    /// What the recording calls it.
    const fn measure(self) -> &'static str {
        match self {
            Self::Processor => "cpu_ns",
            Self::Disk => "disk_bytes",
            Self::Network => "network_bytes",
            Self::Memory => "footprint_bytes",
        }
    }

    /// What one of its unit is in the recording of a Mac with `cores` cores, none for a part of
    /// the processor where nobody counted them.
    fn unit(self, cores: Option<u64>) -> Option<f64> {
        match self {
            Self::Processor => {
                let units = processor_units(cores)?;
                Some(f64::from(units.divisor))
            }
            Self::Disk | Self::Network => Some(MEGABYTE),
            Self::Memory => Some(GIBIBYTE),
        }
    }

    /// The least kept of an App.
    const fn least(self) -> f32 {
        match self {
            Self::Processor => PERCENT_MIN,
            Self::Disk => DISK_MEGABYTES_MIN,
            Self::Network => NETWORK_MEGABYTES_MIN,
            Self::Memory => GIGABYTES_MIN,
        }
    }
}

/// One hour, every reading in the unit its graph gives it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hour {
    /// Whether it was read after its last minute, so it never changes.
    settled: bool,
    /// How many seconds of each minute the recording holds.
    recorded: [u64; HOUR_MINUTES],
    /// In percent of the whole processor.
    pub(crate) processor: Minutes,
    /// In percent.
    pub(crate) graphics: Minutes,
    pub(crate) memory: Minutes,
    pub(crate) memory_all: Minutes,
    pub(crate) disk: Minutes,
    /// What was received and sent together, and each apart.
    pub(crate) network: Minutes,
    pub(crate) received: Minutes,
    pub(crate) sent: Minutes,
    pub(crate) fans: Minutes,
    pub(crate) heat: Minutes,
    /// The worst verdict of macOS in each minute.
    pub(crate) memory_pressure: Minutes,
    pub(crate) heat_pressure: Minutes,
    /// What all Apps hold together, which can pass what the Mac has.
    pub(crate) memory_held: Minutes,
    /// How many cores the processor has.
    pub(crate) cores: Minutes,
    /// The highest second of each minute.
    memory_highest: Minutes,
    fans_highest: Minutes,
    heat_highest: Minutes,
    processor_apps: Vec<AppMinutes>,
    disk_apps: Vec<AppMinutes>,
    network_apps: Vec<AppMinutes>,
    memory_apps: Vec<AppMinutes>,
}

impl Hour {
    const fn empty(settled: bool) -> Self {
        Self {
            settled,
            recorded: [0; HOUR_MINUTES],
            processor: [None; HOUR_MINUTES],
            graphics: [None; HOUR_MINUTES],
            memory: [None; HOUR_MINUTES],
            memory_all: [None; HOUR_MINUTES],
            disk: [None; HOUR_MINUTES],
            network: [None; HOUR_MINUTES],
            received: [None; HOUR_MINUTES],
            sent: [None; HOUR_MINUTES],
            fans: [None; HOUR_MINUTES],
            heat: [None; HOUR_MINUTES],
            memory_pressure: [None; HOUR_MINUTES],
            heat_pressure: [None; HOUR_MINUTES],
            memory_held: [None; HOUR_MINUTES],
            cores: [None; HOUR_MINUTES],
            memory_highest: [None; HOUR_MINUTES],
            fans_highest: [None; HOUR_MINUTES],
            heat_highest: [None; HOUR_MINUTES],
            processor_apps: Vec::new(),
            disk_apps: Vec::new(),
            network_apps: Vec::new(),
            memory_apps: Vec::new(),
        }
    }

    /// Each reading of the whole Mac, with what one of its unit is in the recording.
    fn whole(&mut self) -> [(Line, f64, &mut Minutes); 11] {
        [
            (Line::CpuBusy, 1.0, &mut self.processor),
            (Line::GpuActive, 1.0, &mut self.graphics),
            (Line::MemoryUsed, GIBIBYTE, &mut self.memory),
            (Line::MemoryTotal, GIBIBYTE, &mut self.memory_all),
            (Line::DiskReadWritten, MEGABYTE, &mut self.disk),
            (Line::NetworkReceivedSent, MEGABYTE, &mut self.network),
            (Line::NetworkReceived, MEGABYTE, &mut self.received),
            (Line::NetworkSent, MEGABYTE, &mut self.sent),
            (Line::FanMean, 1.0, &mut self.fans),
            (Line::CpuCelsius, 1.0, &mut self.heat),
            (Line::LogicalCpus, 1.0, &mut self.cores),
        ]
    }

    /// The highest seconds in the same way, of the readings What happened says the height of and of
    /// the verdicts of macOS, whose mean is none.
    fn whole_highest(&mut self) -> [(Line, f64, &mut Minutes); 5] {
        [
            (Line::MemoryUsed, GIBIBYTE, &mut self.memory_highest),
            (Line::FanMean, 1.0, &mut self.fans_highest),
            (Line::CpuCelsius, 1.0, &mut self.heat_highest),
            (Line::MemoryPressure, 1.0, &mut self.memory_pressure),
            (Line::ThermalPressure, 1.0, &mut self.heat_pressure),
        ]
    }

    fn apps(&self, did: Did) -> &[AppMinutes] {
        match did {
            Did::Processor => &self.processor_apps,
            Did::Disk => &self.disk_apps,
            Did::Network => &self.network_apps,
            Did::Memory => &self.memory_apps,
        }
    }
}

/// The hours read so far, by the wall second each starts at. A copy shares them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Week {
    hours: BTreeMap<u64, Arc<Hour>>,
    /// The wall seconds of the whole minutes the last read was for.
    seconds: Range<u64>,
}

impl Week {
    /// The seconds of whole minutes a week that ends at the reading of `newest` holds, of a
    /// recording that holds none before `oldest`. Where the recording lets go of a second as it
    /// takes one in, both ends move once a minute and in the same second, since each move is a
    /// read of the last hour.
    pub(crate) fn seconds_of(oldest: u64, newest: u64) -> Range<u64> {
        let minute = |second: u64| second.saturating_sub(LATE_SECONDS) / MINUTE * MINUTE; // floors
        let end = minute(newest + 1);
        let oldest = minute(oldest) + MINUTE;
        let first = end.saturating_sub(KEPT_SECONDS).max(oldest).min(end);
        first..end
    }

    pub(crate) fn seconds(&self) -> &Range<u64> {
        &self.seconds
    }

    /// Whether every hour from `first` on is read.
    pub(crate) fn reaches(&self, first: u64) -> bool {
        let first = first.max(self.seconds.start);
        self.seconds.end > 0 && hours_of(&(first..self.seconds.end)).all(|hour| self.holds(hour))
    }

    fn holds(&self, hour: u64) -> bool {
        self.hours.contains_key(&hour)
    }

    /// Reads what the recording at `recording` holds of the hours of `seconds` from `first` on
    /// that may have changed since they were read, and lets go of those before `seconds`.
    pub(crate) fn read(
        &mut self,
        (reader, recording): (&mut Reader, &Path),
        seconds: Range<u64>,
        first: u64,
    ) -> Result<(), ReadError> {
        let kept = hours_of(&seconds).next().unwrap_or(seconds.start);
        self.hours = self.hours.split_off(&kept);
        let wanted = hours_of(&(first.clamp(seconds.start, seconds.end)..seconds.end));
        let wanted = wanted.filter(|hour| !self.hours.get(hour).is_some_and(|hour| hour.settled));
        let wanted: Vec<u64> = wanted.collect();
        for hours in runs(&wanted) {
            let read = hours_read((reader, recording), &hours, seconds.end)?;
            self.hours.extend(read);
        }
        self.seconds = seconds;
        Ok(())
    }

    /// The recorded minutes the week holds, each with its hour and its place in it.
    fn minutes(&self) -> impl Iterator<Item = (u64, &Hour, usize)> {
        self.minutes_in(&self.seconds)
    }

    fn minutes_in(&self, seconds: &Range<u64>) -> impl Iterator<Item = (u64, &Hour, usize)> {
        let first = hours_of(seconds).next().unwrap_or(seconds.start);
        let hours = self.hours.range(first..seconds.end.max(first));
        let seconds = seconds.clone();
        hours.flat_map(move |(start, hour)| {
            let minutes = minutes_read((*start, &**hour), seconds.clone());
            minutes.map(|(at, place)| (at, &**hour, place))
        })
    }

    /// The stretches somebody recorded, the oldest first.
    pub(crate) fn recorded(&self) -> Vec<Range<u64>> {
        let mut recorded: Vec<Range<u64>> = Vec::new();
        for (at, _, _) in self.minutes() {
            match recorded.last_mut() {
                Some(last) if last.end == at => last.end += MINUTE,
                _ => recorded.push(at..at + MINUTE),
            }
        }
        recorded
    }

    /// What `read` gives of each hour, minute by minute.
    pub(crate) fn line(&self, read: impl Fn(&Hour) -> &Minutes) -> Vec<LineStretch> {
        let minutes = self.minutes().filter_map(|(at, hour, place)| {
            Some(LineStretch {
                seconds: at..at + MINUTE,
                recorded: hour.recorded[place],
                value: read(hour)[place]?,
            })
        });
        minutes.collect()
    }

    /// The same of a verdict of macOS, the highest of whose minute counts for all of it, however
    /// little of that the recording holds.
    pub(crate) fn line_of_states(&self, read: impl Fn(&Hour) -> &Minutes) -> Vec<LineStretch> {
        let minutes = self.line(read).into_iter();
        let whole = minutes.map(|read| LineStretch::whole(read.seconds, read.value));
        whole.collect()
    }

    /// The newest of what `read` gives, none where nobody read it.
    pub(crate) fn newest(&self, read: impl Fn(&Hour) -> &Minutes) -> Option<f32> {
        let mut hours = self.hours.values().rev();
        hours.find_map(|hour| read(hour).iter().rev().copied().flatten().next())
    }

    /// How much each App did over what the recording holds of the minutes of `seconds` on average,
    /// the one that did most first.
    pub(crate) fn did(&self, did: Did, seconds: &Range<u64>) -> Vec<(AppKeyed, f32)> {
        let mut recorded = 0;
        let mut sums: BTreeMap<&AppKeyed, f32> = BTreeMap::new();
        for (_, hour, place) in self.minutes_in(seconds) {
            let seconds = hour.recorded[place];
            recorded += seconds;
            for app in hour.apps(did) {
                *sums.entry(&app.app).or_default() += app.read[place] * seconds_f32(seconds);
            }
        }
        let sums = sums.into_iter().filter(|(_, sum)| *sum > 0.0);
        let means = sums.map(|(app, sum)| (app.clone(), sum / seconds_f32(recorded)));
        let mut means: Vec<_> = means.collect();
        means.sort_by(|(_, left), (_, right)| right.total_cmp(left));
        means
    }

    /// Each App of which a minute reads at least `reaching`, with all its minutes, those in which
    /// it did nothing too.
    pub(crate) fn each_app(
        &self,
        did: Did,
        reaching: f32,
        mut tell: impl FnMut(&AppKeyed, &[LineStretch]),
    ) {
        let mut reached = BTreeSet::new();
        for hour in self.hours.values() {
            let apps = hour.apps(did).iter();
            let apps = apps.filter(|app| app.read.iter().any(|read| *read >= reaching));
            reached.extend(apps.map(|app| &app.app));
        }
        for app in reached {
            let mut reads = Vec::new();
            for (start, hour) in &self.hours {
                let mut apps = hour.apps(did).iter();
                let own = apps.find(|other| other.app == *app);
                let minutes = minutes_read((*start, hour), self.seconds.clone());
                reads.extend(minutes.map(|(at, place)| LineStretch {
                    seconds: at..at + MINUTE,
                    recorded: hour.recorded[place],
                    value: own.map_or(0.0, |own| own.read[place]),
                }));
            }
            tell(app, &reads);
        }
    }

    /// The lines What happened looks through.
    pub(crate) fn lines(&self) -> LinesOf<WeekApps<'_>> {
        let line = |read: fn(&Hour) -> &Minutes| Told {
            name: String::new(),
            reads: self.line(read),
            highs: Vec::new(),
        };
        let states = |read: fn(&Hour) -> &Minutes| Told {
            reads: self.line_of_states(read),
            ..Told::default()
        };
        // Which second of its minute was the highest goes unsaid, so each stands at the first.
        let reaching = |read: fn(&Hour) -> &Minutes, highest: fn(&Hour) -> &Minutes| {
            let highs = self.line(highest).into_iter();
            let highs = highs.map(|high| {
                let first = high.seconds.start;
                LineStretch::whole(first..first + 1, high.value)
            });
            Told {
                highs: highs.collect(),
                ..line(read)
            }
        };
        LinesOf {
            processor_apps: WeekApps(self, Did::Processor),
            processor: line(|hour| &hour.processor),
            graphics: line(|hour| &hour.graphics),
            disk_apps: WeekApps(self, Did::Disk),
            disk: line(|hour| &hour.disk),
            network_apps: WeekApps(self, Did::Network),
            network: line(|hour| &hour.network),
            received: line(|hour| &hour.received),
            sent: line(|hour| &hour.sent),
            memory_apps: WeekApps(self, Did::Memory),
            memory: reaching(|hour| &hour.memory, |hour| &hour.memory_highest),
            memory_of: None,
            memory_all: self.newest(|hour| &hour.memory_all),
            fans: reaching(|hour| &hour.fans, |hour| &hour.fans_highest),
            heat: reaching(|hour| &hour.heat, |hour| &hour.heat_highest),
            memory_pressure: states(|hour| &hour.memory_pressure),
            heat_pressure: states(|hour| &hour.heat_pressure),
        }
    }
}

/// What the Apps of a week did of one kind.
pub(crate) struct WeekApps<'a>(&'a Week, Did);

impl AppReads for WeekApps<'_> {
    fn each(&self, reaching: f32, mut tell: impl FnMut(&str, &[LineStretch])) {
        let Self(week, did) = self;
        week.each_app(*did, reaching, |(kind, key), reads| {
            tell(&app_name(*kind, key), reads);
        });
    }

    fn means(&self, seconds: &Range<u64>) -> Vec<(String, f32)> {
        let Self(week, did) = self;
        let means = week.did(*did, seconds).into_iter();
        let means = means.map(|((kind, key), mean)| (app_name(kind, &key), mean));
        means.collect()
    }
}

/// The minutes of `hour`, which starts at `start`, that somebody recorded and that begin within
/// `seconds`: the first second of each and its place in the hour.
fn minutes_read(
    (start, hour): (u64, &Hour),
    seconds: Range<u64>,
) -> impl Iterator<Item = (u64, usize)> {
    let starts = (0..HOUR / MINUTE).map(move |minute| start + minute * MINUTE);
    let minutes = starts.zip(0..HOUR_MINUTES);
    minutes.filter(move |(at, place)| seconds.contains(at) && hour.processor[*place].is_some())
}

/// The hours wall seconds `seconds` fall in, by their first second.
fn hours_of(seconds: &Range<u64>) -> impl Iterator<Item = u64> + use<> {
    let end = seconds.end.max(seconds.start).div_ceil(HOUR);
    (seconds.start / HOUR..end).map(|hour| hour * HOUR)
}

/// `hours` as stretches without a break, none longer than one read takes.
fn runs(hours: &[u64]) -> Vec<Range<u64>> {
    let mut runs: Vec<Range<u64>> = Vec::new();
    for &hour in hours {
        match runs.last_mut() {
            Some(run) if run.end == hour && hour - run.start < READ_HOURS_MAX * HOUR => {
                run.end += HOUR;
            }
            _ => runs.push(hour..hour + HOUR),
        }
    }
    runs
}

/// What the recording holds of each hour of `hours` in the minutes before `end`.
fn hours_read(
    (reader, recording): (&mut Reader, &Path),
    hours: &Range<u64>,
    end: u64,
) -> Result<BTreeMap<u64, Arc<Hour>>, ReadError> {
    let mut read: BTreeMap<u64, Hour> = BTreeMap::new();
    for hour in hours_of(hours) {
        let settled = end >= hour + HOUR + SETTLED_SECONDS;
        read.insert(hour, Hour::empty(settled));
    }
    let mut hour = Hour::empty(false);
    let mut lines = BTreeSet::from(hour.whole().map(|(line, _, _)| line));
    lines.extend(hour.whole_highest().map(|(line, _, _)| line));
    let lines: Vec<Line> = lines.into_iter().collect();
    let measures = Did::ALL.map(|did| measure_index(did.measure()));
    let mut points = Points::with_apps(&lines, &measures);
    reader.read_at(
        recording,
        hours.start..hours.end.min(end),
        Level::Minute,
        &mut points,
    )?;

    for index in 0..points.count() {
        let second = points.wall_second(index);
        let Some((hour, place)) = placed(&mut read, second) else {
            continue;
        };
        // Two runs can both hold a second.
        hour.recorded[place] = points.ticks(index).min(MINUTE);
        for (line, unit, minutes) in hour.whole() {
            let value = points.value(index, line);
            minutes[place] = value.and_then(|value| (value / unit).to_f32());
        }
        for (line, unit, minutes) in hour.whole_highest() {
            let high = points.high(index, line);
            minutes[place] = high.and_then(|high| (high.value / unit).to_f32());
        }
    }
    let cores = cpu_count(&points);
    for (did, index) in Did::ALL.into_iter().zip(measures) {
        if let Some(unit) = did.unit(cores) {
            apps_read(&points, (did, index, unit), &mut read)?;
        }
    }
    Ok(read
        .into_iter()
        .map(|(at, hour)| (at, Arc::new(hour)))
        .collect())
}

/// The hour of `hours` that wall second `second` falls in, and the place of its minute there.
fn placed(hours: &mut BTreeMap<u64, Hour>, second: u64) -> Option<(&mut Hour, usize)> {
    let hour = hours.get_mut(&(second / HOUR * HOUR))?;
    let place = (second % HOUR / MINUTE).to_usize()?;
    Some((hour, place))
}

/// Puts into `hours` what each App of `points` did that comes near what did most.
fn apps_read(
    points: &Points,
    (did, index, unit): (Did, usize, f64),
    hours: &mut BTreeMap<u64, Hour>,
) -> Result<(), ReadError> {
    if did == Did::Memory {
        apps_read_held(points, (index, unit), hours)?;
    }
    let least = did.least();
    let ranked = points.ranked_apps(index)?;
    // One that reads the least in a minute has added up to as much over it.
    let least_sum = f64::from(least) * unit * seconds_f64(MINUTE);
    let apps = ranked.ranked().iter().filter(|app| {
        let sum = ranked.reading(app).sum.to_f64();
        app.kind != KeyKind::Ungrouped && sum.is_some_and(|sum| sum >= least_sum)
    });
    let apps: Vec<AppKeyed> = apps.map(|app| (app.kind, app.key.clone())).collect();
    let read = points.app_points(index, &apps)?;

    let mut kept: BTreeMap<(u64, AppKeyed), [f32; HOUR_MINUTES]> = BTreeMap::new();
    for point in 0..read.count() {
        let second = read.wall_second(point);
        let Some(place) = (second % HOUR / MINUTE).to_usize() else {
            unreachable!("an hour has sixty minutes");
        };
        for (drawn, app) in apps.iter().enumerate() {
            let value = read.value(point, OwnerLine::Drawn(drawn));
            let value = value.and_then(|value| (value / unit).to_f32());
            let Some(value) = value.filter(|value| *value > 0.0) else {
                continue;
            };
            let known = (second / HOUR * HOUR, app_known((app.0, &app.1)));
            kept.entry(known).or_insert([0.0; HOUR_MINUTES])[place] += value;
        }
    }
    for ((at, app), read) in kept {
        if !read.iter().any(|read| *read >= least) {
            continue;
        }
        let Some(hour) = hours.get_mut(&at) else {
            continue;
        };
        let apps = match did {
            Did::Processor => &mut hour.processor_apps,
            Did::Disk => &mut hour.disk_apps,
            Did::Network => &mut hour.network_apps,
            Did::Memory => &mut hour.memory_apps,
        };
        apps.push(AppMinutes { app, read });
    }
    Ok(())
}

/// Puts into `hours` what all Apps of `points` held together of the measure `index`.
fn apps_read_held(
    points: &Points,
    (index, unit): (usize, f64),
    hours: &mut BTreeMap<u64, Hour>,
) -> Result<(), ReadError> {
    let read = points.app_points(index, &[])?;
    for point in 0..read.count() {
        if let Some((hour, place)) = placed(hours, read.wall_second(point)) {
            let held = read.value(point, OwnerLine::Everyone);
            hour.memory_held[place] = held.and_then(|held| (held / unit).to_f32());
        }
    }
    Ok(())
}

fn seconds_f64(seconds: u64) -> f64 {
    f64::from(seconds_f32(seconds))
}

#[cfg(test)]
#[path = "live_week_tests.rs"]
pub(crate) mod tests;
