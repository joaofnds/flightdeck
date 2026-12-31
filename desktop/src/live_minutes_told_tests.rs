//! Goal: a graph of the menu bar that goes on by what the recorder told draws the same as one that
//! reads the files, and leaves them alone wherever it can.
//! Method: each test records a Mac, hears of each second as the app does, reads the graphs of a
//! choice, and reads them on with the files out of reach.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use collector::files::told::{Apps, Cores, LINE_APPS_MAX, Readings};
use recording_files::directory::Directory;
use recording_files::retention::{Clock, ClockReading, RetentionPeriod};
use recording_files::stated::Writing;
use recording_files::work::WorkSum;

use super::*;
use crate::data::Panel;
use crate::live_projection::files_projection::AppColors;
use crate::live_projection::files_projection::tests::recording_path;
use crate::menu_bar_choice::{Choice, Form, GraphTime, Paint, Reading};
use crate::menu_bar_graph::{GraphReader, Wanted};
use crate::menu_bar_recent::Recent;
use crate::menu_bar_recent::tests::readings;

const FIRST: u64 = 1_796_119_200;
/// More seconds than the minute's graph draws from.
const SPAN: u64 = 120;
/// How often the graph is drawn.
const STEP: u64 = 5;
const CORE_NS: u64 = 1_000_000_000;
/// The work of an App large enough to draw on this Mac of four cores.
const LARGE_NS: u64 = CORE_NS / 5;
/// One App more than a line tells of.
const MANY: [&str; LINE_APPS_MAX + 1] = [
    "Builder", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L",
];

/// A Mac that is recorded, and what the app hears of it.
struct Recorded {
    path: PathBuf,
    writing: Writing,
    work: WorkSum,
    recent: Recent,
    end: u64,
}

impl Recorded {
    fn new(label: &str) -> Self {
        let path = recording_path(label);
        Self {
            writing: writing(&path, 1),
            path,
            work: WorkSum::new(),
            recent: Recent::default(),
            end: FIRST,
        }
    }

    /// The same with another recorder, which counts its ticks from the first again.
    fn started_again(self) -> Self {
        // One recorder writes at a time.
        drop(self.writing);
        Self {
            writing: writing(&self.path, 2),
            recent: Recent::default(),
            ..self
        }
    }

    /// Two minutes in which Builder worked on a core all along.
    fn two_minutes(label: &str) -> Self {
        let mut recorded = Self::new(label);
        recorded.record(SPAN, builder);
        recorded
    }

