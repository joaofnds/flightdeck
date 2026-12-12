use std::sync::Arc;

use gpui::{Modifiers, MouseButton, TestAppContext, px};
use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Absence, Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, ENERGY_NJ, PROCESS_READINGS,
    ProcessIdentity, RESIDENT_BYTES, Second, SecondProcess, USER_NS, Usage,
};
use serde_json::json;

use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit, accepted_snapshot};
use crate::live_projection::files_projection::tests::{appender_start, tick_at};
use crate::live_source::{Snapshot, Update, app_key_bytes_hex};

#[path = "live_overview_app_history_input_tests.rs"]
mod overview_history;

/// An App by the program its one process runs: the executable's name, and the path of its
/// bundle, none for an App of a bare executable.
type Owner = (&'static str, Option<&'static str>);

/// What an App's one process read in a tick: its CPU time, its resident memory, the energy it
/// spent, and the bytes it read from disk, none where macOS refused its disk reads.
#[derive(Clone, Copy)]
struct Reads {
    user_ns: i64,
    resident_bytes: i64,
    energy_nj: i64,
    disk_read_bytes: Option<i64>,
}

const STEADY: Owner = ("steady", Some("/Applications/Steady.app"));
const SURGE: Owner = ("surge", Some("/Applications/Surge.app"));

/// Half a core, half a GiB, half a watt and half a megabyte a second.
const STEADY_READS: Reads = Reads {
    user_ns: 500_000_000,
    resident_bytes: 1 << 29,
    energy_nj: 500_000_000,
    disk_read_bytes: Some(500_000),
};

/// Two cores, two GiB, two watts and two megabytes a second.
const SURGE_READS: Reads = Reads {
    user_ns: 2_000_000_000,
    resident_bytes: 1 << 31,
    energy_nj: 2_000_000_000,
    disk_read_bytes: Some(2_000_000),
};

/// Steady in each of six ticks ending the second before the window opens, and Surge in the
/// newest tick alone, so the newest second ranks Surge first and the second before it Steady
/// alone.
const SURGING_LAST: [&[(Owner, Reads)]; 6] = [
    &[(STEADY, STEADY_READS)],
    &[(STEADY, STEADY_READS)],
    &[(STEADY, STEADY_READS)],
    &[(STEADY, STEADY_READS)],
    &[(STEADY, STEADY_READS)],
    &[(STEADY, STEADY_READS), (SURGE, SURGE_READS)],
];

#[gpui::test]
fn a_rank_link_shows_the_second_it_names_though_a_plot_lands_under_the_pointer(
    cx: &mut TestAppContext,
) {
    // Goal: a click on a Top apps row opens the App's page at the second the row names, though
    // the page it opens lays a chart under the pointer, which did not move onto that chart.
    // Method: open Overview over three seconds of every reading in a window whose Apps page lays
    // a chart where Overview lays its CPU ranking, click the App the ranking leads with, then
    // read the second the page asks for and the second the App's CPU chart shows.
    let mut harness = InputHarness::setup_route(cx, "overview");
    harness.driver.resize_window(1536.0, 2600.0);
    harness.driver.draw_next_frame();
    let ranked = harness.driver.ranked_cpu_selector();

    harness.driver.click_ranked_app(ranked);

    assert_eq!(harness.driver.requested_second(), Some(OPENED_SECOND - 1));
    let (shown, _) = harness.driver.chart_accessibility_reading("live-app-cpu");
    assert_eq!(shown, Some(OPENED_SECOND - 1));
    harness.teardown();
}

macro_rules! top_apps_cases {
    ($($name:ident, $route:literal, [$($ranked:literal),+];)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: the page's Top apps cards rank the Apps by the readings of the newest second,
            // each in its card's unit.
            // Method: open the page over Steady in six seconds and Surge in the newest alone, and
            // look for Surge's row in each card the page shows.
            let mut harness = open_ranked(cx, $route, &SURGING_LAST);

            $(assert!(harness.driver.reading_is_visible($ranked), $ranked);)+
            harness.teardown();
        }
    )*};
}

