//! Drive only the private trial window. No caller can supply a path,
//! an endpoint or a guess to compare against somebody else's recording.
use std::io::{self, Error};

use gpui::{App, Modifiers, VisualTestContext, px};
use recording_files::lifecycle::sensitive::descriptors::Source;
use serde_json::{Value, json};

use super::super::{install_window, success};
use super::{Pages, Trial, trial_command, trial_inspect};
use crate::descriptor_trial::Opened;

fn window(pages: &mut Pages) -> io::Result<VisualTestContext> {
    let window = pages
        .context
        .read(install_window)
        .ok_or_else(|| Error::other("missing trial window"))?;
    let view = VisualTestContext::from_window(window.into(), &pages.context);
    trial_command(pages, "resize 1600 1800").map_err(Error::other)?;
    Ok(view)
}

pub(super) fn gap(pages: &mut Pages, second: u64, process: &str) -> io::Result<()> {
    let mut view = window(pages)?;
    verify_hold(&mut view, &pages.answer("page"), second, process, None)
}

pub(super) fn during(
    pages: &mut Pages,
    second: u64,
    process: &str,
    opened: &Opened,
    pairs: usize,
) -> io::Result<()> {
    let mut view = window(pages)?;
    let concealed = pages.answer("page");
    verify_hold(&mut view, &concealed, second, process, Some(pairs))?;
    verify_lists(pages, &mut view, opened, pairs, &concealed)
}

// The steady child keeps its complete list for the entire trial.
pub(super) fn reveal_steady(pages: &mut Pages, opened: &Opened, source: Source) -> io::Result<()> {
    let rows = match source {
        Source::Files => &opened.files,
        Source::Network => &opened.network,
    };
    let mut view = window(pages)?;
    let concealed = pages.answer("page");
    verify_rows(pages, &mut view, source, rows, &concealed)
}

pub(super) fn after_deletion(
    pages: &mut Pages,
    opened: &Opened,
    pairs: usize,
    remaining: Source,
) -> io::Result<()> {
    let (removed, list, count) = match remaining {
        Source::Files => (Source::Network, &opened.files, 5 + pairs),
        Source::Network => (Source::Files, &opened.network, 3 + pairs),
    };
    let mut view = without_rows(pages, removed)?;
    let concealed = pages.answer("page");
    let rows = list
        .get(..count)
        .ok_or_else(|| Error::other("missing child handles"))?;

    verify_rows(pages, &mut view, remaining, rows, &concealed)
}

pub(super) fn without_rows(pages: &mut Pages, removed: Source) -> io::Result<VisualTestContext> {
    let mut view = window(pages)?;
    let hidden = match removed {
        Source::Files => ["Reveal files", "Hide files"],
        Source::Network => ["Reveal sockets", "Hide sockets"],
    };

    if hidden
        .iter()
        .any(|label| view.debug_bounds(label).is_some())
        || view.debug_bounds(WRONG).is_some()
        || ROWS.iter().any(|label| view.debug_bounds(label).is_some())
    {
        return Err(Error::other(
            "deleted history still has controls or visible rows",
        ));
    }

    Ok(view)
}

