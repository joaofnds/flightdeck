//! The Simple page: one part of the Mac at a time, its chart, and what was behind it said in
//! words first. This file holds the parts, the layout and the words. It draws nothing.
use gpui::Pixels;
use num_traits::ToPrimitive;

use crate::chart_axes::clock;
use crate::charts::facts::{LineFacts, seconds_f32, share};
use crate::live_board::{COLUMNS, Column, Module, Placed, ROW_PITCH, place};
use crate::live_board_format::{Format, decimal_bytes};
use crate::live_board_ids as id;
use crate::live_graphs::shipped;
use crate::live_projection::MAIN_PROGRAM;
use crate::live_purpose::Purpose;
use crate::live_split_recorded::SplitRecorded;

#[path = "live_simple_flow.rs"]
pub(crate) mod flow;

/// The page that shows one part of the Mac at a time.
pub(crate) const SIMPLE_ROUTE: &str = "simple";

/// A part of the Mac the page shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Part {
    #[default]
    Processor,
    Memory,
    Power,
    Disk,
    Network,
    Graphics,
    Temperature,
}

impl Part {
    pub(crate) const ALL: [Self; 7] = [
        Self::Processor,
        Self::Memory,
        Self::Power,
        Self::Disk,
        Self::Network,
        Self::Graphics,
        Self::Temperature,
    ];

    pub(crate) fn chart(self) -> &'static str {
        match self {
            Self::Processor => id::CPU,
            Self::Memory => id::MEMORY,
            Self::Power => id::POWER,
            Self::Disk => id::DISK,
            Self::Network => id::NETWORK,
            Self::Graphics => id::GRAPHICS,
            Self::Temperature => id::TEMPERATURE,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Processor => "Processor",
            Self::Memory => "Memory",
            Self::Power => "Power",
            Self::Disk => "Disk",
            Self::Network => "Network",
            Self::Graphics => "Graphics",
            Self::Temperature => "Temperature",
        }
    }

    /// The column of the table of Apps that gives the part, none where the recording has it for the
    /// whole Mac alone.
    pub(crate) fn column(self) -> Option<Column> {
        match self {
            Self::Processor => Some(Column::Processor),
            Self::Memory => Some(Column::Memory),
            Self::Power => Some(Column::Power),
            Self::Disk => Some(Column::Disk),
            Self::Network => Some(Column::Network),
            Self::Graphics | Self::Temperature => None,
        }
    }

    /// The part `column` of the table of Apps gives, none for one that gives no part of the Mac.
    pub(crate) fn of(column: Column) -> Option<Self> {
        let mut parts = Self::ALL.into_iter();
        parts.find(|part| part.column() == Some(column))
    }

    /// The measure its chart splits by App.
    pub(crate) fn measure(self) -> usize {
        let Some(split) = shipped().graphs.split(self.chart()) else {
            unreachable!("only a part the recording has by App is split");
        };
        split.measure
    }

    /// The least a Mac at work uses of it, in the chart's unit. A quiet Mac uses memory too, so
    /// memory has none.
    pub(crate) fn calm(self) -> f32 {
        match self {
            Self::Processor | Self::Power => 8.0,
            Self::Disk => 5.0,
            Self::Network => 1.0,
            Self::Memory | Self::Graphics | Self::Temperature => 0.0,
        }
    }

    /// The part `steps` below this one in the list, which goes round.
    pub(crate) fn step(self, down: bool) -> Self {
        let count = Self::ALL.len();
        let index = Self::ALL.iter().position(|part| *part == self).unwrap_or(0);
        let next = if down { index + 1 } else { index + count - 1 };
        Self::ALL[next % count]
    }
}

/// The least rows of the page, so its chart keeps its room in a short window and the page scrolls:
/// those of a chart alone, beside a list that has room to draw each part, and those of one over the
/// module that splits it.
const ROWS_ALONE_MIN: u16 = 15;
const ROWS_SPLIT_MIN: u16 = 18;
const ROWS_ANSWER: u16 = 3;
/// How much of the room under the words a chart by App takes, over the module that splits it.
const CHART_PERCENT: u16 = 55;
/// The room between the page's last row and the window's edge.
const FOOT: f32 = 4.0;
/// The window's widths from which the list of parts takes a sixth and a quarter of it.
const PARTS_NARROW_WIDTH: f32 = 1200.0;
const PARTS_WIDE_WIDTH: f32 = 760.0;