top_apps_cases! {
    the_cpu_page_ranks_the_apps_by_cpu, "cpu", ["ranking:CPU:Surge:200.0%"];
    the_memory_page_ranks_the_apps_by_resident_memory, "memory",
        ["ranking:Resident memory:Surge:2 GiB"];
    the_energy_page_ranks_the_apps_by_power, "energy", ["ranking:Process power:Surge:2 W"];
    the_overview_ranks_the_apps_by_each_measure, "overview", [
        "ranking:CPU:Surge:200.0%",
        "ranking:Resident memory:Surge:2 GiB",
        "ranking:Process power:Surge:2 W"
    ];
}

macro_rules! hovered_top_apps_cases {
    ($($name:ident, $route:literal, $plot:literal, $hovered:literal, $newest:literal;)*) => {$(
        #[gpui::test]
        fn $name(cx: &mut TestAppContext) {
            // Goal: a hover on the page's chart ranks the Apps of the hovered second in its Top
            // apps card, and leaving the chart ranks the newest second's again.
            // Method: open the page over Steady in six seconds and Surge in the newest alone,
            // hover the second before the newest, which Steady alone read, look for each App's
            // row, then leave for the sidebar and look again.
            let mut harness = open_ranked(cx, $route, &SURGING_LAST);
            harness.driver.hover_previous_second_on($plot);

            assert!(harness.driver.reading_is_visible($hovered));
            assert!(!harness.driver.reading_is_visible($newest));
            harness.driver.leave_plot($plot, PlotExit::Sidebar);
            assert!(harness.driver.reading_is_visible($newest));
            harness.teardown();
        }
    )*};
}

hovered_top_apps_cases! {
    a_memory_hover_ranks_the_hovered_second_and_its_exit_the_newest, "memory",
        "live-memory-plot", "ranking:Resident memory:Steady:512 MiB",
        "ranking:Resident memory:Surge:2 GiB";
    an_energy_hover_ranks_the_hovered_second_and_its_exit_the_newest, "energy",
        "live-energy-plot", "ranking:Process power:Steady:500 mW",
        "ranking:Process power:Surge:2 W";
}

#[gpui::test]
fn an_arrow_step_ranks_the_apps_of_the_second_stepped_to(cx: &mut TestAppContext) {
    // Goal: an arrow step on a chart ranks the Apps of the second it steps to in the Top apps
    // cards, as a hover of that second does.
    // Method: open Overview over Steady in six seconds and Surge in the newest alone, focus its
    // CPU chart and step left to the second before the newest, which Steady alone read, and
    // look for each App's CPU row.
    let mut harness = open_ranked(cx, "overview", &SURGING_LAST);

    harness.driver.step_left_on("live-cpu-plot");

    assert!(
        harness
            .driver
            .reading_is_visible("ranking:CPU:Steady:50.0%")
    );
    assert!(
        !harness
            .driver
            .reading_is_visible("ranking:CPU:Surge:200.0%")
    );
    harness.teardown();
}

#[gpui::test]
fn a_ranking_whose_apps_all_lack_a_reading_says_how_many_are_unavailable(cx: &mut TestAppContext) {
    // Goal: Top apps tells unknown readings apart from no activity, so Apps without a reading
    // read unavailable rather than idle.
    // Method: open Overview over two Apps whose disk reads macOS refused in every second, and
    // read the Disk I/O ranking's empty state.
    let unread = Reads {
        disk_read_bytes: None,
        ..STEADY_READS
    };

    let mut harness = open_ranked(
        cx,
        "overview",
        &three_seconds_of(&[(STEADY, unread), (SURGE, unread)]),
    );

    assert!(
        harness
            .driver
            .reading_is_visible("ranking-empty:Disk I/O:Unavailable for 2 apps.")
    );
    harness.teardown();
}