pub(super) fn coverage(pages: &mut Pages, trial: &Trial) -> io::Result<String> {
    let mut view = window(pages)?;
    let mut checks = Vec::new();
    for (index, label) in [
        "Internet sockets · 0 observed · 0 TCP listening",
        "Internet sockets · Partial scan · 1 denied",
        "Internet sockets · Partial scan · 1 observed · 1 TCP listening · 1 missed",
        "Internet sockets · Partial scan · List truncated",
        "Internet sockets · 0 observed · 0 TCP listening",
    ]
    .into_iter()
    .enumerate()
    {
        let tick = index % 4;
        trial_command(pages, "process apps").map_err(Error::other)?;
        trial_inspect(pages, trial.history.seconds[tick], &trial.processes[0])
            .map_err(Error::other)?;
        let concealed = pages.answer("page");
        let detail = super::trial_counts(pages).map_err(Error::other)?;
        if view.debug_bounds(label).is_none()
            || view.debug_bounds("Reveal sockets").is_some() != (tick == 2)
            || view.debug_bounds(WRONG).is_some()
            || ROWS.iter().any(|label| view.debug_bounds(label).is_some())
            || concealed.contains("127.0.0.1")
        {
            return Err(Error::other(format!("wrong coverage at tick {}", tick + 1)));
        }
        if tick == 2 {
            verify_rows(
                pages,
                &mut view,
                Source::Network,
                &["FD 9 · TCP 127.0.0.1:12345 · Listening".to_owned()],
                &concealed,
            )?;
        }
        checks.push(json!({"files":detail["files"]["status"],"network":detail["network"]}));
    }
    Ok(success(&json!({"holds":checks})))
}

pub(super) fn verify(pages: &mut Pages, trial: &Trial) -> io::Result<String> {
    let mut view = window(pages)?;
    let opened = trial
        .history
        .opened
        .as_deref()
        .ok_or_else(|| Error::other("missing child handles"))?;
    let mut verified = [Vec::new(), Vec::new()];
    let mut gaps = [Vec::new(), Vec::new()];

    for (tick, child, pairs) in HOLDS {
        let second = trial.history.seconds[tick - 1];
        let process = &trial.processes[child];
        trial_command(pages, "process apps").map_err(Error::other)?;
        trial_inspect(pages, second, process).map_err(Error::other)?;
        let concealed = pages.answer("page");
        verify_hold(&mut view, &concealed, second, process, pairs)?;
        if let Some(count) = pairs {
            verify_lists(pages, &mut view, &opened[child], count, &concealed).map_err(|error| {
                Error::other(format!("child {} at tick {tick}: {error}", child + 1))
            })?;
            verified[child].push(tick);
        } else {
            gaps[child].push(tick);
        }
    }

    Ok(success(&json!({
        "first_verified_ticks": verified[0],
        "second_verified_ticks": verified[1],
        "no_observation": {"first": gaps[0], "second": gaps[1]}
    })))
}

// Each hold names a tick, a child index and the number of extra pairs
// opened by then. Revisit both children after inspecting the last tick.
const HOLDS: [(usize, usize, Option<usize>); 15] = [
    (1, 0, Some(0)),
    (2, 0, Some(1)),
    (2, 1, Some(7)),
    (3, 0, None),
    (3, 1, None),
    (4, 0, Some(2)),
    (4, 1, Some(8)),
    (5, 0, Some(3)),
    (5, 1, None),
    (6, 0, Some(4)),
    (6, 1, None),
    (7, 0, Some(5)),
    (8, 0, Some(6)),
    (4, 1, Some(8)),
    (2, 0, Some(1)),
];

fn verify_hold(
    view: &mut VisualTestContext,
    concealed: &str,
    second: u64,
    process: &str,
    pairs: Option<usize>,
) -> io::Result<()> {
    let (boot, id) = process
        .split_once(':')
        .ok_or_else(|| Error::other("invalid trial key"))?;
    let page: Value =
        serde_json::from_str(concealed).map_err(|_| Error::other("invalid trial page"))?;
    let detail = &page["result"]["process"]["detail"];
    if page["ok"] != true
        || page["result"]["shown_second"] != second
        || detail["identity"] != format!("Kernel ID {id} · Boot {boot}")
    {
        return Err(Error::other("wrong process or held second"));
    }
    if detail["descriptors"] != public_counts(pairs)
        || [
            "trial-file",
            "trial-socket",
            "127.0.0.1",
            "/dev/null",
            "FD ",
        ]
        .iter()
        .any(|marker| concealed.contains(marker))
    {
        return Err(Error::other("unexpected public descriptor report"));
    }
    if view.debug_bounds(WRONG).is_some()
        || ROWS.iter().any(|label| view.debug_bounds(label).is_some())
        || view.debug_bounds("Reveal files").is_some() != pairs.is_some()
        || view.debug_bounds("Reveal sockets").is_some() != pairs.is_some()
    {
        return Err(Error::other("unexpected rows or controls before reveal"));
    }
    Ok(())
}