/// The page's modules where `size` is left for them, which they fill. The list of parts comes first
/// and is as tall for every part, so it stands still as the user picks one.
pub(crate) fn modules(size: gpui::Size<Pixels>, part: Part) -> Vec<Placed> {
    let rows = (f32::from(size.height) - FOOT) / ROW_PITCH;
    let rows = rows.floor().to_u16().unwrap_or(0).max(ROWS_ALONE_MIN);
    let list = match f32::from(size.width) {
        width if width >= PARTS_NARROW_WIDTH => 2,
        width if width >= PARTS_WIDE_WIDTH => 3,
        _ => 4,
    };
    let beside = COLUMNS - list;
    let (below, chart) = if part.column().is_some() {
        let below = rows.max(ROWS_SPLIT_MIN) - ROWS_ANSWER;
        // Rounds to the nearest row.
        (below, (below * CHART_PERCENT + 50) / 100)
    } else {
        let below = rows - ROWS_ANSWER;
        (below, below)
    };
    let mut placed = vec![
        (Module::Parts, place(0, 0, list, rows)),
        (Module::Answer, place(list, 0, beside, ROWS_ANSWER)),
        (
            Module::Chart(part.chart().into()),
            place(list, ROWS_ANSWER, beside, chart),
        ),
    ];
    if chart < below {
        let row = ROWS_ANSWER + chart;
        placed.push((Module::Flow, place(list, row, beside, below - chart)));
    }
    placed
}

/// What the page says of the part it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Spoken {
    pub(crate) headline: String,
    /// Each line's sentences, so one too long for the window loses whole ones.
    pub(crate) lines: Vec<Vec<String>>,
}

/// One line of the part's chart, at the second or over the range the page speaks of.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Heard {
    pub(crate) name: String,
    pub(crate) color: u32,
    /// The mean over the range, or the reading at the second.
    pub(crate) value: Option<f32>,
    pub(crate) facts: LineFacts,
}

/// The fans, at the second or over the range the page speaks of.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fans {
    pub(crate) line: Heard,
    /// The seconds of the range in which they were fast.
    pub(crate) seconds_fast: u64,
}

/// When the page speaks of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct When {
    /// The words for it, such as "in the last 30 minutes".
    pub(crate) words: String,
    /// Whether it is one second, or the few that stand for one, so it has one reading of each line.
    pub(crate) second: bool,
    /// The seconds the recording ran through, without those at the ends of an old range that it
    /// keeps only together with seconds outside it.
    pub(crate) seconds: u64,
    pub(crate) last: u64,
    /// A second of the day a time of day is taken to be on.
    pub(crate) day: u64,
    /// How long ago the recording began, where it is still short and its newest second shows.
    pub(crate) young: Option<u64>,
}

impl When {
    /// What tells of a state over it: `past`, or `perfect` over a time that still goes on from
    /// where it began, as "since the recording began" does.
    fn verb(&self, past: &'static str, perfect: &'static str) -> &'static str {
        if self.words.starts_with("since ") {
            perfect
        } else {
            past
        }
    }
}

/// What the page reads to say what happened.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Readings {
    pub(crate) when: When,
    /// The lines of the part's chart, in the order it draws them.
    pub(crate) lines: Vec<Heard>,
    /// How much of the time has the Apps of those lines.
    pub(crate) split: SplitRecorded,
    /// For the network, what the whole Mac received and what it sent.
    pub(crate) ways: Option<[Heard; 2]>,
    /// All the Mac has of it, in the chart's unit, where that has an end.
    pub(crate) all: Option<f32>,
    /// macOS's own verdict on the part now, none while the page speaks of an earlier time.
    pub(crate) verdict: Option<u64>,
    /// For the temperature, the fans.
    pub(crate) fans: Option<Fans>,
    /// For the temperature, the App that kept the processor busy and its share of the work.
    pub(crate) busy: Option<(String, f32)>,
    /// What the leading App is, none where nothing is known of it.
    pub(crate) purpose: Option<Purpose>,
    /// What the page says started it, none where that is not read or would tell nothing.
    pub(crate) started: Option<String>,
    /// The program that did most of what the leading App did, and its part of that, none where the
    /// App ran no other.
    pub(crate) program: Option<(String, f32)>,
}