#[gpui::test]
fn a_ranking_names_one_app_without_a_reading_in_the_singular(cx: &mut TestAppContext) {
    // Goal: the unavailable count reads as English for one App.
    // Method: open Overview over one App whose disk reads macOS refused in every second, and
    // read the Disk I/O ranking's empty state.
    let unread = Reads {
        disk_read_bytes: None,
        ..STEADY_READS
    };

    let mut harness = open_ranked(cx, "overview", &three_seconds_of(&[(STEADY, unread)]));

    assert!(
        harness
            .driver
            .reading_is_visible("ranking-empty:Disk I/O:Unavailable for 1 app.")
    );
    harness.teardown();
}

#[gpui::test]
fn a_ranking_with_no_apps_says_no_app_has_a_reading(cx: &mut TestAppContext) {
    // Goal: a second at which no App ran keeps its own empty state.
    // Method: open Overview over seconds that hold no process, and read the Disk I/O ranking's
    // empty state.
    let mut harness = open_ranked(cx, "overview", &three_seconds_of(&[]));

    assert!(
        harness
            .driver
            .reading_is_visible("ranking-empty:Disk I/O:No active app readings.")
    );
    harness.teardown();
}

#[gpui::test]
fn ranking_cells_compare_unequal_amounts_with_proportional_fills(cx: &mut TestAppContext) {
    // Goal: each row's bar fills its track in proportion to the App's reading against the
    // first row's.
    // Method: open Overview over Steady at 80% CPU and Surge at 20%, and measure each CPU row's
    // fill against its track.
    let mut harness = open_cpu_ranked(cx, [800_000_000, 200_000_000]);

    harness.driver.assert_ranked_fill(STEADY, 1.0);
    harness.driver.assert_ranked_fill(SURGE, 0.25);
    harness.teardown();
}

#[gpui::test]
fn ranking_cells_keep_measured_zero_fills_empty(cx: &mut TestAppContext) {
    // Goal: Apps that measured no CPU fill none of their bars, rather than a bar compared with
    // nothing.
    // Method: open Overview over Steady and Surge at no CPU, and measure each CPU row's fill
    // against its track.
    let mut harness = open_cpu_ranked(cx, [0, 0]);

    harness.driver.assert_ranked_fill(STEADY, 0.0);
    harness.driver.assert_ranked_fill(SURGE, 0.0);
    harness.teardown();
}

#[gpui::test]
fn ranked_metric_help_explains_the_measured_quantity(cx: &mut TestAppContext) {
    // Goal: the CPU card's help says what its readings measure.
    // Method: open Overview over two Apps, rest the pointer on the CPU card's help control past
    // its tooltip's delay, and look for the tooltip.
    let mut harness = open_ranked(cx, "overview", &SURGING_LAST);

    harness.driver.hover_ranked_help();

    assert!(harness.driver.reading_is_visible(
        "One-core CPU time divided by the captured continuous interval. Known subtotals \
         exclude unavailable members; zero is a measured reading."
    ));
    harness.teardown();
}

#[gpui::test]
fn a_held_seconds_rank_link_opens_its_app_at_that_second_from_the_keyboard(
    cx: &mut TestAppContext,
) {
    // Goal: Return on a Top apps row of a held second opens the App's page at that second, as a
    // click on it does.
    // Method: open Energy over Steady in six seconds and Surge in the newest alone, step its
    // chart left and press Return to hold the second before the newest, focus Steady's power row
    // with a right press, which opens nothing, press Return, and read the page and second the
    // window shows.
    let mut harness = open_ranked(cx, "energy", &SURGING_LAST);
    harness.driver.step_left_on("live-energy-plot");
    harness.driver.press("enter");

    harness
        .driver
        .activate_ranked_app_with_keyboard("ranking:Process power:Steady:500 mW");

    harness
        .driver
        .assert_app_opened(STEADY.1.unwrap().as_bytes(), OPENED_SECOND - 2);
    harness.teardown();
}

