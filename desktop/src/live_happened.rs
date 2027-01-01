//! What happened: the stretches of the range where something stood out, who did it where the
//! recording says who, and the long quiet ones. This file says each in words. It draws nothing.
use std::collections::BTreeMap;
use std::ops::Range;

use crate::charts::facts::{LineStretch, seconds_f32, share};
use crate::charts::states::StateRow;
use crate::live_board_format::Format;
use crate::live_stretches::{
    DISK_BUSY, FANS_SPUN_UP, HALF_BUSY, NETWORK_BUSY, PRESSED, QUIET, WORKED, covered, highest,
    mean, places, rises, stretches, within,
};

/// A stretch that stood out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Happening {
    pub(crate) seconds: Range<u64>,
    pub(crate) title: String,
    /// What is said of it, the most telling first, so a narrow module leaves out the last.
    pub(crate) details: Vec<String>,
}

impl Happening {
    pub(crate) fn detail(&self) -> String {
        self.details.join(", ")
    }
}

/// What one line of a graph read over the range, each reading over the seconds it alone covers.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Line {
    pub(crate) name: String,
    pub(crate) reads: Vec<LineStretch>,
    /// The highest second in each of `reads`, empty where only `reads` are known.
    pub(crate) highs: Vec<LineStretch>,
}

impl Line {
    /// The highest second over `seconds`, or the highest of `reads` where no second is known apart.
    fn highest(&self, seconds: &Range<u64>) -> Option<LineStretch> {
        highest(&self.highs, seconds).or_else(|| highest(&self.reads, seconds))
    }
}

/// What each App read, whichever way it is held.
pub(crate) trait AppReads {
    /// Each App with a reading of at least `reaching`, by its name, with all it read.
    fn each(&self, reaching: f32, tell: impl FnMut(&str, &[LineStretch]));

    /// The mean of each App over `seconds`, by its name, none of one nobody read then.
    fn means(&self, seconds: &Range<u64>) -> Vec<(String, f32)>;
}

impl AppReads for Vec<Line> {
    fn each(&self, reaching: f32, mut tell: impl FnMut(&str, &[LineStretch])) {
        for app in self {
            if app.reads.iter().any(|read| read.value >= reaching) {
                tell(&app.name, &app.reads);
            }
        }
    }

    fn means(&self, seconds: &Range<u64>) -> Vec<(String, f32)> {
        let means = self.iter();
        let means = means.filter_map(|app| Some((app.name.clone(), mean(&app.reads, seconds)?)));
        means.collect()
    }
}

/// The lines things stand out in. One without a reading has none to stand out.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LinesOf<Apps> {
    /// In percent of the whole processor, that of each App the graph draws apart.
    pub(crate) processor_apps: Apps,
    pub(crate) processor: Line,
    /// In percent of the whole graphics, whichever App they worked for.
    pub(crate) graphics: Line,
    /// In megabytes a second.
    pub(crate) disk_apps: Apps,
    pub(crate) disk: Line,
    pub(crate) network_apps: Apps,
    /// What the whole Mac received and sent together, and each apart. Of one App or process only
    /// the first is known.
    pub(crate) network: Line,
    pub(crate) received: Line,
    pub(crate) sent: Line,
    /// In gigabytes.
    pub(crate) memory_apps: Apps,
    pub(crate) memory: Line,
    /// Whose memory that is where it is one App's or process's, none where it is the whole Mac's.
    pub(crate) memory_of: Option<String>,
    /// What the Mac has installed, none before a file says it.
    pub(crate) memory_all: Option<f32>,
    /// In revolutions a minute.
    pub(crate) fans: Line,
    /// The processor's, in degrees.
    pub(crate) heat: Line,
    /// The place of macOS's verdict among the states of its row, zero while nothing is wrong.
    pub(crate) memory_pressure: Line,
    pub(crate) heat_pressure: Line,
}

/// Those of a page's graphs.
pub(crate) type Lines = LinesOf<Vec<Line>>;

/// The part of the processor, in percent, under which the Mac counts as quiet.
const QUIET_PERCENT: f32 = 5.0;
/// The shortest quiet worth telling, since every Mac rests between two pieces of work.
const QUIET_SECONDS_MIN: u64 = 40 * 60;
/// The longest reading said to be a highest.
const HIGHEST_SECONDS_MAX: u64 = 10;