/// The age under which a recording is called young, since most of the chart is still empty.
pub(crate) const YOUNG_SECONDS: u64 = 60;
/// The part of the whole past which an App a chart draws among the others is named.
const OTHER_SHARE_MIN: f32 = 0.05;
/// The part of the processor, in percent, under which the Mac counts as quiet.
const QUIET_PERCENT: f32 = 5.0;
/// The part of an App's work past which one program did it all, and naming it says nothing new.
const PROGRAM_SHARE_ALL: f32 = 0.99;
/// The longest range whose times read to the second.
pub(crate) const SECONDS_READ_MAX: u64 = 300;
/// The least part of a range without a reading worth a word. A shorter gap hardly moves the mean,
/// and the chart, which breaks its lines there, is too narrow to show where.
const UNREAD_SHARE_MIN: f32 = 0.01;

/// What the page says before a recording's second tick, the first that gives a rate.
pub(crate) fn begun() -> Spoken {
    Spoken {
        headline: "Flightdeck has just started recording".into(),
        lines: vec![vec!["The graph fills in as each second is read.".into()]],
    }
}

/// What the page says of `part`.
pub(crate) fn spoken(part: Part, readings: &Readings) -> Spoken {
    let mut said = match part {
        Part::Network if readings.split != SplitRecorded::Whole => network_apart(readings),
        Part::Processor | Part::Memory | Part::Power | Part::Disk | Part::Network => {
            by_app(part, readings)
        }
        Part::Graphics => graphics(readings),
        Part::Temperature => temperature(readings),
    };
    if let Some(age) = readings.when.young {
        said.lines.truncate(1);
        said.lines.insert(
            0,
            vec![format!(
                "Flightdeck started recording {} ago, and the graph fills in as each second is \
                 read.",
                lasted(age)
            )],
        );
    }
    said
}

/// A chart by App, taken apart.
#[derive(Clone, Copy)]
struct Stack<'a> {
    /// What the whole Mac read.
    value: f32,
    whole: &'a Heard,
    /// The App that read most, none where none read anything.
    leader: Option<&'a Heard>,
    /// The share of the whole that belongs to no App.
    without: f32,
}

impl<'a> Stack<'a> {
    /// None where the time has no reading of the Mac.
    fn of(lines: &'a [Heard]) -> Option<Self> {
        // Over the Mac's own line a chart stacks no App, the other Apps, and then its Apps.
        let [apps @ .., _, no_app, whole] = lines else {
            return None;
        };
        let value = whole.value?;
        let reading = |heard: &Heard| heard.value.unwrap_or(0.0);
        let leader = apps
            .iter()
            .filter(|app| reading(app) > 0.0)
            .max_by(|left, right| reading(left).total_cmp(&reading(right)));
        Some(Self {
            value,
            whole,
            leader,
            without: share(reading(no_app), value),
        })
    }
}