#[gpui::test]
fn resident_history_and_rankings_share_a_wide_row_and_stack_in_a_narrow_view(
    cx: &mut TestAppContext,
) {
    // Goal: the Memory page's chart by App and its ranking share a row in a wide window and
    // stack in a narrow one.
    // Method: open Memory over two Apps, compare the chart's plot and Surge's row at 1320 and
    // at 620 points wide.
    let mut harness = open_ranked(cx, "memory", &SURGING_LAST);
    harness.driver.assert_resident_attribution_layout(false);

    harness.driver.resize_window(620.0, 5000.0);

    harness.driver.assert_resident_attribution_layout(true);
    harness.teardown();
}

#[gpui::test]
fn apps_of_one_name_have_independent_legend_toggles(cx: &mut TestAppContext) {
    // Goal: Apps that share a name, two bundles of one name in two folders and an executable of
    // that name, each keep a legend switch of their own on the chart by App.
    // Method: open Memory over the three Apps, Foo of /A first, then Foo of /B and the executable
    // Foo, whose lines the chart numbers apart, and hide and show each through its legend.
    let mut harness = open_ranked(cx, "memory", &three_seconds_of(&SAME_NAMED));

    harness.driver.click_resident_legend(FOO_LEGENDS[1]);

    assert_eq!(
        harness
            .driver
            .resident_legends_hidden(["Foo", "Foo (2)", "Foo (3)"]),
        [false, true, false]
    );
    harness.driver.click_resident_legend(FOO_LEGENDS[2]);
    harness.driver.click_resident_legend(FOO_LEGENDS[1]);
    assert_eq!(
        harness
            .driver
            .resident_legends_hidden(["Foo", "Foo (2)", "Foo (3)"]),
        [false, false, true]
    );
    harness.teardown();
}

#[gpui::test]
fn resident_legend_switches_toggle_independently_from_the_keyboard(cx: &mut TestAppContext) {
    // Goal: Space and Return on a legend switch hide and show its App alone.
    // Method: open Memory over Steady and Surge, release Space on Steady's switch, Return on
    // Surge's, then Space on Steady's again, reading which Apps are hidden after each.
    let mut harness = open_ranked(
        cx,
        "memory",
        &three_seconds_of(&[(STEADY, STEADY_READS), (SURGE, SURGE_READS)]),
    );
    harness.driver.focus_resident_legend(STEADY_LEGEND);

    harness.driver.press("space");
    harness.driver.release_legend_key("space");

    assert_eq!(
        harness.driver.resident_legends_hidden(["Steady", "Surge"]),
        [true, false]
    );
    harness.driver.focus_resident_legend(SURGE_LEGEND);
    harness.driver.press("enter");
    harness.driver.release_legend_key("enter");
    assert_eq!(
        harness.driver.resident_legends_hidden(["Steady", "Surge"]),
        [true, true]
    );
    harness.driver.focus_resident_legend(STEADY_LEGEND);
    harness.driver.press("space");
    harness.driver.release_legend_key("space");
    assert_eq!(
        harness.driver.resident_legends_hidden(["Steady", "Surge"]),
        [false, true]
    );
    harness.teardown();
}

#[gpui::test]
fn an_app_named_other_has_a_legend_toggle_apart_from_the_other_apps(cx: &mut TestAppContext) {
    // Goal: an App named Other keeps a legend switch apart from the line of the Apps the chart
    // draws no line of its own for.
    // Method: open Memory over an executable named Other, whose line the chart numbers apart
    // from Other's, hide it through its legend, and read which lines are hidden.
    let other: Owner = ("Other", None);
    let mut harness = open_ranked(cx, "memory", &three_seconds_of(&[(other, STEADY_READS)]));

    harness.driver.click_resident_legend(OTHER_APP_LEGEND);

    assert_eq!(
        harness
            .driver
            .resident_legends_hidden(["Other (2)", "Other"]),
        [true, false]
    );
    harness.teardown();
}