/// Said of what the recording keeps of the whole Mac alone.
pub(crate) const APP_NOT_RECORDED: &str = "app not recorded";

/// The part of what the whole Mac did from which one App is said to have done it.
const LED_SHARE_MIN: f32 = 0.5;

/// What stood out in `lines` over wall seconds `range`, the newest first.
pub(crate) fn happened<Apps: AppReads>(
    lines: &LinesOf<Apps>,
    range: &Range<u64>,
) -> Vec<Happening> {
    let mut happenings = Vec::new();
    // What the processor did that no App is told to have done.
    let mut others = lines.processor.reads.clone();
    lines.processor_apps.each(WORKED.on, |name, reads| {
        for seconds in stretches(reads, range, WORKED) {
            happened_take(&mut others, reads, &seconds);
            happenings.push(Happening {
                title: format!("{name} worked hard"),
                details: usual_and_most(reads, &seconds, Format::Percent),
                seconds,
            });
        }
    });
    let untold = happened_untold(others, &lines.processor.reads);
    for seconds in stretches(&untold, range, HALF_BUSY) {
        happenings.push(processor_busy(lines, seconds));
    }
    for seconds in stretches(&lines.graphics.reads, range, HALF_BUSY) {
        happenings.push(graphics_busy(&lines.graphics.reads, seconds));
    }
    for seconds in stretches(&lines.disk.reads, range, DISK_BUSY) {
        happenings.push(disk_busy(lines, seconds));
    }
    for seconds in stretches(&lines.network.reads, range, NETWORK_BUSY) {
        happenings.push(network_busy(lines, seconds));
    }
    for rise in rises(&lines.memory.reads, range) {
        happenings.push(memory_grew(lines, &rise));
    }
    for seconds in stretches(&lines.fans.reads, range, FANS_SPUN_UP) {
        happenings.push(fans_spun_up(lines, seconds));
    }
    for seconds in stretches(&lines.memory_pressure.reads, range, PRESSED) {
        happenings.extend(memory_pressed(lines, seconds));
    }
    for seconds in stretches(&lines.heat_pressure.reads, range, PRESSED) {
        happenings.extend(heat_pressed(lines, seconds));
    }
    happenings.extend(quiet(&lines.processor.reads, range));
    happenings.sort_by_key(|happening| std::cmp::Reverse(happening.seconds.start));
    happenings
}

/// Takes from `others` what one App, which read `reads`, did over `seconds`.
fn happened_take(others: &mut [LineStretch], reads: &[LineStretch], seconds: &Range<u64>) {
    let places = places(others, seconds);
    for other in &mut others[places] {
        other.value -= mean(reads, &other.seconds).unwrap_or(0.0);
    }
}

/// What is still to tell of the processor, which read `whole`, of which `others` is what no App is
/// told to have done: the whole of it where that is most of it, since the lines of the Apps then
/// say little of how busy it was.
fn happened_untold(mut others: Vec<LineStretch>, whole: &[LineStretch]) -> Vec<LineStretch> {
    assert_eq!(others.len(), whole.len());
    for (other, whole) in others.iter_mut().zip(whole) {
        if share(other.value, whole.value) > LED_SHARE_MIN {
            other.value = whole.value;
        }
    }
    others
}

/// What many Apps did together, beside what any App is told to have done alone.
fn processor_busy<Apps: AppReads>(lines: &LinesOf<Apps>, seconds: Range<u64>) -> Happening {
    let ahead = ahead(&lines.processor_apps, &seconds);
    let ahead = ahead.map(|ahead| ahead_said(ahead, Format::Percent));
    let used = usual_and_most(&lines.processor.reads, &seconds, Format::Percent);
    Happening {
        title: "The processor was busy".into(),
        details: used.into_iter().chain(ahead).collect(),
        seconds,
    }
}

fn graphics_busy(reads: &[LineStretch], seconds: Range<u64>) -> Happening {
    let mut details = usual_and_most(reads, &seconds, Format::Percent);
    details.push(APP_NOT_RECORDED.into());
    Happening {
        title: "The graphics were busy".into(),
        details,
        seconds,
    }
}