/// Gives each of `others`, the Apps a chart by App draws together and what each used, a line of
/// its own in `lines` where it used enough, the largest first, and leaves the rest of them
/// together. The chart picks its Apps by the whole range, so at one second one it does not name
/// can be the App that used most.
pub(crate) fn others_named<'a>(
    lines: &mut Vec<Heard>,
    others: impl Iterator<Item = (&'a str, f32)>,
) {
    let [apps @ .., together, _no_app, whole] = lines.as_slice() else {
        return;
    };
    let (Some(all), Some(whole)) = (together.value, whole.value) else {
        return;
    };
    let largest = apps.iter().filter_map(|app| app.value).fold(0.0, f32::max);
    let least = (whole * OTHER_SHARE_MIN).min(largest);
    let mut large: Vec<Heard> = others
        .filter(|(_, value)| *value > least)
        .map(|(name, value)| Heard {
            name: name.to_owned(),
            color: together.color,
            value: Some(value),
            facts: LineFacts::default(),
        })
        .collect();
    large.sort_by(|left, right| {
        let value = |heard: &Heard| heard.value.unwrap_or(0.0);
        value(right).total_cmp(&value(left))
    });

    let named: f32 = large.iter().filter_map(|heard| heard.value).sum();
    let place = apps.len();
    // Each is a mean of its own, so together they can pass the layer by a hair.
    lines[place].value = Some((all - named).max(0.0));
    if !large.is_empty() {
        flow::REST.clone_into(&mut lines[place].name);
    }
    lines.splice(place..place, large);
}

/// The App of `lines`, those of a chart by App, that read most, none where none read anything.
pub(crate) fn leader(lines: &[Heard]) -> Option<&str> {
    Some(&Stack::of(lines)?.leader?.name)
}

/// The App that did most of the processor's work and its share, none on a quiet Mac.
pub(crate) fn busiest(lines: &[Heard]) -> Option<(String, f32)> {
    let stack = Stack::of(lines)?;
    let leader = stack.leader.filter(|_| stack.value >= QUIET_PERCENT)?;
    Some((leader.name.clone(), share(leader.value?, stack.value)))
}

fn by_app(part: Part, readings: &Readings) -> Spoken {
    let when = &readings.when.words;
    let was = readings.when.verb("was", "has been");
    let Some(stack) = Stack::of(&readings.lines) else {
        return unread(readings);
    };
    let Stack {
        value,
        whole,
        leader,
        without,
    } = stack;
    let whole_line = whole_line(part, value, readings, whole);

    if part == Part::Memory {
        return memory(leader, whole_line, readings);
    }
    if part == Part::Processor && value < QUIET_PERCENT {
        return Spoken {
            headline: format!("The Mac {was} quiet {when}"),
            lines: vec![whole_line, vec!["No single app used much.".into()]],
        };
    }
    if value == 0.0 {
        let idle = match part {
            Part::Power => "The Mac drew no power".to_owned(),
            Part::Network => format!("The network {was} idle"),
            _ => format!("The disk {was} idle"),
        };
        return Spoken {
            headline: format!("{idle} {when}"),
            lines: Vec::new(),
        };
    }

    let Some(leader) = leader.filter(|_| without <= 0.5) else {
        return of_no_app(part, &stack, readings);
    };
    let led = share(leader.value.unwrap_or(0.0), value);
    let most_of_it = led >= 0.5;
    let [work, used_most, all] = words_of(part);
    let (name, did) = (&leader.name, did(part));
    let led = percent(led);
    let mut about_it = Vec::from_iter(readings.purpose.map(Purpose::sentence));
    let headline = if most_of_it {
        format!("{name} {did} {led} of {work} {when}")
    } else {
        about_it.push(match part {
            // Beside the part of the whole processor that the lists give, that of the work alone
            // would read as another answer to the same question.
            Part::Processor => {
                let used = format_of(part).reading(leader.value);
                format!("It used {used} of the processor, {led} of {all}.")
            }
            _ => format!("It {did} {led} of {all}."),
        });
        format!("{name} {used_most} {when}")
    };
    about_it.extend(of_program(part, readings));
    // Told last, since it names another App, which an "it" after it would be read as.
    about_it.extend(readings.started.clone());
    let about_it = Some(about_it).filter(|said| !said.is_empty());
    Spoken {
        headline,
        lines: about_it.into_iter().chain([whole_line]).collect(),
    }
}

/// What `part` gives an App, how the App that had most of it is told, and what all of it is.
fn words_of(part: Part) -> [&'static str; 3] {
    match part {
        Part::Processor => [
            "the processor's work",
            "used the processor most",
            "the work done",
        ],
        Part::Power => ["the power", "used the most power", "the total"],
        Part::Network => ["the network's data", "used the network most", "the data"],
        _ => ["the disk's data", "used the disk most", "the data"],
    }
}