#[gpui::test]
fn the_resident_chart_holds_an_apps_highest_reading(cx: &mut TestAppContext) {
    // Goal: the resident memory chart by App gives each App's highest reading in its Data table
    // and holds it (GLOSSARY Peak).
    // Method: open Memory over six seconds of Steady, reading two GiB in the third and half a
    // GiB in the rest, pick Steady's highest in the chart's Data table, and read the held second.
    let peak = Reads {
        resident_bytes: 1 << 31,
        ..STEADY_READS
    };
    let steady: &[(Owner, Reads)] = &[(STEADY, STEADY_READS)];
    let ticks = [steady, steady, &[(STEADY, peak)], steady, steady, steady];
    let mut harness = open_ranked(cx, "memory", &ticks);

    harness
        .driver
        .click_control("chart-data:live-memory-app-resident");
    harness
        .driver
        .click_control("chart-maximum:live-memory-app-resident:Steady");

    assert_eq!(harness.driver.pinned_second(), Some(OPENED_SECOND - 4));
    harness.teardown();
}

/// Three Apps named Foo: the bundles of /A and /B and a bare executable, reading the most
/// memory in that order.
const SAME_NAMED: [(Owner, Reads); 3] = [
    (
        ("foo", Some("/A/Foo.app")),
        Reads {
            resident_bytes: 3 << 30,
            ..STEADY_READS
        },
    ),
    (
        ("foo", Some("/B/Foo.app")),
        Reads {
            resident_bytes: 2 << 30,
            ..STEADY_READS
        },
    ),
    (
        ("Foo", None),
        Reads {
            resident_bytes: 1 << 30,
            ..STEADY_READS
        },
    ),
];

/// The legend switches of the lines of the `SAME_NAMED` Apps, in their order.
const FOO_LEGENDS: [&str; 3] = [
    "chart-legend:live-memory-app-resident:Foo:3 GiB",
    "chart-legend:live-memory-app-resident:Foo (2):2 GiB",
    "chart-legend:live-memory-app-resident:Foo (3):1 GiB",
];

const STEADY_LEGEND: &str = "chart-legend:live-memory-app-resident:Steady:512 MiB";
const SURGE_LEGEND: &str = "chart-legend:live-memory-app-resident:Surge:2 GiB";
const OTHER_APP_LEGEND: &str = "chart-legend:live-memory-app-resident:Other (2):512 MiB";

/// Opens page `route` 1320 points wide over a run of a tick a second ending the second before
/// the window opens, each holding a process of each App its entry of `ticks` names, reading what
/// the entry names.
fn open_ranked(cx: &mut TestAppContext, route: &str, ticks: &[&[(Owner, Reads)]]) -> InputHarness {
    let recording = InputHarness::recording();
    let first = OPENED_SECOND - u64::try_from(ticks.len()).unwrap();
    append_ranked(&Recording::open(&recording).unwrap(), first, ticks);

    let mut harness = InputHarness::open_over(cx, route, recording);
    harness.driver.resize_window(1320.0, 4000.0);
    harness
}

/// Opens Overview as `open_ranked` opens it over three seconds of Steady and Surge, taking the
/// CPU time `user_ns` names for each a second.
fn open_cpu_ranked(cx: &mut TestAppContext, user_ns: [i64; 2]) -> InputHarness {
    let steady = Reads {
        user_ns: user_ns[0],
        ..STEADY_READS
    };
    let surge = Reads {
        user_ns: user_ns[1],
        ..SURGE_READS
    };
    open_ranked(
        cx,
        "overview",
        &three_seconds_of(&[(STEADY, steady), (SURGE, surge)]),
    )
}

/// Three ticks, each holding a process of each of `apps`, reading what it names.
fn three_seconds_of(apps: &[(Owner, Reads)]) -> [&[(Owner, Reads)]; 3] {
    [apps; 3]
}