fn disk_busy<Apps: AppReads>(lines: &LinesOf<Apps>, seconds: Range<u64>) -> Happening {
    let (led, details) = moved((&lines.disk.reads, &lines.disk_apps), &seconds, "disk");
    let title = match led {
        Some((app, _)) => format!("{app} kept the disk busy"),
        None => "The disk was busy".into(),
    };
    Happening {
        seconds,
        title,
        details,
    }
}

/// The App that moved most of what the whole Mac, which read `whole`, moved through `device` over
/// `seconds`, and how much on average, none where no App did. What is said of them goes beside it.
fn moved(
    (whole, apps): (&[LineStretch], &impl AppReads),
    seconds: &Range<u64>,
    device: &str,
) -> (Option<(String, f32)>, Vec<String>) {
    let all = mean(whole, seconds).unwrap_or(0.0);
    let mut rates = usual_and_most(whole, seconds, Format::Rate);
    match ahead(apps, seconds) {
        Some((app, own)) if share(own, all) >= LED_SHARE_MIN => {
            if let Some(own) = part_reading((own, all), Format::Rate) {
                rates[0] = format!("{own} of the {device}'s {}", rates[0]);
            }
            (Some((app, own)), rates)
        }
        ahead => {
            rates.extend(ahead.map(|ahead| ahead_said(ahead, Format::Rate)));
            (None, rates)
        }
    }
}

/// What the `own` part one App did of `whole` reads, none where the two read the same.
pub(crate) fn part_reading((own, whole): (f32, f32), format: Format) -> Option<String> {
    let did = format.reading(Some(own));
    (own < whole && did != format.reading(Some(whole))).then_some(did)
}

/// The App of `apps` that did the most over `seconds`, and how much on average, none where none
/// did anything.
fn ahead(apps: &impl AppReads, seconds: &Range<u64>) -> Option<(String, f32)> {
    let did = apps.means(seconds).into_iter();
    let most = did.max_by(|(_, left), (_, right)| left.total_cmp(right));
    most.filter(|(_, most)| *most > 0.0)
}

fn ahead_said((app, did): (String, f32), format: Format) -> String {
    format!("with {app} ahead at {}", format.reading(Some(did)))
}

fn network_busy<Apps: AppReads>(lines: &LinesOf<Apps>, seconds: Range<u64>) -> Happening {
    let apps = &lines.network_apps;
    let (led, mut details) = moved((&lines.network.reads, apps), &seconds, "network");
    if apps.means(&seconds).is_empty() {
        details.push(APP_NOT_RECORDED.into());
    }
    let received = mean(&lines.received.reads, &seconds);
    let ways = received.zip(mean(&lines.sent.reads, &seconds));
    let title = match (led, ways) {
        (Some((app, own)), Some((received, sent))) if own > 2.0 * received.min(sent) => {
            // Even if all that went the other way was this App's, most of its own went this way.
            let did = if received >= sent {
                "downloaded"
            } else {
                "uploaded"
            };
            format!("{app} {did} a lot")
        }
        (Some((app, _)), _) => format!("{app} kept the network busy"),
        (None, Some((received, sent))) if received < sent => "A large upload".into(),
        (None, Some(_)) => "A large download".into(),
        (None, None) => "The network was busy".into(),
    };
    Happening {
        seconds,
        title,
        details,
    }
}