/// What an App does with `part`.
fn did(part: Part) -> &'static str {
    match part {
        Part::Memory => "held",
        Part::Power => "used",
        Part::Disk | Part::Network => "moved",
        Part::Processor | Part::Graphics | Part::Temperature => "did",
    }
}

/// Which program did most of what the App just spoken of did.
fn of_program(part: Part, readings: &Readings) -> Option<String> {
    let (name, of_app) = readings.program.as_ref()?;
    if *of_app >= PROGRAM_SHARE_ALL {
        return None;
    }
    let (did, of_app) = (did(part), percent(*of_app));
    Some(if name == MAIN_PROGRAM {
        format!("Its main program {did} {of_app} of that.")
    } else {
        format!("Its {name} program {did} {of_app} of that.")
    })
}

/// What the page says where macOS ties most of the part to no App, so none gets the headline.
fn of_no_app(
    part: Part,
    &Stack {
        value,
        whole,
        leader,
        without,
    }: &Stack<'_>,
    readings: &Readings,
) -> Spoken {
    let when = &readings.when;
    let average = if when.second { "" } else { " on average" };
    let (mac, used, of) = match part {
        Part::Processor => ("The Mac", "used", " of its processor"),
        Part::Power => ("The Mac", "drew", ""),
        Part::Network => ("The Mac", "moved", ""),
        _ => ("The disk", "moved", ""),
    };
    let reading = format_of(part).reading(Some(value));
    let headline = match part {
        Part::Network => network_moved(readings, value),
        _ => format!("{mac} {used} {reading}{of}{average}"),
    };
    let mut owners = vec![match leader {
        Some(_) => format!("{} of it belongs to no app.", percent(without)),
        None => "None of it belongs to an app.".into(),
    }];
    if let Some(leader) = leader {
        let led = percent(share(leader.value.unwrap_or(0.0), value));
        owners.push(format!(
            "{} used the most of any app, {led} of it.",
            leader.name
        ));
    }
    if part == Part::Power {
        owners.push(
            "macOS measures the whole Mac, but gives apps only the power their own work used."
                .into(),
        );
    }
    let mut lines = vec![owners];
    // The headline gives the mean already.
    let beside = beside_mean(part, readings, whole, mac);
    lines.extend((!beside.is_empty()).then_some(beside));
    Spoken {
        headline: format!("{headline} {}", when.words),
        lines,
    }
}

fn memory(leader: Option<&Heard>, whole_line: Vec<String>, readings: &Readings) -> Spoken {
    let when = &readings.when;
    let average = if when.second { "" } else { " on average" };
    let mut about_the_mac = whole_line;
    about_the_mac.extend(readings.verdict.map(|level| {
        let said = match level {
            0 => "macOS reports normal memory pressure.",
            1 => "macOS reports a memory pressure warning and asks apps to use less.",
            _ => "macOS reports critical memory pressure and asks apps to use less.",
        };
        said.to_owned()
    }));
    let Some(leader) = leader else {
        return Spoken {
            headline: format!("No single app held much memory {}", when.words),
            lines: vec![about_the_mac],
        };
    };
    let held = Format::Gigabytes.reading(leader.value);
    let mut about_it = Vec::from_iter(readings.purpose.map(Purpose::sentence));
    about_it.push(format!("It held {held}{average}."));
    about_it.extend(of_program(Part::Memory, readings));
    about_it.extend(readings.started.clone());
    Spoken {
        headline: format!("{} held the most memory {}", leader.name, when.words),
        lines: vec![about_it, about_the_mac],
    }
}