fn public_counts(pairs: Option<usize>) -> Value {
    let Some(pairs) = pairs else {
        let missing = json!({"status":"No observation"});
        return json!({"files":missing, "network":missing});
    };
    let observed = json!({
        "status":"Observed", "listed":10 + 2 * pairs, "missed":0, "denied":0,
        "unsupported":2, "truncated":false
    });
    let mut counts = json!({"files":observed, "network":observed});
    counts["files"]["count"] = (5 + pairs).into();
    counts["files"]["local_sockets"] = 1.into();
    counts["network"]["count"] = (3 + pairs).into();
    counts["network"]["listeners"] = (1 + pairs).into();
    counts
}

// Only the positions of matching notes reach GPUI's debug selectors.
// A page with the right controls and no rendered rows must fail too.
const WRONG: &str = "unexpected descriptor";
const ROWS: [&str; 8] = [
    "descriptor 1",
    "descriptor 2",
    "descriptor 3",
    "descriptor 4",
    "descriptor 5",
    "descriptor 6",
    "descriptor 7",
    "descriptor 8",
];

struct Expected {
    source: Source,
    first: usize,
    rows: Vec<String>,
}

impl gpui::Global for Expected {}

pub(crate) fn descriptor_row(
    cx: &App,
    source: Source,
    first: usize,
    index: usize,
    text: &str,
) -> String {
    if let Some(expected) = cx.try_global::<Expected>()
        && expected.source == source
        && expected.first == first
        && expected.rows.get(index).is_some_and(|row| row == text)
    {
        return ROWS[index].into();
    }
    WRONG.into()
}

fn verify_lists(
    pages: &mut Pages,
    view: &mut VisualTestContext,
    opened: &Opened,
    pairs: usize,
    concealed: &str,
) -> io::Result<()> {
    for (source, list, count) in [
        (Source::Files, &opened.files, 5 + pairs),
        (Source::Network, &opened.network, 3 + pairs),
    ] {
        let rows = list
            .get(..count)
            .ok_or_else(|| Error::other("missing child handles"))?;
        verify_rows(pages, view, source, rows, concealed)?;
    }
    Ok(())
}

fn verify_rows(
    pages: &mut Pages,
    view: &mut VisualTestContext,
    source: Source,
    rows: &[String],
    concealed: &str,
) -> io::Result<()> {
    let reveal = match source {
        Source::Files => "Reveal files",
        Source::Network => "Reveal sockets",
    };
    for (page, chunk) in rows.chunks(ROWS.len()).enumerate() {
        let first = page * ROWS.len();
        let label = if first == 0 {
            reveal
        } else {
            "Next descriptors"
        };
        let bounds = view
            .debug_bounds(label)
            .ok_or_else(|| Error::other(format!("missing {label}")))?;
        pages.context.update(|cx| {
            cx.set_global(Expected {
                source,
                first,
                rows: chunk.to_vec(),
            });
        });
        view.simulate_click(bounds.center(), Modifiers::none());
        if pages.answer("page") != concealed {
            return Err(Error::other("a local reveal changed the public page"));
        }
        if view.debug_bounds(WRONG).is_some()
            || ROWS[..chunk.len()].iter().any(|label| {
                !view.debug_bounds(label).is_some_and(|bounds| {
                    bounds.size.width > px(0.0) && bounds.size.height > px(0.0)
                })
            })
        {
            return Err(Error::other(format!(
                "{source:?} mismatch at offset {first}"
            )));
        }
    }
    if view.debug_bounds("Next descriptors").is_some() {
        return Err(Error::other("unexpected next page"));
    }
    Ok(())
}
