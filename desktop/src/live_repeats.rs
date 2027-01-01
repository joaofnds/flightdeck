//! What keeps coming back: how many times each thing that stands out on a Mac did so over a day or
//! a week, and which App did most of it each time. This file counts and words them. It draws
//! nothing.
use std::collections::BTreeMap;
use std::ops::Range;

use crate::charts::facts::{LineStretch, seconds_f32};
use crate::charts::states::StateRow;
use crate::live_board_format::Format;
use crate::live_happened::{part_reading, usual_and_most};
use crate::live_projection::AppKeyed;
use crate::live_stretches::{
    DISK_BUSY, FANS_SPUN_UP, HALF_BUSY, NETWORK_BUSY, PRESSED, Rule, highest, mean, rises,
    stretches,
};
use crate::live_week::{Did, Week};

/// The part of the whole processor, in percent, from which an App is told to have come back.
pub(crate) const APP_WORKED: Rule = Rule {
    on: 5.0,
    off: 2.5,
    gap: 3,
};
/// In megabytes a second.
pub(crate) const APP_MOVED: Rule = Rule {
    on: 50.0,
    off: 25.0,
    gap: 3,
};
/// What happened once or twice does not keep coming back.
const APP_TIMES_MIN: usize = 3;
const APPS_WORKED_MAX: usize = 12;
const APPS_MOVED_MAX: usize = 6;
/// The Apps named beside each time.
const AHEAD_MAX: usize = 3;

/// A thing that may come back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Processor,
    Graphics,
    Memory,
    Disk,
    Network,
    Fans,
    MemoryPressure,
    HeatPressure,
}

impl Kind {
    pub(crate) const ALL: [Self; 8] = [
        Self::Processor,
        Self::Graphics,
        Self::Memory,
        Self::Disk,
        Self::Network,
        Self::Fans,
        Self::MemoryPressure,
        Self::HeatPressure,
    ];

    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Processor => "Processor went over half busy",
            Self::Graphics => "Graphics went over half busy",
            Self::Memory => "Memory grew by 4 GB",
            Self::Disk => "Disk went over 120 MB/s",
            Self::Network => "Network went over 3 MB/s",
            Self::Fans => "Fans went over 2,500 rpm",
            Self::MemoryPressure => "Memory pressure rose",
            Self::HeatPressure => "Heat pressure rose",
        }
    }

    /// What a reader is told no minute had, or of the verdicts of macOS, what never rose.
    pub(crate) const fn never(self) -> &'static str {
        match self {
            Self::Processor => "processor over half busy",
            Self::Graphics => "graphics over half busy",
            Self::Memory => "memory up by 4 GB",
            Self::Disk => "disk over 120 MB/s",
            Self::Network => "network over 3 MB/s",
            Self::Fans => "fans over 2,500 rpm",
            Self::MemoryPressure => "memory pressure",
            Self::HeatPressure => "heat pressure",
        }
    }

    /// Whether what each minute read on average tells of it, so that seconds of it alone may go
    /// untold. One second of pressure tells of it.
    pub(crate) const fn by_minute(self) -> bool {
        !matches!(self, Self::MemoryPressure | Self::HeatPressure)
    }

    /// The word a command names it by.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Processor => "processor",
            Self::Graphics => "graphics",
            Self::Memory => "memory",
            Self::Disk => "disk",
            Self::Network => "network",
            Self::Fans => "fans",
            Self::MemoryPressure => "memory-pressure",
            Self::HeatPressure => "heat-pressure",
        }
    }
}

/// An App beside a time, with what it did then.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ahead {
    pub(crate) app: AppKeyed,
    pub(crate) did: String,
}

/// One time something came back.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Time {
    pub(crate) seconds: Range<u64>,
    pub(crate) said: String,
    /// The same with the part of the App that did most first, for a list that names that App beside
    /// it, where a reading of the whole Mac would be taken for the App's. None where it would not.
    pub(crate) led: Option<String>,
    /// The Apps that did most of it, that which did most first, none where nobody records whose it
    /// was.
    pub(crate) ahead: Vec<Ahead>,
}