/// Appends a tick of run 1 at each wall second from `first`, one for each entry of `ticks`,
/// each holding a process of each App the entry names, reading what it names.
fn append_ranked(recording: &Recording, first: u64, ticks: &[&[(Owner, Reads)]]) {
    let mut owners: Vec<Owner> = Vec::new();
    for &(owner, _) in ticks.iter().copied().flatten() {
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for (tick, apps) in (0..).zip(ticks) {
        tick_at(&mut second, first + tick, tick);
        for &(owner, reads) in *apps {
            let program = owners.iter().position(|known| *known == owner).unwrap();
            second.processes.push(ranked_process(program, reads));
        }
        let outcome = appender.append(&second, |program| {
            let (executable, bundle) = owners[usize::try_from(program).unwrap()];
            Program {
                executable_name: executable.as_bytes(),
                app_path: bundle.map(str::as_bytes),
            }
        });
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// The one process of the App at `program` among a recording's Apps, which read `reads`.
fn ranked_process(program: usize, reads: Reads) -> SecondProcess {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = reads.user_ns;
    values[RESIDENT_BYTES] = reads.resident_bytes;
    values[ENERGY_NJ] = reads.energy_nj;
    values[DISK_READ_BYTES] = reads.disk_read_bytes.unwrap_or(0);
    let mut usage = Usage::read(values);
    if reads.disk_read_bytes.is_none() {
        usage.withhold(DISK_READ_BYTES, Absence::Refused);
        usage.withhold(DISK_WRITTEN_BYTES, Absence::Refused);
    }
    let program = u32::try_from(program).unwrap();

    SecondProcess {
        identity: ProcessIdentity {
            pid: 100 + i32::try_from(program).unwrap(),
            unique_id: 100 + u64::from(program),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage,
        attribution: Attribution::App,
    }
}

impl InputDriver {
    /// Asserts that the CPU row of the App `owner` fills `fraction` of its track.
    fn assert_ranked_fill(&mut self, owner: Owner, fraction: f32) {
        let key = app_key_bytes_hex(owner.1.unwrap().as_bytes());
        let fill: &'static str = format!("ranking-fill:CPU:{key}").leak();
        let track: &'static str = format!("ranking-track:CPU:{key}").leak();
        let fill = self.context.debug_bounds(fill).expect(fill);
        let track = self.context.debug_bounds(track).expect(track);
        assert!((f32::from(fill.size.width - track.size.width * fraction)).abs() < 0.5);
    }

    fn hover_ranked_help(&mut self) {
        let bounds = self.context.debug_bounds("ranking-help:CPU").unwrap();
        self.context
            .simulate_mouse_move(bounds.center(), None, Modifiers::none());
        self.context.run_until_parked();
        self.context
            .executor()
            .advance_clock(std::time::Duration::from_secs(1));
        self.context.run_until_parked();
    }

    /// Asserts that the Memory page's chart by App shares a row with its ranking, the ranking to
    /// the right, or stacks above it where `narrow`.
    fn assert_resident_attribution_layout(&mut self, narrow: bool) {
        let plot = self.chart_bounds("live-memory-app-resident-plot");
        let rank = self
            .context
            .debug_bounds("ranking:Resident memory:Surge:2 GiB")
            .unwrap();
        if narrow {
            assert!(plot.bottom() <= rank.top());
        } else {
            assert!(plot.right() <= rank.left());
            assert!(rank.top() < plot.bottom());
        }
    }

    /// Whether the chart by App of the Memory page hides each line of `names`.
    fn resident_legends_hidden<const COUNT: usize>(&self, names: [&str; COUNT]) -> [bool; COUNT] {
        names.map(|name| self.resident_legend_is_hidden(name))
    }

    /// Focuses the chart with a right click, which selects nothing, and steps it left.
    fn step_left_on(&mut self, selector: &'static str) {
        let bounds = self.chart_bounds(selector);
        self.context
            .simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
        self.context
            .simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
        self.press("left");
    }

    /// The selector of the CPU ranking's first row, its App's name and CPU.
    fn ranked_cpu_selector(&mut self) -> &'static str {
        let selector = self.view.read_with(&self.context, |dashboard, _| {
            let (rankings, _) = dashboard.ranking_reading().unwrap();
            let cpu = rankings
                .metrics
                .iter()
                .find(|ranking| ranking.metric == crate::live_rankings::Metric::Cpu)
                .unwrap();
            let first = &cpu.entries[0];
            format!("ranking:CPU:{}:{:.1}%", first.app.name, first.rate.unwrap())
        });
        assert!(self.context.debug_bounds(selector.clone().leak()).is_some());
        selector.leak()
    }

    pub(super) fn click_ranked_app(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).expect(selector);
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    fn activate_ranked_app_with_keyboard(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).expect(selector);
        self.context
            .simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
        self.context
            .simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
        self.context.run_until_parked();
        assert!(self.reading_is_visible(selector));
        self.press("enter");
        self.context.run_until_parked();
    }

    fn release_legend_key(&mut self, key: &str) {
        self.context.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
        self.context.run_until_parked();
    }

    fn focus_resident_legend(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).unwrap();
        self.context
            .simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
        self.context
            .simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
        self.context.run_until_parked();
    }

    fn click_resident_legend(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).expect(selector);
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    fn resident_legend_is_hidden(&self, name: &str) -> bool {
        self.view.read_with(&self.context, |dashboard, _| {
            dashboard.hidden.contains(&format!(
                "{}\t{name}",
                crate::live_resident_history::PANEL_ID
            ))
        })
    }
}

// The App attribution tests below still seed the worker's readings, so these helpers answer
// the page's reads as the worker does, until those tests move to the files.

impl InputDriver {
    pub(super) fn fail_ranked_preview(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.preview_tick(cx);
            assert!(dashboard.preview_receive(Update::Failed {
                generation: dashboard.preview.as_ref().unwrap().generation.unwrap(),
                message: "Ranking read failed".into(),
            }));
            cx.notify();
        });
        self.context.run_until_parked();
    }

    pub(super) fn finish_missing_ranked_preview(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            dashboard.preview_tick(cx);
        });
        self.context.run_until_parked();
    }

    pub(super) fn inspect_ranked_history_with_keyboard_on(&mut self, selector: &'static str) {
        self.step_left_on(selector);
        self.press("enter");
        assert_eq!(self.requested_second(), Some(999));
        assert_eq!(self.requested_publication(), Some(1));
    }

    pub(super) fn assert_ranked_app_request(&self, second: u64, publication: u64, key: &str) {
        let mut identity = accepted_snapshot(0).selection["selected"].clone();
        identity["publication"] = json!(publication);
        let expected = crate::live_hover::Target::exact(second, &identity).unwrap();
        self.view.read_with(&self.context, |dashboard, _| {
            assert_eq!(dashboard.request.route, "apps");
            assert_eq!(dashboard.request.second, Some(expected.second));
            assert_eq!(dashboard.request.identity.as_ref(), expected.identity());
            assert_eq!(
                dashboard.request.app,
                Some(crate::live_source::AppKey {
                    kind: "bundle".into(),
                    bytes_hex: key.into(),
                })
            );
            assert!(dashboard.preview.is_none());
        });
    }

    fn complete_route_ranked_selection(&mut self) {
        self.view.update(&mut self.context, |dashboard, cx| {
            let mut snapshot = route_ranked_snapshot(dashboard.worker.commands_sent());
            snapshot.selection.legacy_mut().unwrap()["second"] = json!(999);
            snapshot.selection.legacy_mut().unwrap()["selected"] =
                dashboard.request.identity.clone().unwrap();
            snapshot.selection.legacy_mut().unwrap()["summary"] =
                snapshot.selection.trends_json()[0].clone();
            snapshot
                .selection
                .legacy_mut()
                .unwrap()
                .trends_edit(|points| points.as_array_mut().unwrap().truncate(1));
            snapshot.rankings = Some(std::sync::Arc::new(
                crate::live_source::Presentation::Shared(route_ranked_payload(
                    &snapshot,
                    RouteReading::Historical,
                )),
            ));
            assert!(dashboard.take_update(crate::live_source::Update::Ready(snapshot)));
            assert!(dashboard.error.is_none(), "{:?}", dashboard.error);
            cx.notify();
        });
        self.context.run_until_parked();
    }
}