/// What the whole Mac received and sent, which adds up to `value` a second: how fast at one second
/// and how much over a range.
fn network_moved(readings: &Readings, value: f32) -> String {
    let when = &readings.when;
    let amount = |way: &Heard| {
        let rate = way.value?;
        Some(if when.second {
            Format::Rate.reading(Some(rate))
        } else {
            decimal_bytes(rate * seconds_f32(way.facts.seconds_read))
        })
    };
    let ways = readings.ways.as_ref();
    let amounts = ways.and_then(|[received, sent]| amount(received).zip(amount(sent)));
    let Some((received, sent)) = amounts else {
        let average = if when.second { "" } else { " on average" };
        let rate = Format::Rate.reading(Some(value));
        return format!("The Mac moved {rate} over the network{average}");
    };
    format!("The Mac received {received} and sent {sent}")
}

/// What the page says of the network over a time the recording does not have the Apps of, or not
/// all along. The part of an App is then one of a shorter time than the whole Mac's, so the
/// headline names none.
fn network_apart(readings: &Readings) -> Spoken {
    let when = &readings.when;
    let whole = readings.lines.last();
    let Some((whole, value)) = whole.and_then(|whole| Some((whole, whole.value?))) else {
        return unread(readings);
    };
    let beside = beside_mean(Part::Network, readings, whole, "It");
    let apps = match readings.split {
        SplitRecorded::Since(began) => {
            let began = at_time(began, when, "at");
            let said = format!("Flightdeck began to record which app it was for {began}.");
            let leader = leader(&readings.lines);
            let most = leader.map(|name| format!("{name} has moved the most since then."));
            std::iter::once(said).chain(most).collect()
        }
        _ => vec!["Flightdeck didn't record which app it was for then.".into()],
    };
    Spoken {
        headline: format!("{} {}", network_moved(readings, value), when.words),
        lines: [beside, apps]
            .into_iter()
            .filter(|said| !said.is_empty())
            .collect(),
    }
}

fn graphics(readings: &Readings) -> Spoken {
    let when = &readings.when;
    let Some((line, value)) = readings
        .lines
        .first()
        .and_then(|line| Some((line, line.value?)))
    else {
        return unread(readings);
    };
    let average = if when.second { "" } else { " on average" };
    let were = when.verb("were", "have been");
    let headline = if value == 0.0 {
        format!("Graphics {were} idle {}", when.words)
    } else {
        let busy = Format::Percent.reading(Some(value));
        format!("Graphics {were} {busy} busy{average} {}", when.words)
    };
    let mut first = Vec::new();
    first.extend(missed(readings, line));
    if value > 0.0 {
        let read = (line, Format::Percent);
        first.extend(peak_sentence(read, when, ("The chip", "")));
    }
    let mut lines = Vec::new();
    lines.extend((!first.is_empty()).then_some(first));
    lines.push(vec![
        "This counts the whole Mac.".into(),
        "Flightdeck doesn't record which app it was for yet.".into(),
    ]);
    Spoken { headline, lines }
}

fn temperature(readings: &Readings) -> Spoken {
    let when = &readings.when;
    // The processor's line draws last, over the graphics'.
    let Some((line, value)) = readings
        .lines
        .last()
        .and_then(|line| Some((line, line.value?)))
    else {
        return unread(readings);
    };
    let degrees = |value: f32| Format::Degrees.reading(Some(value));
    let busy = readings
        .busy
        .iter()
        .map(|(name, led)| format!("{name} did {} of the processor's work.", percent(*led)));

    let (headline, mut first) = if let Some(hottest) = peak((line, Format::Degrees), when) {
        let Peak {
            value: heat, time, ..
        } = hottest;
        let averaged = format!("It averaged {} {}.", degrees(value), when.words);
        match hottest.lasted {
            Some(length) => (
                format!("The processor averaged {heat} for {length} {time}"),
                vec!["That was its highest point on the graph.".into(), averaged],
            ),
            None => (
                format!("The processor reached {heat} {time}"),
                vec![averaged],
            ),
        }
    } else {
        let was = if when.second { "was at" } else { "averaged" };
        let headline = format!("The processor {was} {} {}", degrees(value), when.words);
        (headline, Vec::new())
    };
    first.extend(missed(readings, line));
    first.extend(
        readings
            .fans
            .as_ref()
            .and_then(|fans| fans_said(fans, readings)),
    );
    first.extend(busy);
    let mut lines = vec![first];
    lines.extend(readings.verdict.map(|level| {
        vec![if level == 0 {
            "macOS reports no heat pressure.".to_owned()
        } else {
            "macOS reports heat pressure, so it may slow the Mac down.".to_owned()
        }]
    }));
    Spoken { headline, lines }
}

