use gpui::TestAppContext;

use recording_files::lifecycle::Recording;

use super::{InputHarness, OPENED_SECOND, append_readings};

/// What one page shows of the readings Flightdeck never records.
struct UnrecordedPage {
    route: &'static str,
    /// The page's one line naming what it does not record.
    line: &'static str,
    /// The charts, cards and rows the page leaves out, by selector.
    left_out: &'static [&'static str],
    /// A recorded chart of the page, which still draws.
    drawn: &'static str,
}

const OVERVIEW: UnrecordedPage = UnrecordedPage {
    route: "overview",
    line: "unrecorded:Not recorded: network traffic by app (Flightdeck does not read it per app \
        yet), GPU time by app (macOS names each GPU client only by a process ID it reuses, so \
        Flightdeck cannot tie it to one process).",
    left_out: &["ranking-card:Network", "ranking-card:GPU"],
    drawn: "ranking-card:CPU",
};

const APPS: UnrecordedPage = UnrecordedPage {
    route: "apps",
    line: "unrecorded:Not recorded: network traffic by app or process (Flightdeck does not read \
        it per process yet), GPU time by app or process (macOS names each GPU client only by a \
        process ID it reuses, so Flightdeck cannot tie it to one process), open files and \
        sockets by process (Flightdeck does not read them per process yet).",
    left_out: &["summary-label:Network", "summary-label:GPU time"],
    drawn: "summary-label:CPU",
};

const GPU: UnrecordedPage = UnrecordedPage {
    route: "gpu",
    line: "unrecorded:Not recorded: GPU active frequency (Flightdeck does not read it yet), GPU \
        time by app (macOS names each GPU client only by a process ID it reuses, so Flightdeck \
        cannot tie it to one process).",
    left_out: &[
        "chart-card:live-gpu-frequency",
        "summary-label:Active frequency",
        "attribution-row:live-gpu-apps",
    ],
    drawn: "chart-card:live-gpu-activity",
};

const NETWORK: UnrecordedPage = UnrecordedPage {
    route: "network",
    line: "unrecorded:Not recorded: network traffic by app (Flightdeck does not read it per app \
        yet).",
    left_out: &["attribution-row:live-network-apps", "Network by app"],
    drawn: "chart-card:live-network-errors",
};

const MEMORY: UnrecordedPage = UnrecordedPage {
    route: "memory",
    line: "unrecorded:Not recorded: pages written out in bytes (Flightdeck counts them only in \
        pages), memory temperature (Flightdeck does not read it yet).",
    left_out: &["chart-card:live-memory-temperature", "Memory temperature"],
    drawn: "chart-card:live-swap-flow",
};

const STORAGE: UnrecordedPage = UnrecordedPage {
    route: "storage",
    line: "unrecorded:Not recorded: storage temperature (Flightdeck does not read it yet).",
    left_out: &["chart-card:live-storage-temperature", "Storage temperature"],
    drawn: "chart-card:live-storage-throughput",
};

const ENERGY: UnrecordedPage = UnrecordedPage {
    route: "energy",
    line: "unrecorded:Not recorded: temperatures by physical area (SMC keys do not reliably \
        identify sensor locations).",
    left_out: &[
        "chart-card:live-area-maxima",
        "overview-context:soc-max:Unavailable",
        "overview-context:regulators:Unavailable",
        "overview-context:display:Unavailable",
        "overview-context:board:Unavailable",
        "overview-context:wireless:Unavailable",
        "overview-context:ambient:Unavailable",
    ],
    drawn: "chart-card:live-fans",
};

macro_rules! unrecorded_page_cases {
    ($($names:ident, $page:expr;)*) => {
        mod names_what_it_does_not_record {
            use super::*;
            $(
                #[gpui::test]
                fn $names(cx: &mut TestAppContext) {
                    // Goal: the page says in one line which readings Flightdeck never records.
                    // Method: open the page over recorded seconds and look for the line.
                    let mut harness = open_page(cx, &$page);

                    assert!(harness.driver.reading_is_visible($page.line), "{}", $page.line);
                    harness.teardown();
                }
            )*
        }

        mod draws_nothing_for_what_it_does_not_record {
            use super::*;
            $(
                #[gpui::test]
                fn $names(cx: &mut TestAppContext) {
                    // Goal: no chart, card or row stands empty for a reading never recorded.
                    // Method: open the page over recorded seconds and look for each of them.
                    let mut harness = open_page(cx, &$page);

                    let shown: Vec<&str> = $page
                        .left_out
                        .iter()
                        .copied()
                        .filter(|selector| harness.driver.reading_is_visible(selector))
                        .collect();
                    assert_eq!(shown, Vec::<&str>::new());
                    harness.teardown();
                }
            )*
        }

        mod draws_what_it_records {
            use super::*;
            $(
                #[gpui::test]
                fn $names(cx: &mut TestAppContext) {
                    // Goal: leaving out what is never recorded leaves the recorded charts drawn.
                    // Method: open the page over recorded seconds and look for a recorded chart.
                    let mut harness = open_page(cx, &$page);

                    assert!(harness.driver.reading_is_visible($page.drawn), "{}", $page.drawn);
                    harness.teardown();
                }
            )*
        }
    };
}