impl Time {
    pub(crate) fn leader(&self) -> Option<&AppKeyed> {
        Some(&self.ahead.first()?.app)
    }

    /// What a list that names the leader beside it says of it.
    pub(crate) fn said_beside_leader(&self) -> &str {
        self.led.as_ref().unwrap_or(&self.said)
    }
}

/// The times one kind came back, the oldest first.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KindTimes {
    pub(crate) kind: Kind,
    pub(crate) times: Vec<Time>,
}

impl KindTimes {
    /// In how many of the times each App did most, the one of most times first.
    pub(crate) fn leaders(&self) -> Vec<(AppKeyed, usize)> {
        let mut counts: BTreeMap<&AppKeyed, usize> = BTreeMap::new();
        for leader in self.times.iter().filter_map(Time::leader) {
            *counts.entry(leader).or_default() += 1;
        }
        let counts = counts.into_iter();
        let mut counts: Vec<_> = counts.map(|(app, count)| (app.clone(), count)).collect();
        counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        counts
    }
}

/// The times one App came back, the oldest first.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AppTimes {
    pub(crate) app: AppKeyed,
    pub(crate) did: Did,
    pub(crate) times: Vec<Time>,
    /// What it did in all of them, in the unit of `did` for as many seconds.
    work: f32,
}

/// What came back over `window`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Repeats {
    pub(crate) window: Range<u64>,
    /// The stretches of it somebody recorded, the oldest first.
    pub(crate) recorded: Vec<Range<u64>>,
    /// Every kind, in the order of `Kind::ALL`, those that never happened without a time.
    pub(crate) kinds: Vec<KindTimes>,
    /// Those that used the processor, then those that kept the disk busy and the network, that
    /// which did most of each first.
    pub(crate) apps: Vec<AppTimes>,
}

/// How long `times` took within `window`.
pub(crate) fn seconds_in(times: &[Time], window: &Range<u64>) -> u64 {
    let lengths = times.iter().map(|time| {
        let end = time.seconds.end.min(window.end);
        end.saturating_sub(time.seconds.start.max(window.start))
    });
    lengths.sum()
}

/// Every time something came back in a week and the hours kept before it, found once for every
/// window they are shown over, so that one gives no other count than another.
pub(crate) struct Found {
    recorded: Vec<Range<u64>>,
    kinds: Vec<KindTimes>,
    apps: Vec<AppFound>,
}

/// An App and every time it did enough of `did` to be told of, each with how much it did.
struct AppFound {
    app: AppKeyed,
    did: Did,
    times: Vec<(Time, f32)>,
}

impl Found {
    pub(crate) fn of(week: &Week) -> Self {
        let kinds = Kind::ALL.map(|kind| KindTimes {
            kind,
            times: times(week, kind),
        });
        let mut apps = Vec::new();
        for did in [Did::Processor, Did::Disk, Did::Network] {
            apps_found(week, did, &mut apps);
        }
        Self {
            recorded: week.recorded(),
            kinds: kinds.into(),
            apps,
        }
    }

    /// What of it reaches into `window`.
    pub(crate) fn within(&self, window: Range<u64>) -> Repeats {
        let reaches =
            |seconds: &Range<u64>| seconds.start < window.end && seconds.end > window.start;
        let recorded = self.recorded.iter().filter(|seconds| reaches(seconds));
        let recorded =
            recorded.map(|seconds| seconds.start.max(window.start)..seconds.end.min(window.end));
        let kinds = self.kinds.iter().map(|KindTimes { kind, times }| {
            let times = times.iter().filter(|time| reaches(&time.seconds));
            KindTimes {
                kind: *kind,
                times: times.cloned().collect(),
            }
        });
        let mut apps = Vec::new();
        for (did, most) in [
            (Did::Processor, APPS_WORKED_MAX),
            (Did::Disk, APPS_MOVED_MAX),
            (Did::Network, APPS_MOVED_MAX),
        ] {
            let own = self.apps.iter().filter(|own| own.did == did);
            let own = own.map(|own| {
                let times = own.times.iter().filter(|(time, _)| reaches(&time.seconds));
                let (times, work): (Vec<Time>, Vec<f32>) = times.cloned().unzip();
                AppTimes {
                    app: own.app.clone(),
                    did,
                    times,
                    work: work.into_iter().sum(),
                }
            });
            let mut own: Vec<_> = own.filter(|app| app.times.len() >= APP_TIMES_MIN).collect();
            own.sort_by(|left, right| right.work.total_cmp(&left.work));
            own.truncate(most);
            apps.extend(own);
        }
        Repeats {
            recorded: recorded.collect(),
            kinds: kinds.collect(),
            apps,
            window,
        }
    }
}