fn ranked_payload(
    snapshot: &Snapshot,
    name: &str,
    key: &str,
    cpu: u32,
) -> Arc<crate::live_rankings::Rankings> {
    let cpu_rate = Some(f64::from(cpu));
    Arc::new(crate::live_rankings::fixture::one_bundle(
        &snapshot.selection["selected"],
        name,
        key,
        [
            (u64::from(cpu), cpu_rate),
            (1_073_741_824, None),
            (u64::from(cpu), Some(0.5)),
            (u64::from(cpu), cpu_rate),
            (250_000_000, Some(25.0)),
        ],
    ))
}

fn route_ranked_snapshot(generation: u64) -> Box<Snapshot> {
    let mut snapshot = accepted_snapshot(generation);
    snapshot
        .selection
        .legacy_mut()
        .unwrap()
        .trends_edit(|points| points[0]["memory_active_bytes"] = json!(2_147_483_648_u64));
    snapshot
        .selection
        .legacy_mut()
        .unwrap()
        .trends_edit(|points| points[0]["memory_anonymous_bytes"] = json!(2_147_483_648_u64));
    snapshot
        .selection
        .legacy_mut()
        .unwrap()
        .trends_edit(|points| points[0]["memory_purgeable_bytes"] = json!(0));
    snapshot
        .selection
        .legacy_mut()
        .unwrap()
        .trends_edit(|points| points[0]["power_watts"] = json!(3.0));
    snapshot
        .selection
        .legacy_mut()
        .unwrap()
        .trends_edit(|points| points[1]["memory_active_bytes"] = json!(6_442_450_944_u64));
    snapshot
        .selection
        .legacy_mut()
        .unwrap()
        .trends_edit(|points| points[1]["memory_anonymous_bytes"] = json!(6_442_450_944_u64));
    snapshot
        .selection
        .legacy_mut()
        .unwrap()
        .trends_edit(|points| points[1]["memory_purgeable_bytes"] = json!(0));
    snapshot
        .selection
        .legacy_mut()
        .unwrap()
        .trends_edit(|points| points[1]["power_watts"] = json!(9.0));
    snapshot.selection.legacy_mut().unwrap()["summary"] =
        snapshot.selection.trends_json()[1].clone();

    snapshot
}

#[derive(Clone, Copy)]
enum RouteReading {
    Current,
    Historical,
}

fn route_ranked_payload(
    snapshot: &Snapshot,
    reading: RouteReading,
) -> Arc<crate::live_rankings::Rankings> {
    let (name, key, cpu, resident_bytes, energy_nj, power_watts) = match reading {
        RouteReading::Current => ("Current", "41", 80, 1_073_741_824, 500_000_000, 0.5),
        RouteReading::Historical => ("Historical", "42", 20, 536_870_912, 250_000_000, 0.25),
    };
    let mut result = ranked_payload(snapshot, name, key, cpu);
    let crate::live_rankings::Rankings::Ready(rankings) = Arc::get_mut(&mut result).unwrap() else {
        panic!("Route fixture requires measured App rankings");
    };
    rankings.metrics[1].entries[0].amount = resident_bytes;
    rankings.metrics[2].entries[0].amount = energy_nj;
    rankings.metrics[2].entries[0].rate = Some(power_watts);

    result
}

#[path = "live_app_attribution_input_tests.rs"]
mod attribution;
