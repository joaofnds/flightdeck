use gpui::{Modifiers, TestAppContext};
use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Absence, Attribution, DISK_READ_BYTES, DISK_WRITTEN_BYTES, PROCESS_READINGS, ProcessIdentity,
    Second, SecondProcess, Usage,
};

use super::{InputDriver, InputHarness, OPENED_SECOND, PlotExit};
use crate::live_projection::files_projection::tests::{appender_start, tick_at};

/// The bundle Example runs from, whose three processes the recordings hold.
const EXAMPLE: &[u8] = b"/Applications/Example.app";

/// What the collector read of one of Example's processes in a tick.
#[derive(Clone, Copy)]
enum Member {
    /// The bytes it read and wrote, none where macOS refused that reading.
    Bytes {
        read: Option<i64>,
        written: Option<i64>,
    },
    /// Nothing, since it replaced its program during the tick.
    Execed,
}

/// What the collector read of each of Example's three processes in a tick.
type Members = [Member; 3];

const fn bytes(read: Option<i64>, written: Option<i64>) -> Member {
    Member::Bytes { read, written }
}

/// A tick in which one process read 1 MB and wrote 0.5 MB, one read and wrote nothing and one
/// replaced its program, so Example's 1.5 MB is a subtotal of two of its three processes.
const ONE_EXECED: Members = [
    bytes(Some(1_000_000), Some(500_000)),
    bytes(Some(0), Some(0)),
    Member::Execed,
];

/// A tick in which Example's three processes read and wrote 3 MB together, every reading known.
const COMPLETE: Members = [
    bytes(Some(1_000_000), Some(1_000_000)),
    bytes(Some(500_000), Some(0)),
    bytes(Some(0), Some(500_000)),
];

/// A tick in which only the first process's readings are known, 2.5 MB together.
const TWO_REFUSED: Members = [
    bytes(Some(2_000_000), Some(500_000)),
    bytes(None, None),
    bytes(None, None),
];

#[gpui::test]
fn the_selected_app_s_disk_readings_mark_a_subtotal(cx: &mut TestAppContext) {
    // Goal: where a process of the App replaced its program, the Disk I/O card, the App's row in
    // the picker and its process group's row read the bytes of the processes the files know and
    // mark them a subtotal. Method: open the Apps page over three ticks of Example's processes,
    // one of which replaced its program, open the picker, and read the three readings.
    let mut harness = open_apps_over(cx, &[Some(ONE_EXECED); 3]);
    harness.driver.click("app-select");

    let readings = [
        "summary-card:Disk I/O:1.5 MB/s *",
        "app-disk:bundle:2f4170706c69636174696f6e732f4578616d706c652e617070:1.5 MB/s *",
        "executable-disk:hex:61:1.5 MB/s *",
    ]
    .map(|reading| harness.driver.reading_is_visible(reading));
    assert_eq!(readings, [true, true, true]);
    harness.teardown();
}

#[gpui::test]
fn a_missed_second_on_the_app_s_disk_chart_reads_unavailable_and_the_exit_restores_it(
    cx: &mut TestAppContext,
) {
    // Goal: hovering a second the collector missed keeps the App's charts in place and shows
    // none of its disk readings of a second beside it, and leaving the chart shows the newest
    // second's again. Method: hover the missed fourth second before the window opened on the
    // App's disk chart, read the chart and the Disk I/O card, leave for the sidebar and read the
    // card again.
    let ticks = [
        Some(ONE_EXECED),
        Some(ONE_EXECED),
        None,
        Some(ONE_EXECED),
        Some(ONE_EXECED),
        Some(ONE_EXECED),
    ];
    let mut harness = open_apps_over(cx, &ticks);
    let missed = harness
        .driver
        .second_position("live-app-disk-plot", 896.5 / 900.0);
    let plot_origin = harness.driver.chart_bounds("live-app-disk-plot").origin;
    harness.driver.hover_position(missed);
    harness.driver.context.run_until_parked();

    let plot = harness.driver.context.debug_bounds("live-app-disk-plot");
    assert_eq!(plot.map(|plot| plot.origin), Some(plot_origin));
    let (second, reading) = harness.driver.chart_accessibility_reading("live-app-disk");
    assert_eq!(second, Some(OPENED_SECOND - 4));
    assert!(reading.ends_with("Unavailable"), "{reading}");
    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Disk I/O:Unavailable")
    );
    harness
        .driver
        .leave_plot("live-app-disk-plot", PlotExit::Sidebar);
    harness.driver.context.run_until_parked();
    assert!(
        harness
            .driver
            .reading_is_visible("summary-card:Disk I/O:1.5 MB/s *")
    );
    harness.teardown();
}