/// Adds to `found` each App that did enough of `did` to be told of.
fn apps_found(week: &Week, did: Did, found: &mut Vec<AppFound>) {
    let (rule, format) = match did {
        Did::Processor => (APP_WORKED, Format::Percent),
        Did::Disk => (APP_MOVED, Format::Rate),
        Did::Network => (NETWORK_BUSY, Format::Rate),
        Did::Memory => unreachable!("memory an App holds does not come and go"),
    };
    week.each_app(did, rule.on, |app, reads| {
        let times = stretches(reads, week.seconds(), rule).into_iter();
        let times = times.map(|seconds| {
            let work = mean(reads, &seconds).unwrap_or(0.0) * length(&seconds);
            let said = usual_and_most(reads, &seconds, format).join(", ");
            let ahead = Vec::new();
            let time = Time {
                seconds,
                said,
                led: None,
                ahead,
            };
            (time, work)
        });
        let times: Vec<_> = times.collect();
        if !times.is_empty() {
            let app = app.clone();
            found.push(AppFound { app, did, times });
        }
    });
}

/// The times `kind` came back in `week`, the oldest first.
fn times(week: &Week, kind: Kind) -> Vec<Time> {
    if week.seconds().is_empty() {
        return Vec::new();
    }
    let (reads, rule, did) = match kind {
        Kind::Memory => return memory_times(week),
        Kind::Processor => {
            let reads = week.line(|hour| &hour.processor);
            (reads, HALF_BUSY, Some(Did::Processor))
        }
        Kind::Graphics => (week.line(|hour| &hour.graphics), HALF_BUSY, None),
        Kind::Disk => (week.line(|hour| &hour.disk), DISK_BUSY, Some(Did::Disk)),
        Kind::Network => {
            let reads = week.line(|hour| &hour.network);
            (reads, NETWORK_BUSY, Some(Did::Network))
        }
        Kind::Fans => {
            let reads = week.line(|hour| &hour.fans);
            (reads, FANS_SPUN_UP, Some(Did::Processor))
        }
        Kind::MemoryPressure => {
            let reads = week.line_of_states(|hour| &hour.memory_pressure);
            (reads, PRESSED, Some(Did::Memory))
        }
        Kind::HeatPressure => {
            let reads = week.line_of_states(|hour| &hour.heat_pressure);
            (reads, PRESSED, Some(Did::Processor))
        }
    };
    let times = stretches(&reads, week.seconds(), rule).into_iter();
    let times = times.map(|seconds| {
        let most = did.map_or_else(Vec::new, |did| week.did(did, &seconds));
        let own = most.first().map(|(_, own)| *own);
        Time {
            said: said(kind, &reads, &seconds),
            led: own.and_then(|own| led(kind, own, (&reads, &seconds))),
            ahead: did.map_or_else(Vec::new, |did| ahead(did, most)),
            seconds,
        }
    });
    times.collect()
}

/// What the line of `kind` read over `seconds`, in words.
fn said(kind: Kind, reads: &[LineStretch], seconds: &Range<u64>) -> String {
    let format = match kind {
        Kind::Processor | Kind::Graphics => Format::Percent,
        Kind::Disk | Kind::Network => Format::Rate,
        Kind::Memory => unreachable!("memory that grew says by how much"),
        Kind::Fans => Format::Fans,
        Kind::MemoryPressure => return worst(reads, seconds, StateRow::MemoryPressure),
        Kind::HeatPressure => return worst(reads, seconds, StateRow::HeatPressure),
    };
    usual_and_most(reads, seconds, format).join(", ")
}