/// The memory in use grew from the reading `low` to the reading `high`.
fn memory_grew<Apps: AppReads>(
    lines: &LinesOf<Apps>,
    (low, high): &(LineStretch, LineStretch),
) -> Happening {
    let growth = high.value - low.value;
    let had: BTreeMap<_, _> = (lines.memory_apps.means(&low.seconds).into_iter()).collect();
    let has = lines.memory_apps.means(&high.seconds).into_iter();
    let apps = has.filter_map(|(app, has)| {
        let grew = has - had.get(&app)?;
        Some((app, grew))
    });
    let leader = apps.max_by(|(_, left), (_, right)| left.total_cmp(right));
    let leader = leader.filter(|(_, grew)| share(*grew, growth) >= LED_SHARE_MIN);
    let leader = leader.filter(|_| lines.memory_of.is_none());

    let most = lines.memory.highest(&high.seconds);
    let most = most.map_or(high.value, |most| most.value);
    let reached = match lines.memory_all {
        Some(all) => format!(
            "Reached {} of {}",
            Format::Gigabytes.short(Some(most)),
            Format::Gigabytes.limit(all)
        ),
        None => format!("Reached {}", Format::Gigabytes.reading(Some(most))),
    };
    let whose = leader.map(|(app, grew)| {
        let grew = Format::Gigabytes.reading(Some(grew));
        format!("with {app} up by {grew}")
    });
    let memory = match &lines.memory_of {
        Some(name) => format!("{name}'s memory"),
        None => "Memory".into(),
    };
    let growth = Format::Gigabytes.reading(Some(growth));
    Happening {
        seconds: low.seconds.start..high.seconds.end,
        title: format!("{memory} grew by {growth}"),
        details: std::iter::once(reached).chain(whose).collect(),
    }
}

/// Names the App that was ahead and does not blame it, since fans follow the heat of everything.
fn fans_spun_up<Apps: AppReads>(lines: &LinesOf<Apps>, seconds: Range<u64>) -> Happening {
    let speed = most_or_usual(&lines.fans, &seconds, |speed| {
        Format::Fans.reading(Some(speed))
    });
    let ahead = ahead(&lines.processor_apps, &seconds);
    // One App looked at alone is ahead of no other.
    let ahead = ahead.filter(|_| lines.memory_of.is_none());
    let ahead = ahead.map(|ahead| ahead_said(ahead, Format::Percent));
    Happening {
        title: "The fans spun up".into(),
        details: sentence([speed, ahead, hottest(lines, &seconds)]),
        seconds,
    }
}

/// What macOS thought of the memory over `seconds`, none where it had no complaint.
fn memory_pressed<Apps: AppReads>(lines: &LinesOf<Apps>, seconds: Range<u64>) -> Option<Happening> {
    let verdict = StateRow::MemoryPressure;
    let word = worst(&lines.memory_pressure.reads, &seconds, verdict)?;
    let used = most_or_usual(&lines.memory, &seconds, |used| match lines.memory_all {
        Some(all) => format!(
            "{} of {} in use",
            Format::Gigabytes.short(Some(used)),
            Format::Gigabytes.limit(all)
        ),
        None => format!("{} in use", Format::Gigabytes.reading(Some(used))),
    });
    // What one App had in use says nothing of the pressure on all of them.
    let used = used.filter(|_| lines.memory_of.is_none());
    let pressed = pressed_for(&lines.memory_pressure.reads, &seconds);
    Some(Happening {
        title: format!("Memory pressure rose to {word}"),
        details: sentence([pressed, used]),
        seconds,
    })
}

/// What macOS thought of the heat over `seconds`, none where it had no complaint.
fn heat_pressed<Apps: AppReads>(lines: &LinesOf<Apps>, seconds: Range<u64>) -> Option<Happening> {
    let verdict = StateRow::HeatPressure;
    let word = worst(&lines.heat_pressure.reads, &seconds, verdict)?;
    let pressed = pressed_for(&lines.heat_pressure.reads, &seconds);
    Some(Happening {
        title: format!("Heat pressure rose to {word}"),
        details: sentence([pressed, hottest(lines, &seconds)]),
        seconds,
    })
}

/// The word of the worst state `reads` put the row `verdict` in over `seconds`.
fn worst(reads: &[LineStretch], seconds: &Range<u64>, verdict: StateRow) -> Option<String> {
    let worst = highest(reads, seconds).filter(|worst| worst.value > 0.0)?;
    let (word, _) = verdict.shown(Some(worst.value))?;
    Some(word.to_lowercase())
}

fn hottest<Apps: AppReads>(lines: &LinesOf<Apps>, seconds: &Range<u64>) -> Option<String> {
    let heat = most_or_usual(&lines.heat, seconds, |heat| {
        Format::Degrees.reading(Some(heat))
    })?;
    Some(format!("processor {heat}"))
}