#[gpui::test]
fn small_disk_rates_read_in_the_unit_that_suits_them(cx: &mut TestAppContext) {
    // Goal: the App's disk chart reads a few kilobytes a second in kB/s in its headline and
    // legend. Method: open the Apps page over ticks in which Example's processes read and wrote
    // 2.6 kB together, every reading known.
    let small = [
        bytes(Some(1_000), Some(300)),
        bytes(Some(500), Some(200)),
        bytes(Some(400), Some(200)),
    ];
    let mut harness = open_apps_over(cx, &[Some(small); 3]);

    harness
        .driver
        .assert_disk_reading(OPENED_SECOND - 1, "2.6 kB/s", "2.6 kB/s", "2.6 kB/s");
    harness.teardown();
}

#[gpui::test]
fn disk_rates_no_process_measured_read_unavailable(cx: &mut TestAppContext) {
    // Goal: where macOS refused every process's disk bytes, the App's disk chart reads
    // Unavailable rather than a measured zero. Method: open the Apps page over ticks refusing
    // both readings of each of Example's processes.
    let refused = [bytes(None, None); 3];
    let mut harness = open_apps_over(cx, &[Some(refused); 3]);

    harness.driver.assert_disk_reading(
        OPENED_SECOND - 1,
        "Unavailable",
        "Unavailable",
        "Unavailable",
    );
    harness.teardown();
}

#[gpui::test]
fn known_writes_alone_never_stand_for_the_app_s_disk_rate(cx: &mut TestAppContext) {
    // Goal: where macOS refused every process's read bytes, the App's disk chart reads
    // Unavailable though it knows their written bytes. Method: open the Apps page over ticks
    // refusing the read bytes of each of Example's processes.
    let writes = [bytes(None, Some(1_000)); 3];
    let mut harness = open_apps_over(cx, &[Some(writes); 3]);

    harness.driver.assert_disk_reading(
        OPENED_SECOND - 1,
        "Unavailable",
        "Unavailable",
        "Unavailable",
    );
    harness.teardown();
}

#[gpui::test]
fn a_process_missing_one_disk_reading_marks_a_subtotal(cx: &mut TestAppContext) {
    // Goal: the reads or the writes every process measured do not hide the processes that lack
    // the other, so either way the chart reads the processes it knows both of as a subtotal.
    // Method: open the Apps page over ticks in which two of Example's processes lack their
    // written bytes, then over ticks in which they lack their read bytes.
    let partial = "2.6 kB/s · known subtotal · 1 measured · 2 unavailable";
    let lacking_writes = [
        bytes(Some(1_000), Some(1_600)),
        bytes(Some(500), None),
        bytes(Some(500), None),
    ];
    let lacking_reads = [
        bytes(Some(1_000), Some(1_600)),
        bytes(None, Some(500)),
        bytes(None, Some(500)),
    ];

    for members in [lacking_writes, lacking_reads] {
        let mut harness = open_apps_over(cx, &[Some(members); 3]);
        harness
            .driver
            .assert_disk_reading(OPENED_SECOND - 1, partial, "2.6 kB/s *", partial);
        harness.teardown();
    }
}

#[gpui::test]
fn the_disk_chart_s_subtotal_follows_a_hover_and_its_exit(cx: &mut TestAppContext) {
    // Goal: the App's disk chart reads the hovered second's subtotal where it knew fewer
    // processes, and the newest second's whole reading once the pointer leaves. Method: hover
    // the second before the newest, which knew one of Example's three processes, read the chart,
    // leave for the sidebar and read it again.
    let partial = "2.5 MB/s · known subtotal · 1 measured · 2 unavailable";
    let ticks = [
        Some(COMPLETE),
        Some(COMPLETE),
        Some(TWO_REFUSED),
        Some(COMPLETE),
    ];
    let mut harness = open_apps_over(cx, &ticks);
    harness
        .driver
        .hover_previous_second_on("live-app-disk-plot");
    harness.driver.context.run_until_parked();

    harness
        .driver
        .assert_disk_reading(OPENED_SECOND - 2, partial, "2.5 MB/s *", partial);
    harness
        .driver
        .leave_plot("live-app-disk-plot", PlotExit::Sidebar);
    harness.driver.context.run_until_parked();
    harness
        .driver
        .assert_disk_reading(OPENED_SECOND - 1, "3 MB/s", "3 MB/s", "3 MB/s");
    harness.teardown();
}

#[gpui::test]
fn a_narrow_disk_plot_stays_in_place_while_a_hover_s_subtotal_wraps(cx: &mut TestAppContext) {
    // Goal: at a narrow width the App's disk plot stays where it was while a hover's longer
    // subtotal legend wraps, and after the pointer leaves. Method: show the disk chart in a
    // window 640 points wide, hover the second before the newest, which knew one of Example's
    // three processes, then leave for the sidebar, reading the plot's bounds at each step.
    let ticks = [
        Some(COMPLETE),
        Some(COMPLETE),
        Some(TWO_REFUSED),
        Some(COMPLETE),
    ];
    let mut harness = open_apps_over(cx, &ticks);
    harness.driver.show_narrow_disk_chart();
    let whole = harness.driver.disk_plot_frame();

    harness
        .driver
        .hover_previous_second_on("live-app-disk-plot");
    harness.driver.context.run_until_parked();
    let hovered = harness.driver.disk_plot_frame();
    harness
        .driver
        .leave_plot("live-app-disk-plot", PlotExit::Sidebar);
    harness.driver.context.run_until_parked();
    let left = harness.driver.disk_plot_frame();

    assert!(
        harness
            .driver
            .reading_is_visible("chart-legend:live-app-disk:Disk I/O:3 MB/s")
    );
    assert_eq!([hovered, left], [whole, whole]);
    harness.teardown();
}