    /// Records `seconds` more, in which `apps` gives what each App worked.
    fn record(&mut self, seconds: u64, apps: impl Fn(u64) -> Vec<(&'static str, u64)>) {
        for _ in 0..seconds {
            let second = self.end - FIRST;
            self.write(&apps(second));
            self.hear();
        }
    }

    fn write(&mut self, apps: &[(&str, u64)]) {
        let second = self.end - FIRST;
        self.state(&format!("second {}", self.end));
        for core in 0..4 {
            self.state(&format!(
                "reading cpu_user_ticks.{core} {}",
                20 + second % 7
            ));
            self.state(&format!("reading cpu_system_ticks.{core} 5"));
            self.state(&format!("reading cpu_nice_ticks.{core} 0"));
            self.state(&format!("reading cpu_idle_ticks.{core} 75"));
        }
        let float = |value: u64| f64::from(u32::try_from(value).unwrap()).to_bits();
        for (reading, value) in [
            ("cpu_celsius", float(40 + second % 5)),
            ("fan_rpm.0", float(1_300 + second)),
            ("power_watts", float(9 + second % 3)),
            ("memory_total_bytes", 48 << 30),
            ("memory_wired_bytes", (3 << 30) + second),
            ("memory_compressed_bytes", 1 << 30),
            ("memory_anonymous_bytes", 9 << 30),
            ("memory_purgeable_bytes", 1 << 20),
            ("gpu_state_active_ns.0", 1_000_000 * second),
            ("battery_charge_current", 100 - second % 9),
            ("battery_charge_maximum", 100),
            ("interface_received_bytes.0", 5_000 * second),
            ("interface_sent_bytes.0", 3_000 * second),
            ("disks_scan_state", 0),
            ("disk_failed.0", 0),
            ("disk_read_bytes.0", 7_000 * second),
            ("disk_written_bytes.0", 2_000 * second),
        ] {
            self.state(&format!("reading {reading} {value}"));
        }
        for (process, (app, ns)) in (1..).zip(apps) {
            self.state(&format!("process {process} {app} /Applications/{app}.app"));
            self.state(&format!("usage user_ns {ns}"));
        }
        self.writing.second_end().unwrap();
        self.end += 1;
    }

    fn state(&mut self, statement: &str) {
        self.writing.state(statement).unwrap();
    }

    /// Has the app hear of the second written last, as the recorder tells it.
    fn hear(&mut self) {
        let second = self.writing.written();
        let readings = Readings::of(second);
        self.recent
            .take(Duration::from_secs(readings.tick), &readings);
        self.recent.take_cores(&Cores::of(second));
        let programs = self.writing.programs();
        for apps in Apps::of(second, &programs, &mut self.work) {
            self.recent.take_apps(&apps);
        }
    }

    /// Has the recording let go of all but its last minute, as the user may choose.
    fn keeps_a_minute(&self) {
        let root = Directory::open(&self.path).unwrap();
        let minute = RetentionPeriod::from_seconds(60).unwrap();
        minute.write(&root).unwrap();
        let now_ns = (self.end - FIRST) * 1_000_000_000;
        let now = ClockReading {
            boot: 1,
            continuous_ns: now_ns,
            wall_ns: now_ns,
        };
        Clock::started_at(&now).write(&root).unwrap();
    }

    fn reader(&self, choice: &Choice) -> GraphReader {
        let wanted = Wanted::of(choice).unwrap();
        GraphReader::new(self.path.clone(), AppColors::default(), wanted)
    }

    /// The graphs `reader` reads now, on by what was told where it can.
    fn read(&self, reader: &mut GraphReader) -> Option<Vec<Panel>> {
        let tick = self.writing.written().tick.tick;
        let told = self.recent.last(tick, reader.told_seconds());
        self.read_by(reader, &told)
    }

    /// The graphs `reader` reads now from the files alone.
    fn read_files(&self, reader: &mut GraphReader) -> Vec<Panel> {
        self.read_by(reader, &[]).unwrap()
    }

    fn read_by(&self, reader: &mut GraphReader, told: &[WholeSecond]) -> Option<Vec<Panel>> {
        let read = reader.read(self.end, told).ok()??;
        let panels = read.panels.into_iter();
        Some(panels.filter_map(|(_, panel)| panel).map(drawn).collect())
    }

    /// The graphs `reader` reads on now while the files are out of reach, none where it needs them.
    /// How long the recording keeps them stays there to read.
    fn read_on(&self, reader: &mut GraphReader) -> Option<Vec<Panel>> {
        let away = self.path.with_extension("away");
        std::fs::rename(&self.path, &away).unwrap();
        std::fs::create_dir(&self.path).unwrap();
        for kept in ["period", "clock"].map(Path::new) {
            if away.join(kept).exists() {
                std::fs::copy(away.join(kept), self.path.join(kept)).unwrap();
            }
        }

        let read = self.read(reader);

        std::fs::remove_dir_all(&self.path).unwrap();
        std::fs::rename(&away, &self.path).unwrap();
        read
    }
}

fn writing(path: &Path, run: u128) -> Writing {
    let mut writing = Writing::open(path, run).unwrap();
    writing.state("cpus 2 2").unwrap();
    writing
}

fn builder(_: u64) -> Vec<(&'static str, u64)> {
    vec![("Builder", CORE_NS)]
}

/// The number of Apps of `panel` that have a layer.
fn layers(panel: &Panel) -> usize {
    let lines = panel.lines.iter();
    lines.filter(|line| line.legend_id.is_some()).count()
}

/// Has a reader go on over a minute and a half by what was told and another by the files, in which
/// the Apps work what `apps` gives, and asserts that they draw the same each time.
fn goes_on_as_the_files_have_it(
    label: &str,
    choice: &Choice,
    apps: impl Fn(u64) -> Vec<(&'static str, u64)>,
) -> Vec<Panel> {
    let mut recorded = Recorded::new(label);
    recorded.record(SPAN, &apps);
    let [mut on, mut by_files] = [recorded.reader(choice), recorded.reader(choice)];
    let mut last = recorded.read(&mut on).unwrap();
    recorded.read_files(&mut by_files);
    for _ in 0..18 {
        recorded.record(STEP, &apps);

        let Some(told) = recorded.read_on(&mut on) else {
            panic!(
                "the draw at second {} needs the files",
                recorded.end - FIRST
            );
        };

        assert_eq!(told, recorded.read_files(&mut by_files));
        last = told;
    }
    last
}

/// `panel` without what names its readings, the run and the part of a file, which only the files
/// give and the menu bar has no use for.
fn drawn(mut panel: Panel) -> Panel {
    panel.places = None;
    for line in &mut panel.lines {
        let Some(extremes) = &line.extremes else {
            continue;
        };
        let highs = (0..line.values.len()).map(|index| {
            let mut high = extremes.at(index)?;
            high.peak.run = [0; 16];
            high.peak.part = 0;
            Some(high)
        });
        line.extremes = Some(highs.collect());
    }
    panel.reach = panel
        .reach
        .map(|reach| Arc::new(drawn(Arc::unwrap_or_clone(reach))));
    panel
}

/// A choice that shows `reading` as a graph in `paint`, and nothing else.
fn graph(reading: Reading, paint: Paint) -> Choice {
    let mut choice = Choice::of_kept(&serde_json::json!({"readings": []}));
    let one = choice.of_mut(reading);
    one.toggle(Form::Graph);
    one.paint = paint;
    choice
}

#[test]
fn apps_that_grow_and_shrink_are_drawn_as_the_files_have_them() {
    // Fader falls to the least the recorder tells apart, and keeps its layer while the minute
    // holds a second it worked in.
    let apps = |second| {
        let burst = if (90..100).contains(&second) || (150..160).contains(&second) {
            2 * CORE_NS
        } else {
            0
        };
        let fader = if second < 130 { CORE_NS } else { CORE_NS / 100 };
        vec![("Builder", CORE_NS), ("Burst", burst), ("Fader", fader)]
    };

    let last = goes_on_as_the_files_have_it("told-drawn", &Choice::default(), apps);

    assert_eq!(layers(&last[0]), 3);
}

#[test]
fn an_app_too_small_to_draw_needs_no_name() {
    // A Mac starts small tools all the time, whose names the files alone have. Spark is large for
    // one second and Tool works all along, and neither fills a point.
    let apps = |second| {
        let mut apps = builder(second);
        if second == SPAN + 7 {
            apps.push(("Spark", CORE_NS / 10));
        }
        if second > SPAN {
            apps.push(("Tool", CORE_NS / 100));
        }
        apps
    };

    let last = goes_on_as_the_files_have_it("told-small", &Choice::default(), apps);

    assert_eq!(layers(&last[0]), 1);
}

#[test]
fn an_app_large_enough_to_draw_only_over_many_draws_has_a_layer() {
    let apps = |second| {
        let mut apps = builder(second);
        if second > SPAN && second % STEP == 0 {
            apps.push(("Beat", CORE_NS / 10));
        }
        apps
    };
    let mut recorded = Recorded::two_minutes("told-grows");
    let choice = Choice::default();
    let [mut on, mut by_files] = [recorded.reader(&choice), recorded.reader(&choice)];
    let mut last = [(); 2].map(|()| Vec::new());
    for _ in 0..9 {
        last = [
            recorded.read(&mut on).unwrap(),
            recorded.read_files(&mut by_files),
        ];
        recorded.record(STEP, apps);
    }

    let [told, read] = last;
    assert_eq!(layers(&told[0]), 2);
    assert_eq!(told, read);
}

#[test]
fn more_apps_than_a_line_tells_of_each_have_a_layer() {
    let apps = |_| MANY.map(|app| (app, LARGE_NS)).to_vec();

    let last = goes_on_as_the_files_have_it("told-many", &Choice::default(), apps);

    assert_eq!(layers(&last[0]), MANY.len());
}

mod a_reading_of_the_whole_mac_is_drawn_as_the_files_have_it {
    use super::*;

    fn draws_the_same(reading: Reading) {
        let choice = graph(reading, Paint::Ink);

        let last = goes_on_as_the_files_have_it(&format!("told-{reading:?}"), &choice, builder);

        let values = last[0].lines.iter().flat_map(|line| &line.values);
        assert!(values.flatten().any(|value| *value > 0.0));
    }

    #[test]
    fn for_the_processor() {
        draws_the_same(Reading::Processor);
    }

    #[test]
    fn for_the_memory() {
        draws_the_same(Reading::Memory);
    }

    #[test]
    fn for_the_graphics() {
        draws_the_same(Reading::Graphics);
    }

    #[test]
    fn for_the_temperature() {
        draws_the_same(Reading::Temperature);
    }

    #[test]
    fn for_the_fans() {
        draws_the_same(Reading::Fans);
    }

    #[test]
    fn for_the_power() {
        draws_the_same(Reading::Power);
    }

    #[test]
    fn for_the_disk() {
        draws_the_same(Reading::Disk);
    }

    #[test]
    fn for_the_network() {
        draws_the_same(Reading::Network);
    }

    #[test]
    fn for_the_battery() {
        draws_the_same(Reading::Battery);
    }
}

#[test]
fn a_graph_drawn_again_before_the_next_second_needs_no_files() {
    let recorded = Recorded::two_minutes("told-again");
    let mut reader = recorded.reader(&Choice::default());
    let first = recorded.read(&mut reader);

    assert_eq!(recorded.read_on(&mut reader), first);
}

#[test]
fn a_second_older_than_the_retention_period_is_gone() {
    let mut recorded = Recorded::two_minutes("told-retained");
    let mut choice = graph(Reading::Memory, Paint::Ink);
    choice.graph_time = GraphTime::FiveMinutes;
    let mut reader = recorded.reader(&choice);
    recorded.read(&mut reader).unwrap();
    recorded.keeps_a_minute();
    recorded.record(STEP, builder);

    let read = recorded.read(&mut reader).unwrap();

    let wired = &read[0].reached().lines[0].values;
    assert_eq!(wired.iter().flatten().count(), 60);
}

#[test]
fn an_app_is_as_large_as_it_worked_in_the_time_of_its_tick() {
    // A tick after a late one covers less than a second.
    let least = Least {
        second_ns: 1e8,
        sum_ns: 0.0,
    };
    let app = AppHash(7);
    let worked = |elapsed_ns| {
        let apps = Worked {
            tick: 1,
            elapsed_ns,
            told_apart: 1,
            apps: vec![(app, 80_000_000)],
            others_ns: 0,
        };
        let readings = readings(1, &[]);
        least.reached(&[WholeSecond { readings, apps }]).count()
    };

    assert_eq!([worked(700_000_000), worked(1_000_000_000)], [1, 0]);
}

#[test]
fn a_graph_takes_the_seconds_in_its_reach() {
    let told = [1, 2, 3, 4].map(|tick| WholeSecond {
        readings: readings(tick, &[]),
        apps: Worked {
            tick,
            elapsed_ns: CORE_NS,
            told_apart: 0,
            apps: Vec::new(),
            others_ns: 0,
        },
    });

    let ticks =
        |told: &[WholeSecond]| -> Vec<_> { told.iter().map(|one| one.readings.tick).collect() };
    assert_eq!(ticks(newest(&told, 3)), [2, 3, 4]);
    assert_eq!(ticks(newest(&told, 9)), [1, 2, 3, 4]);
}

mod the_files_are_read {
    use super::*;

    /// Whether a reader that read `recorded` so far needs the files again after `later`, and once
    /// it read them also at the draw after that, before which Builder works on.
    fn needs_files(
        mut recorded: Recorded,
        choice: &Choice,
        later: impl FnOnce(&mut Recorded),
    ) -> [bool; 2] {
        let mut reader = recorded.reader(choice);
        recorded.read(&mut reader).unwrap();
        later(&mut recorded);
        let first = recorded.read_on(&mut reader).is_none();
        recorded.read(&mut reader).unwrap();
        recorded.record(STEP, builder);
        [first, recorded.read_on(&mut reader).is_none()]
    }

    #[test]
    fn before_the_first_draw() {
        let recorded = Recorded::two_minutes("told-first");
        let mut reader = recorded.reader(&Choice::default());

        assert_eq!(recorded.read_on(&mut reader), None);
    }

    #[test]
    fn once_for_a_second_the_app_never_heard_of() {
        // A pipe that is full takes no line.
        let recorded = Recorded::two_minutes("told-lost");

        let needs = needs_files(recorded, &Choice::default(), |recorded| {
            recorded.write(&builder(0));
            recorded.record(STEP, builder);
        });

        assert_eq!(needs, [true, false]);
    }

    #[test]
    fn after_a_recorder_started_again_and_counted_to_the_same_tick() {
        let mut recorded = Recorded::new("told-restarted");
        recorded.record(STEP, builder);
        let mut reader = recorded.reader(&Choice::default());
        recorded.read(&mut reader).unwrap();

        let mut recorded = recorded.started_again();
        recorded.record(2 * STEP, builder);

        assert_eq!(recorded.read_on(&mut reader), None);
    }

    #[test]
    fn once_for_an_app_new_and_large_enough_to_draw() {
        let recorded = Recorded::two_minutes("told-new");

        let needs = needs_files(recorded, &Choice::default(), |recorded| {
            recorded.record(STEP, |_| vec![("Builder", CORE_NS), ("New", CORE_NS)]);
        });

        assert_eq!(needs, [true, false]);
    }

    #[test]
    fn once_for_an_app_older_than_the_recording_keeps() {
        // The user widens the graph, which has it read by another reader.
        let mut recorded = Recorded::new("told-older");
        recorded.record(SPAN, |_| vec![("Builder", CORE_NS), ("Gone", CORE_NS)]);
        recorded.record(90, builder);
        recorded.keeps_a_minute();
        let mut choice = Choice::default();
        choice.graph_time = GraphTime::FiveMinutes;

        let needs = needs_files(recorded, &choice, |recorded| recorded.record(STEP, builder));

        assert_eq!(needs, [false, false]);
    }

    #[test]
    fn at_each_draw_for_a_reading_the_recorder_does_not_tell_by_app() {
        let recorded = Recorded::two_minutes("told-by-app");
        let choice = graph(Reading::Memory, Paint::Apps);

        let needs = needs_files(recorded, &choice, |recorded| recorded.record(STEP, builder));

        assert_eq!(needs, [true, true]);
    }
}