/// The highest `line` went over `seconds` as `said` words it, or its mean where only means of
/// minutes are known.
fn most_or_usual(
    line: &Line,
    seconds: &Range<u64>,
    said: impl Fn(f32) -> String,
) -> Option<String> {
    let highest = line.highest(seconds)?;
    if is_short(&highest) {
        return Some(format!("up to {}", said(highest.value)));
    }
    let usual = mean(&line.reads, seconds)?;
    Some(format!("{} on average", said(usual)))
}

/// Whether `read` covers too little to hide how high the line went.
fn is_short(read: &LineStretch) -> bool {
    read.seconds.end - read.seconds.start <= HIGHEST_SECONDS_MAX
}

/// How long a verdict of macOS that `reads` give stood over the calm one within `seconds`. A read
/// of minutes gives the worst of them and not for how long, so it says nothing of that.
fn pressed_for(reads: &[LineStretch], seconds: &Range<u64>) -> Option<String> {
    if !within(reads, seconds).iter().all(is_short) {
        return None;
    }
    let pressed = part_of(reads, seconds)?;
    Some(format!("for {pressed} of it"))
}

/// How long `reads` stood over zero within `seconds`, none where that was nearly all of them.
fn part_of(reads: &[LineStretch], seconds: &Range<u64>) -> Option<String> {
    let over = within(reads, seconds).iter();
    let over = over.filter(|read| read.value > 0.0);
    let over: u64 = over.map(|read| covered(read, seconds)).sum();
    let all = seconds.end - seconds.start;
    (share(seconds_f32(over), seconds_f32(all)) < 0.95).then(|| length_text(over))
}

fn sentence<const PARTS: usize>(said: [Option<String>; PARTS]) -> Vec<String> {
    let mut said: Vec<_> = said.into_iter().flatten().collect();
    if let Some(first) = said.first_mut() {
        *first = crate::live_simple::capitalized(first);
    }
    said
}

fn quiet(processor: &[LineStretch], range: &Range<u64>) -> Vec<Happening> {
    let rested = processor.iter().map(|read| LineStretch {
        value: if read.value < QUIET_PERCENT { 1.0 } else { 0.0 },
        ..read.clone()
    });
    let rested: Vec<_> = rested.collect();
    let stretches = stretches(&rested, range, QUIET).into_iter();
    let stretches = stretches.filter(|seconds| seconds.end - seconds.start >= QUIET_SECONDS_MIN);
    let quiet = stretches.map(|seconds| {
        let used = mean(processor, &seconds);
        Happening {
            seconds,
            title: "Quiet".into(),
            details: vec![format!("{} on average", Format::Percent.reading(used))],
        }
    });
    quiet.collect()
}

/// The mean and the highest reading of `reads` over `seconds`, in words. The highest says how long
/// it lasted, since the graph beside it may draw the mean of longer spans and not come near it, and
/// since one that is itself the mean of a minute hides how high the line went.
pub(crate) fn usual_and_most(
    reads: &[LineStretch],
    seconds: &Range<u64>,
    format: Format,
) -> Vec<String> {
    let usual = format.reading(mean(reads, seconds));
    let mut said = vec![format!("{usual} on average")];
    let Some(most) = highest(reads, seconds) else {
        return said;
    };
    let reached = format.reading(Some(most.value));
    if reached != usual {
        let lasted = span_text(most.seconds.end - most.seconds.start);
        said.push(format!("{reached} in its busiest {lasted}"));
    }
    said
}

/// How long the span of one reading is, after "busiest".
fn span_text(seconds: u64) -> String {
    match seconds {
        1 => "second".into(),
        60 => "minute".into(),
        _ if seconds.is_multiple_of(60) => format!("{} minutes", seconds / 60), // It is exact.
        _ => format!("{seconds} seconds"),
    }
}

/// How long `seconds` are, as short as a narrow column needs it.
pub(crate) fn length_text(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds} s")
    } else if seconds < 90 * 60 {
        // Rounds to the nearest minute.
        format!("{} min", (seconds + 30) / 60)
    } else {
        format!("{:.1} h", seconds_f32(seconds) / 3600.0)
    }
}

#[cfg(test)]
#[path = "live_happened_tests.rs"]
mod tests;