/// Opens the Apps page tall enough to show it whole over a run whose ticks end the second before
/// the window opens, one a second, each holding the bytes of Example's three processes `ticks`
/// names, where an entry of none is a missed tick.
fn open_apps_over(cx: &mut TestAppContext, ticks: &[Option<Members>]) -> InputHarness {
    let recording = InputHarness::recording();
    let first = OPENED_SECOND - u64::try_from(ticks.len()).unwrap();
    append_example(&Recording::open(&recording).unwrap(), first, ticks);

    let mut harness = InputHarness::open_over(cx, "apps", recording);
    harness.driver.resize_window(1320.0, 4000.0);
    harness
}

/// Appends a tick of run 1 at each wall second from `first` for each entry of `ticks`, none for
/// a missed one, each holding Example's three processes, all of program `a`.
fn append_example(recording: &Recording, first: u64, ticks: &[Option<Members>]) {
    let mut appender = appender_start(recording, [1; 16]);
    let mut second = Second::new();

    for (tick, members) in (0..).zip(ticks) {
        let Some(members) = members else {
            continue;
        };
        tick_at(&mut second, first + tick, tick);
        for (pid, member) in (101..).zip(members) {
            second.processes.push(example_process(pid, *member));
        }
        let outcome = appender.append(&second, |_| Program {
            executable_name: b"a",
            app_path: Some(EXAMPLE),
        });
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// Example's process `pid`, of which the collector read what `member` names.
fn example_process(pid: i32, member: Member) -> SecondProcess {
    let mut readings = [0; PROCESS_READINGS];
    let mut refused = Vec::new();
    let attribution = match member {
        Member::Bytes { read, written } => {
            for (index, reading) in [(DISK_READ_BYTES, read), (DISK_WRITTEN_BYTES, written)] {
                match reading {
                    Some(value) => readings[index] = value,
                    None => refused.push(index),
                }
            }
            Attribution::App
        }
        Member::Execed => Attribution::WithheldAcrossExec,
    };
    let mut usage = Usage::read(readings);
    for index in refused {
        usage.withhold(index, Absence::Refused);
    }

    SecondProcess {
        identity: ProcessIdentity {
            pid,
            unique_id: u64::try_from(pid).unwrap(),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: 0,
        usage,
        attribution,
    }
}

impl InputDriver {
    fn click(&mut self, selector: &'static str) {
        let bounds = self.context.debug_bounds(selector).unwrap();
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    /// Asserts the App's disk chart shows `second`, and that its reading for assistive
    /// technology, its headline and its legend read `reading`, `headline` and `legend`.
    fn assert_disk_reading(&mut self, second: u64, reading: &str, headline: &str, legend: &str) {
        let (shown, accessible) = self.chart_accessibility_reading("live-app-disk");
        assert_eq!(shown, Some(second));
        assert!(
            accessible.ends_with(&format!("; {reading}")),
            "{accessible}"
        );
        for selector in [
            format!("chart-reading:live-app-disk:{headline}"),
            format!("chart-legend:live-app-disk:Disk I/O:{legend}"),
        ] {
            let selector: &'static str = selector.leak();
            assert!(self.context.debug_bounds(selector).is_some(), "{selector}");
        }
    }

    /// Makes the window 640 points wide and scrolls the App's disk chart into its top.
    fn show_narrow_disk_chart(&mut self) {
        self.resize_window(640.0, 900.0);
        self.view.update(&mut self.context, |dashboard, cx| {
            let index = dashboard
                .rows
                .iter()
                .position(|row| {
                    matches!(row, crate::live_dashboard::Row::Charts { panels, .. }
                    if panels.iter().any(|panel| panel.id == "live-app-disk"))
                })
                .unwrap();
            dashboard.list.scroll_to(gpui::ListOffset {
                item_ix: index,
                offset_in_item: gpui::px(0.0),
            });
            cx.notify();
        });
        self.context.run_until_parked();
    }

    /// The bounds of the App's disk chart, whose plot the window shows.
    fn disk_plot_frame(&mut self) -> gpui::Bounds<gpui::Pixels> {
        let bounds = self.chart_bounds("live-app-disk-plot");
        self.view.read_with(&self.context, |dashboard, _| {
            let viewport = dashboard.list.viewport_bounds();
            assert!(viewport.contains(&crate::charts::plot_bounds(bounds).center()));
        });
        bounds
    }
}