fn fans_said(fans: &Fans, readings: &Readings) -> Option<String> {
    let value = fans.line.value?;
    if readings.when.second {
        return Some(if value == 0.0 {
            "The fans were off.".into()
        } else {
            format!("The fans were at {}.", Format::Fans.reading(Some(value)))
        });
    }

    let (fast, read) = (fans.seconds_fast, fans.line.facts.seconds_read);
    if fast > 0 && fast < read {
        return Some(format!(
            "The fans were fast for {} of that time.",
            lasted(fast)
        ));
    }
    let whole = missed(readings, &fans.line).is_none();
    let said = match (fast > 0, value > 0.0) {
        (true, _) if whole => "The fans were fast the whole time.",
        (true, _) => "The fans were fast in every reading.",
        (false, true) if whole => "The fans stayed slow.",
        (false, true) => "The fans were slow in every reading.",
        (false, false) if whole => "The fans stayed off.",
        (false, false) => "The fans were off in every reading.",
    };
    Some(said.into())
}

/// What the whole Mac used of `part`, the highest it went, and how much went unread.
fn whole_line(part: Part, value: f32, readings: &Readings, whole: &Heard) -> Vec<String> {
    let when = &readings.when;
    let format = format_of(part);
    let amount = match readings.all {
        Some(all) => format!("{} of its {}", format.short(Some(value)), format.limit(all)),
        None => format.reading(Some(value)),
    };
    let used = match part {
        Part::Processor => format!("The Mac used {amount} of its processor"),
        Part::Memory => format!("The Mac had {amount} in use"),
        Part::Power => format!("The Mac drew {amount}"),
        Part::Network => network_moved(readings, value),
        _ => format!("The disk moved {amount}"),
    };
    if when.second {
        return vec![format!("{used}.")];
    }
    let mut said = vec![match part {
        // It tells of all that was moved and not of a mean.
        Part::Network => format!("{used}."),
        _ => format!("{used} on average."),
    }];
    said.extend(beside_mean(part, readings, whole, "It"));
    said
}

/// What the mean of the whole Mac leaves out, `subject` standing for the Mac: how much went unread
/// and the highest it went.
fn beside_mean(part: Part, readings: &Readings, whole: &Heard, subject: &str) -> Vec<String> {
    let read = (whole, format_of(part));
    let peak = peak_sentence(read, &readings.when, (subject, ""));
    missed(readings, whole).into_iter().chain(peak).collect()
}

/// The highest point the graph draws of a line.
struct Peak {
    value: String,
    /// How long the line stays there, none for one second.
    lasted: Option<String>,
    time: String,
}

/// The highest point of `line`, none where the range is too short to have one apart or the point
/// reads as the average does.
fn peak((line, format): (&Heard, Format), when: &When) -> Option<Peak> {
    let highest = line.facts.highest?;
    if when.second || when.seconds < 2 * highest.seconds {
        return None;
    }
    let value = format.reading(Some(highest.value));
    // A line this steady stands no higher there than the average the words give beside it.
    if value == format.reading(line.value) {
        return None;
    }
    if highest.seconds == 1 {
        return Some(Peak {
            value,
            lasted: None,
            time: at_time(highest.second, when, "at"),
        });
    }
    let length = lasted(highest.level_seconds);
    let length = match length.strip_prefix("1 ") {
        Some(unit) => format!("one {unit}"),
        None => length,
    };
    Some(Peak {
        value,
        lasted: Some(length),
        time: around_time(highest.second, when),
    })
}