/// The same beside the App that did `own` of it, in an order that gives it no reading but its own.
/// A percentage "of the processor's" would read as a share of a share.
fn led(kind: Kind, own: f32, (reads, seconds): (&[LineStretch], &Range<u64>)) -> Option<String> {
    let format = match kind {
        Kind::Processor => Format::Percent,
        Kind::Disk | Kind::Network => Format::Rate,
        _ => return None,
    };
    let whole = mean(reads, seconds)?;
    let own = part_reading((own, whole), format)?;
    let mut said = usual_and_most(reads, seconds, format);
    said[0] = if kind == Kind::Processor {
        let whole = format.reading(Some(whole));
        format!("{own} on average, with the processor at {whole}")
    } else {
        format!("{own} of the {}'s {}", kind.word(), said[0])
    };
    Some(said.join(", "))
}

fn memory_times(week: &Week) -> Vec<Time> {
    let all = week.newest(|hour| &hour.memory_all);
    let rises = rises(&week.line(|hour| &hour.memory), week.seconds()).into_iter();
    let times = rises.map(|(low, high)| {
        let growth = Format::Gigabytes.reading(Some(high.value - low.value));
        let reached = Format::Gigabytes.short(Some(high.value));
        let of = all.map_or_else(
            || format!("{reached} GB"),
            |all| format!("{reached} of {}", Format::Gigabytes.limit(all)),
        );
        let had: BTreeMap<_, _> = week.did(Did::Memory, &low.seconds).into_iter().collect();
        let grew = week.did(Did::Memory, &high.seconds).into_iter();
        let grew = grew.map(|(app, has)| {
            let had = had.get(&app).copied().unwrap_or(0.0);
            (app, has - had)
        });
        let mut grew: Vec<_> = grew.filter(|(_, grew)| *grew >= 0.1).collect();
        grew.sort_by(|(_, left), (_, right)| right.total_cmp(left));
        let led = grew.first().and_then(|(_, own)| {
            let did = Format::Gigabytes.reading(Some(*own));
            // An App grows by more than the Mac's memory does where others give theirs back.
            let of_the_mac = if *own < high.value - low.value {
                format!("of the Mac's {growth}")
            } else {
                format!("as the Mac's grew by {growth}")
            };
            (did != growth).then(|| format!("Up by {did} {of_the_mac}, to {of}"))
        });
        let ahead = grew.into_iter().take(AHEAD_MAX).map(|(app, grew)| Ahead {
            app,
            did: format!("up by {}", Format::Gigabytes.reading(Some(grew))),
        });
        Time {
            seconds: low.seconds.start..high.seconds.end,
            said: format!("Up by {growth}, to {of}"),
            led,
            ahead: ahead.collect(),
        }
    });
    times.collect()
}

/// The first of the Apps `most`, which did most of `did`, with what each did.
fn ahead(did: Did, most: Vec<(AppKeyed, f32)>) -> Vec<Ahead> {
    let format = match did {
        Did::Processor => Format::Percent,
        Did::Disk | Did::Network => Format::Rate,
        Did::Memory => Format::Gigabytes,
    };
    let ahead = most.into_iter().take(AHEAD_MAX);
    let ahead = ahead.map(|(app, did)| Ahead {
        app,
        did: format.reading(Some(did)),
    });
    ahead.collect()
}

fn length(seconds: &Range<u64>) -> f32 {
    seconds_f32(seconds.end - seconds.start)
}

/// The worst state `reads` put the row `verdict` in over `seconds`, in macOS's own word.
fn worst(reads: &[LineStretch], seconds: &Range<u64>, verdict: StateRow) -> String {
    let worst = highest(reads, seconds).map(|worst| worst.value);
    let shown = verdict.shown(worst);
    shown.map_or_else(String::new, |(word, _)| {
        format!("Rose to {}", word.to_lowercase())
    })
}

#[cfg(test)]
#[path = "live_repeats_tests.rs"]
mod tests;
