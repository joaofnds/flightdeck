//! Drive only the private trial window. No caller can supply a path,
//! an endpoint or a guess to compare against somebody else's recording.
use std::io::{self, Error};

use gpui::{App, Modifiers, VisualTestContext, px};
use recording_files::lifecycle::sensitive::descriptors::Source;
use serde_json::{Value, json};

use super::super::{install_window, success};
use super::{DescriptorAccess, Pages, Trial, trial_command, trial_inspect};

pub(super) fn verify(pages: &mut Pages, trial: &Trial) -> io::Result<String> {
    let window = pages
        .context
        .read(install_window)
        .ok_or_else(|| Error::other("missing trial window"))?;
    let mut view = VisualTestContext::from_window(window.into(), &pages.context);
    trial_command(pages, "resize 1600 1800").map_err(Error::other)?;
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
            for (source, rows) in [(Source::Files, 5 + count), (Source::Network, 3 + count)] {
                verify_rows(pages, &mut view, source, child, rows, &concealed).map_err(
                    |error| Error::other(format!("child {} at tick {tick}: {error}", child + 1)),
                )?;
            }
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
    child: usize,
    source: Source,
    first: usize,
    count: usize,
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
        && index < expected.count
        && let Some(opened) = cx.global::<DescriptorAccess>().0.history.opened.as_deref()
    {
        let rows = match source {
            Source::Files => &opened[expected.child].files,
            Source::Network => &opened[expected.child].network,
        };
        if rows.get(first + index).is_some_and(|row| row == text) {
            return ROWS[index].into();
        }
    }
    WRONG.into()
}

fn verify_rows(
    pages: &mut Pages,
    view: &mut VisualTestContext,
    source: Source,
    child: usize,
    rows: usize,
    concealed: &str,
) -> io::Result<()> {
    let reveal = match source {
        Source::Files => "Reveal files",
        Source::Network => "Reveal sockets",
    };
    for first in (0..rows).step_by(ROWS.len()) {
        let label = if first == 0 {
            reveal
        } else {
            "Next descriptors"
        };
        let bounds = view
            .debug_bounds(label)
            .ok_or_else(|| Error::other(format!("missing {label}")))?;
        let count = (rows - first).min(ROWS.len());
        pages.context.update(|cx| {
            cx.set_global(Expected {
                child,
                source,
                first,
                count,
            });
        });
        view.simulate_click(bounds.center(), Modifiers::none());
        if pages.answer("page") != concealed {
            return Err(Error::other("a local reveal changed the public page"));
        }
        if view.debug_bounds(WRONG).is_some()
            || ROWS[..count].iter().any(|label| {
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