unrecorded_page_cases! {
    the_overview_page, OVERVIEW;
    the_apps_page, APPS;
    the_gpu_page, GPU;
    the_network_page, NETWORK;
    the_memory_page, MEMORY;
    the_storage_page, STORAGE;
    the_energy_page, ENERGY;
}

#[gpui::test]
fn the_paging_chart_draws_no_paged_out_line(cx: &mut TestAppContext) {
    // Goal: the Paging chart draws only the lines Flightdeck records, without Paged out.
    // Method: open the Memory page over recorded seconds and read the chart's line names.
    let harness = open_page(cx, &MEMORY);

    let lines = harness
        .driver
        .view
        .read_with(&harness.driver.context, |dashboard, _| {
            let paging = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == "live-swap-flow")
                .expect("the Paging chart");
            paging
                .lines
                .iter()
                .map(|line| line.name.clone())
                .collect::<Vec<_>>()
        });

    assert_eq!(lines, ["Read from swap", "Write to swap"]);
    harness.teardown();
}

#[gpui::test]
fn the_network_errors_chart_draws_a_second_of_no_errors(cx: &mut TestAppContext) {
    // Goal: a recorded chart whose readings are all zero, such as Network errors on a quiet
    // network, still draws its zeros rather than being left out as never recorded.
    // Method: open the Network page over two seconds that each read no receive or send error,
    // and read the chart's newest point of each line.
    let recording = InputHarness::recording();
    let no_errors: &[(&str, u32, f64)] = &[
        ("interface_receive_errors", 0, 0.0),
        ("interface_send_errors", 0, 0.0),
    ];
    append_readings(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        OPENED_SECOND - 2,
        &[no_errors, no_errors],
    );

    let mut harness = InputHarness::open_over(cx, "network", recording);

    let lines = harness
        .driver
        .view
        .read_with(&harness.driver.context, |dashboard, _| {
            let errors = dashboard
                .panels
                .iter()
                .find(|panel| panel.id == "live-network-errors")
                .expect("the Network errors chart");
            errors
                .lines
                .iter()
                .map(|line| (line.name.clone(), line.values.last().copied().flatten()))
                .collect::<Vec<_>>()
        });
    assert_eq!(
        lines,
        [
            ("Network receive".to_owned(), Some(0.0)),
            ("Network send".to_owned(), Some(0.0)),
        ]
    );
    assert!(
        harness
            .driver
            .reading_is_visible("chart-card:live-network-errors")
    );
    harness.teardown();
}

#[gpui::test]
fn the_process_group_table_heads_only_the_columns_flightdeck_records(cx: &mut TestAppContext) {
    // Goal: the process group table has no column that would read a dash on every row, so
    // network, GPU time, open files and sockets, which the Apps page's line names as never
    // recorded per process, head no column.
    // Method: open the Apps page over recorded seconds and look for each column's heading.
    let mut harness = open_page(cx, &APPS);

    let headed: Vec<&str> = [
        "app-column:executables:CPU",
        "app-column:executables:Resident",
        "app-column:executables:Footprint",
        "app-column:executables:Network",
        "app-column:executables:Disk I/O",
        "app-column:executables:GPU time",
        "app-column:executables:Power",
        "app-column:executables:Wakeups/s",
        "app-column:executables:Threads",
        "app-column:executables:Open files",
        "app-column:executables:Sockets",
    ]
    .into_iter()
    .filter(|selector| harness.driver.reading_is_visible(selector))
    .map(|selector| selector.trim_start_matches("app-column:executables:"))
    .collect();

    let recorded = [
        "CPU",
        "Resident",
        "Footprint",
        "Disk I/O",
        "Power",
        "Wakeups/s",
        "Threads",
    ];
    assert_eq!(headed, recorded);
    harness.teardown();
}

/// Opens `page` over recorded seconds, tall enough that every row of the page is drawn.
fn open_page(cx: &mut TestAppContext, page: &UnrecordedPage) -> InputHarness {
    let harness = InputHarness::setup_route(cx, page.route);
    harness
        .driver
        .context
        .simulate_resize(gpui::size(gpui::px(1320.0), gpui::px(6000.0)));
    harness.driver.context.run_until_parked();
    harness
}