/// The highest point of a line as a sentence, none where `peak` gives none. One second is what
/// `subject` reached. As many seconds across two points can average more than a point of several,
/// so such a point is the peak of the graph and not of the range, and `moved` says which way where
/// the graph draws both.
fn peak_sentence(
    read: (&Heard, Format),
    when: &When,
    (subject, moved): (&str, &str),
) -> Option<String> {
    let Peak {
        value,
        lasted,
        time,
    } = peak(read, when)?;
    Some(match lasted {
        Some(length) => format!("The graph peaks at {value}{moved} for {length} {time}."),
        None => format!("{subject} reached {value} {time}."),
    })
}

/// How much of the time has no reading, said before a peak so a narrow window still has room for
/// it, none where that is too little to matter.
fn missed(readings: &Readings, line: &Heard) -> Option<String> {
    let when = &readings.when;
    let unread = when.seconds.saturating_sub(line.facts.seconds_read);
    let part = seconds_f32(unread) / seconds_f32(when.seconds.max(1));
    let matters = unread > 1 && part >= UNREAD_SHARE_MIN;
    (matters && !when.second)
        .then(|| format!("There is no reading for {} of that time.", lasted(unread)))
}

/// What the whole Mac or the App singled out used, beside the title of the module that splits it,
/// and when.
pub(crate) fn flow_note(format: Format, whole: Option<f32>, when: &When) -> [String; 2] {
    let Some(whole) = whole else {
        return Default::default();
    };
    let average = if when.second { "" } else { "average " };
    let reading = format.reading(Some(whole));
    [format!("{average}{reading}"), when.words.clone()]
}

fn unread(readings: &Readings) -> Spoken {
    let was = readings.when.verb("was", "has been");
    Spoken {
        headline: format!("Nothing {was} recorded {}", readings.when.words),
        lines: vec![vec![
            "There is no reading for this time, which is not the same as zero.".into(),
        ]],
    }
}

pub(crate) fn format_of(part: Part) -> Format {
    let Some(graph) = shipped().graphs.graph(part.chart()) else {
        unreachable!("each part has a graph");
    };
    graph.format()
}

/// "around 09:06", the minute closest to `second`, where a reader of the axis looks for it, and no
/// minute the range has not reached. A range short enough to read seconds gives the second.
fn around_time(second: u64, when: &When) -> String {
    let closest = if when.seconds <= SECONDS_READ_MAX {
        second
    } else {
        (second + 30).min(when.last)
    };
    at_time(closest, when, "around")
}

/// "at 09:06", with the day where a reader would take it for another.
fn at_time(second: u64, when: &When, word: &str) -> String {
    let seconds = when.seconds <= SECONDS_READ_MAX;
    let time = clock(second, seconds);
    match crate::chart_axes::other_day(second, when.day) {
        Some(day) => format!("{word} {time} on {day}"),
        None => format!("{word} {time}"),
    }
}

/// `part` of a whole, as a person says it. A part that rounds to none or to all is neither.
fn percent(part: f32) -> String {
    let percent = part * 100.0;
    if percent >= 99.5 {
        return "almost all".into();
    }
    if percent < 1.0 {
        return "under 1%".into();
    }
    format!("{percent:.0}%")
}

/// How long `seconds` are, in the unit a person would give it.
pub(crate) fn lasted(seconds: u64) -> String {
    let (count, unit) = if seconds < 90 && seconds != 60 {
        (seconds.to_string(), "second")
    } else if seconds < 5_400 && seconds != 3_600 {
        // Rounds to the nearest minute.
        (((seconds + 30) / 60).to_string(), "minute")
    } else if seconds < 2 * 86_400 {
        // Rounds to the nearest tenth of an hour.
        (tenths((seconds + 180) / 360), "hour")
    } else {
        (tenths((seconds + 4_320) / 8_640), "day")
    };
    let plural = if count == "1" { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

fn tenths(count: u64) -> String {
    match count % 10 {
        0 => (count / 10).to_string(),
        tenth => format!("{}.{tenth}", count / 10),
    }
}

/// `text` with its first letter large.
pub(crate) fn capitalized(text: &str) -> String {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
#[path = "live_simple_tests.rs"]
mod tests;
