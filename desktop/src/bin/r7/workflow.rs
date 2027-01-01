use super::{Suite, memory, report, require};
use serde_json::{Value, json};
use std::io;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The generated process that reaches the peak, by its boot and its kernel ID.
const PROCESS: &str = "00000000000000000000000000000001:1";

/// How long the page rests before each timed action, so that none waits for the last.
const SETTLED: Duration = Duration::from_millis(200);

/// How far before the second of a timed hover the pointer comes from.
const HOVER_FROM_SECONDS: u64 = 180;

pub(super) fn exercise(
    suite: &Suite<'_>,
    mode: &str,
    pid: u32,
    result: &mut Value,
) -> io::Result<()> {
    for action in [
        "resize 1320 900",
        "show",
        "profile-resume",
        "navigate everything",
        "hover none",
    ] {
        suite.ask(action)?;
    }
    let state = suite.ready("everything")?;
    require(
        state["viewport"]["width"].as_f64() == Some(1320.0)
            && state["viewport"]["height"].as_f64() == Some(900.0),
        "unexpected viewport",
    )?;
    *result = json!({"focused_at_start":state["window_active"],
        "reduce_motion":state["reduce_motion"],
        "viewport":state["viewport"],"scale":state["scale"],"failed":false});
    if mode == "--motion" {
        motion(suite, pid, result)?;
    } else {
        result["incident"] = incident(suite)?;
        let count = if mode == "--ranked" {
            report::TRIALS
        } else {
            1
        };
        for route in ["everything", "apps-dashboard"] {
            interactions(suite, route, count, result)?;
        }
    }
    Ok(())
}

impl Suite<'_> {
    fn wait(&self, command: &str, accept: impl Fn(&Value) -> bool) -> io::Result<Value> {
        let start = Instant::now();
        for _ in 0..100 {
            let reply = self.ask(command)?;
            if accept(&reply) {
                return Ok(reply);
            }
            if start.elapsed() >= Duration::from_secs(5) {
                break;
            }
            sleep(Duration::from_millis(50));
        }
        Err(io::Error::other(format!("{command} did not settle")))
    }

    fn ready(&self, route: &str) -> io::Result<Value> {
        self.wait("state", |state| {
            state["window_visible"] == true
                && state["files_work"]["published"] == route
                && state["files_work"]["pending"] == false
        })
    }
}

fn incident(suite: &Suite<'_>) -> io::Result<Value> {
    let peak = suite.end - 600;
    // A published page can still be displaying only the seeded recording.
    let first = suite.wait("page", |p| {
        p["status"] == "Live" && p["shown_second"].as_u64().is_some_and(|s| s >= suite.end)
    })?;
    suite.ask("table board-cpu")?;
    let page = suite.ask("page")?;
    let tick = peak_tick(&page, peak)?;
    suite.ask("hold-highest Whole Mac")?;
    suite.ask("table none")?;
    suite.ready("everything")?;
    held(&suite.ask("page")?, peak)?;
    suite.ask("navigate apps-dashboard")?;
    suite.ready("apps-dashboard")?;
    suite.ask("hover none")?;
    let apps = suite.ask("page")?;
    let app = leader(&apps, peak)?;
    suite.ask(&format!("open-app {app}"))?;
    let opened = suite.wait("page", |p| {
        p["board"]["apps"]["rows"][1]["process"].is_string()
    })?;
    opened_app(&opened, peak)?;
    suite.ask("process find")?;
    suite.ask("process search fd_probe_a")?;
    let results = suite.wait("page", |p| p["process"]["results"][0].is_object())?;
    let process = worker(&results, peak)?;
    suite.ask(&format!("process open {process}"))?;
    let detail = suite.wait("page", |p| p["process"]["detail"]["memory"].is_object())?;
    let memory = held_memory(&detail, peak)?;
    suite.ask("process apps")?;
    suite.ask("live")?;
    suite.ask("navigate everything")?;
    suite.ready("everything")?;
    let live = suite.wait("page", |p| {
        p["status"] == "Live"
            && p["held_second"].is_null()
            && p["shown_second"].as_u64().is_some_and(|s| s >= suite.end)
    })?;
    let current = live["shown_second"]
        .as_u64()
        .ok_or_else(|| io::Error::other("no Live second"))?;
    let next = suite.wait("page", |p| {
        p["status"] == "Live" && p["shown_second"].as_u64().is_some_and(|s| s > current)
    })?;
    Ok(
        json!({"peak":tick,"app":app,"process":process,"pid":101,"memory":memory,
        "first_live_second":first["shown_second"],"live_seconds":[current,next["shown_second"]]}),
    )
}

fn peak_tick(page: &Value, peak: u64) -> io::Result<&Value> {
    let rows = page["table"]["rows"].as_array();
    let row = rows
        .and_then(|rows| rows.iter().find(|row| row["cells"][0] == "Whole Mac"))
        .ok_or_else(|| io::Error::other("the Processor table has no Whole Mac"))?;
    let tick = &row["highest_tick"];
    require(
        row["cells"][3] == "90%"
            && row["highest_second"] == peak
            && tick["second"] == peak
            && tick["part"] == 50
            && tick["tick"] == peak
            && tick["run"] == json!(([171_u8; 16])),
        &format!("expected the generated 90% peak of the whole Mac at {peak}, found {row}"),
    )?;
    Ok(tick)
}

fn held(page: &Value, peak: u64) -> io::Result<()> {
    require(
        page["held_second"] == peak && page["shown_second"] == peak,
        &format!(
            "{} expected {peak}, held {}, shown {}, hovered {}",
            page["route"], page["held_second"], page["shown_second"], page["hover_second"]
        ),
    )
}

fn leader(page: &Value, peak: u64) -> io::Result<&str> {
    held(page, peak)?;
    let first = &page["board"]["apps"]["rows"][0];
    require(
        first["name"] == "fd_probe_a" && first["CPU"] == "67%",
        "wrong CPU leader",
    )?;
    first["app"]
        .as_str()
        .ok_or_else(|| io::Error::other("no App key"))
}

/// The table lists the App's one process under it.
fn opened_app(page: &Value, peak: u64) -> io::Result<()> {
    let app = leader(page, peak)?;
    let below = &page["board"]["apps"]["rows"][1];
    require(
        below["app"] == app && below["depth"] == 1 && below["process"] == PROCESS,
        "opening the App listed another process",
    )
}

fn worker(page: &Value, peak: u64) -> io::Result<&str> {
    held(page, peak)?;
    let jobs = &page["process"]["results"];
    require(
        jobs.as_array().is_some_and(|rows| rows.len() == 1)
            && jobs[0]["pid"] == 101
            && jobs[0]["id"] == 1
            && jobs[0]["process"] == PROCESS
            && jobs[0]["name"] == "fd_probe_a",
        "wrong job at the peak",
    )?;
    jobs[0]["process"]
        .as_str()
        .ok_or_else(|| io::Error::other("no process key"))
}

fn held_memory(page: &Value, peak: u64) -> io::Result<&Value> {
    held(page, peak)?;
    let memory = &page["process"]["detail"]["memory"];
    require(
        memory["resident_bytes"] == 1_610_612_736 && memory["footprint_bytes"] == 805_306_368,
        "wrong process memory at peak",
    )?;
    Ok(memory)
}

/// Replay through the public saved-recording path after the recorder has stopped.
/// Select the known second directly because a long trial may have moved the peak out of 15m.
pub(super) fn replay(suite: &Suite<'_>, incident: &Value) -> io::Result<()> {
    let peak = suite.end - 600;
    let mut control = suite.command("flightctl");
    control
        .arg("--recording")
        .arg(suite.root.join("history/recording"));
    for action in [
        "range 60",
        &format!("hold {peak}"),
        "navigate apps-dashboard",
        "page",
        "open-app executable:66645f70726f62655f61",
        "page",
        "process find",
        "process search fd_probe_a",
        "page",
        &format!("process open {PROCESS}"),
        "page",
    ] {
        control.args(["--command", action]);
    }
    let output = suite.output(&mut control, 15)?;
    let replies = output
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<Value>, _>>()?;
    require(
        replies.len() == 11 && replies.iter().all(|r| r["ok"] == true),
        "incomplete replay",
    )?;
    require(
        incident["app"] == leader(&replies[3]["result"], peak)?,
        "changed App",
    )?;
    opened_app(&replies[5]["result"], peak)?;
    require(
        incident["process"] == worker(&replies[8]["result"], peak)?,
        "changed identity",
    )?;
    require(
        &incident["memory"] == held_memory(&replies[10]["result"], peak)?,
        "changed counters",
    )
}

fn interactions(
    suite: &Suite<'_>,
    route: &str,
    count: usize,
    result: &mut Value,
) -> io::Result<()> {
    suite.ask(&format!("navigate {route}"))?;
    suite.ready(route)?;
    suite.ask("range 60")?;
    suite.ready(route)?;
    let mut samples = std::collections::BTreeMap::new();
    for trial in 0..count {
        for minutes in [15_u64, 60] {
            let second =
                suite.end - minutes * (8 + u64::try_from(trial).map_err(io::Error::other)?);
            let mut measure = |name: &str, command: &str| {
                sleep(SETTLED);
                let series = format!("{route}_{minutes}_{name}");
                let times = samples.entry(series.clone()).or_insert_with(Vec::new);
                let elapsed = match measure_action(suite, command, route, second) {
                    Ok(ms) => Some(ms),
                    Err(error) => {
                        result["failed"] = json!(true);
                        result["errors"][route][minutes.to_string()][name]
                            [(trial + 1).to_string()] = json!({
                            "minutes":minutes,"command":command,"error":error.to_string()
                        });
                        None
                    }
                };
                times.push(elapsed);
                let timing = report::timings(times);
                if timing["over_100_ms"] == true {
                    result["failed"] = json!(true);
                }
                result["cpu_frame_or_hover"][series] = timing;
            };
            measure("switch", &format!("profile-range {minutes}"));
            suite.ready(route)?;
            require(
                suite.ask("page")?["range_minutes"] == minutes,
                "range change failed",
            )?;
            measure("hold", &format!("profile-hold {second}"));
            suite.ask("live")?;
            suite.ready(route)?;
            // The Apps dashboard fits the window, so only Everything scrolls.
            let panel = if route == "everything" {
                measure("down", "profile-scroll 760 520 520");
                measure("up", "profile-scroll 760 520 -520");
                "board-cpu"
            } else {
                "board-memory"
            };
            measure("first_hover", &format!("hover {panel} {second}"));
            measure(
                "second_hover",
                &format!("hover {panel} {}", second + minutes * 3),
            );
            suite.ask("hover none")?;
        }
    }
    Ok(())
}

fn measure_action(suite: &Suite<'_>, action: &str, route: &str, second: u64) -> io::Result<f64> {
    if let Some(place) = action.strip_prefix("hover ") {
        return hover_taken(|| measure_hover(suite, place, route));
    }
    let reply = suite.ask(action)?;
    let sample = &reply["sample"];
    require(
        sample["route"] == route
            && sample["files_failure"].is_null()
            && sample["hold_failure"].is_null(),
        "chart read failed",
    )?;
    if action.starts_with("profile-hold") {
        require(
            sample["second"] == second,
            "hold missed the requested second",
        )?;
        held(&suite.ask("page")?, second)?;
    }
    sample["fresh_cpu_frame_ms"]
        .as_f64()
        .ok_or_else(|| io::Error::other("missing CPU frame"))
}

/// What `hover` gives of a hover, which is taken once more where it ended before its readings
/// came, since a new second on a page that follows the Mac moves the graph under the pointer.
fn hover_taken(mut hover: impl FnMut() -> io::Result<Option<f64>>) -> io::Result<f64> {
    for _ in 0..2 {
        if let Some(time) = hover()? {
            return Ok(time);
        }
    }
    Err(io::Error::other(
        "two hovers in a row ended before their readings came",
    ))
}

/// Times a move of the pointer to `place`, a graph and a second of it, from a little before it.
fn measure_hover(suite: &Suite<'_>, place: &str, route: &str) -> io::Result<Option<f64>> {
    let (panel, second) = place
        .split_once(' ')
        .and_then(|(panel, second)| Some((panel, second.parse::<u64>().ok()?)))
        .ok_or_else(|| io::Error::other("no requested hover second"))?;
    // A gliding chart draws itself where its glide ends once the pointer arrives, which can put
    // the next second under it, so let the pointer arrive before the move that is timed.
    suite.ask(&format!("hover {panel} {}", second - HOVER_FROM_SECONDS))?;
    sleep(SETTLED);
    let reply = suite.ask(&format!("hover {place}"))?;
    let id = reply["hover_id"]
        .as_u64()
        .ok_or_else(|| io::Error::other("no hover"))?;
    let report = suite.wait("hovers", hover_reported(id))?;
    hover_time(&report, id, route, second)
}

// A hover enters the history only once, even when it ended before the read.
fn hover_reported(id: u64) -> impl Fn(&Value) -> bool {
    move |report| hover(report, id).is_some()
}

fn hover(report: &Value, id: u64) -> Option<&Value> {
    report["latest"]
        .as_array()?
        .iter()
        .find(|h| h["hover_id"] == id)
}

/// How long hover `id` took, none where it ended before its readings came or they failed.
fn hover_time(report: &Value, id: u64, route: &str, second: u64) -> io::Result<Option<f64>> {
    let hit = hover(report, id).ok_or_else(|| io::Error::other("no matching hover"))?;
    require(
        hit["route"] == route && hit["second"] == second,
        &format!("hover landed on {} at {}", hit["route"], hit["second"]),
    )?;
    Ok(hit["complete_ms"].as_f64())
}

fn motion(suite: &Suite<'_>, pid: u32, result: &mut Value) -> io::Result<()> {
    suite.ask("range 1")?;
    suite.ready("everything")?;
    sleep(Duration::from_secs(4));

    let sequence = [false, true, true, false];
    result["motion"] = json!(vec![Value::Null; sequence.len()]);
    for (index, reduced) in sequence.into_iter().enumerate() {
        suite.ask(if reduced {
            "reduce-motion on"
        } else {
            "reduce-motion off"
        })?;
        sleep(Duration::from_secs(1));
        let before = suite.ask("state")?;
        let wall_start = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let start = memory::desktop(pid)?;
        let clock = Instant::now();
        sleep(Duration::from_secs(8));
        let wall_end = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let end = memory::desktop(pid)?;
        let seconds = clock.elapsed().as_secs_f64();
        let after = suite.ask("state")?;
        let frames = delta(&before, &after, "renders")?;
        require(
            before["reduce_motion"] == reduced
                && after["reduce_motion"] == reduced
                && before["window_visible"] == true
                && after["window_visible"] == true
                && glides(&before) != reduced
                && glides(&after) != reduced,
            "motion setting or activity did not match",
        )?;
        let cpu =
            Duration::from_nanos(delta(&start, &end, "cpu_ns")?).as_secs_f64() * 100.0 / seconds;
        if cpu >= 3.0 {
            result["failed"] = json!(true);
        }
        result["motion"][index] = json!({"reduce_motion":reduced,"frames":frames,
            "wall_start_ms":wall_start.as_millis(),"wall_end_ms":wall_end.as_millis(),
            "seconds":seconds,"cpu_percent":cpu,"start":start,"end":end,
            "focused":[before["window_active"],after["window_active"]]});
    }
    let chart = suite.ask("chart board-graphics")?;
    let points = chart["points"]
        .as_array()
        .ok_or_else(|| io::Error::other("no GPU points"))?;
    for index in 0..sequence.len() {
        let interval = &mut result["motion"][index];
        interval["whole_mac_gpu"] = json!(covered_points(interval, points));
    }
    Ok(())
}

/// Whether the charts move, which macOS does without a frame of the window.
fn glides(state: &Value) -> bool {
    let edges = state["plots"]["edges"].as_object();
    edges.is_some_and(|edges| edges.values().any(|edge| edge["glides"] == true))
}

fn delta(before: &Value, after: &Value, key: &str) -> io::Result<u64> {
    before[key]
        .as_u64()
        .zip(after[key].as_u64())
        .and_then(|(a, b)| b.checked_sub(a))
        .ok_or_else(|| io::Error::other(format!("invalid {key}")))
}

/// Keep only whole wall seconds inside this interval, excluding warmup and generated history.
fn covered_points<'a>(interval: &Value, points: &'a [Value]) -> Vec<&'a Value> {
    let first = interval["wall_start_ms"]
        .as_u64()
        .unwrap_or(u64::MAX)
        .div_ceil(1000);
    let end = interval["wall_end_ms"].as_u64().unwrap_or(0) / 1000;
    points
        .iter()
        .filter(|p| {
            p["first_second"].as_u64().is_some_and(|s| s >= first)
                && p["last_second"].as_u64().is_some_and(|s| s < end)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrelated_hover_completion_cannot_cover_a_miss() {
        // A wheel movement can create an extra preview. Require the issued ID and target.
        let history = json!({"latest":[
            {"hover_id":5, "route":"apps-dashboard", "second":18, "complete_ms":1.0},
            {"hover_id":4, "route":"everything", "second":19, "complete_ms":7.0},
            {"hover_id":3, "route":"apps-dashboard", "second":18, "complete_ms":null}
        ]});
        assert_eq!(
            hover_time(&history, 4, "everything", 19)
                .unwrap()
                .map(f64::to_bits),
            Some(7_f64.to_bits())
        );
        assert!(hover_time(&history, 4, "apps-dashboard", 19).is_err());
        assert!(hover_time(&history, 4, "everything", 18).is_err());
        assert!(hover_reported(3)(&history));
        assert!(!hover_reported(2)(&history));
        assert_eq!(
            hover_time(&history, 3, "apps-dashboard", 18)
                .unwrap()
                .map(f64::to_bits),
            None
        );
        assert!(hover_time(&history, 2, "apps-dashboard", 18).is_err());
    }

    #[test]
    fn a_hover_that_a_new_second_ends_is_taken_once_more() {
        // A new second moves the graph under a pointer at rest, which ends the hover of the last.
        // Give no time for the first hover and one for the second, and expect the second's.
        let mut hovers = [None, Some(12.0)].into_iter();

        let time = hover_taken(|| Ok(hovers.next().unwrap())).unwrap();

        assert_eq!(time.to_bits(), 12_f64.to_bits());
    }

    #[test]
    fn a_hover_that_never_gets_its_readings_is_a_miss() {
        // Two in a row end for a reason other than the second that came. Give no time for either,
        // and expect the error that counts as a miss.
        let mut hovers = [None, None].into_iter();

        let miss = hover_taken(|| Ok(hovers.next().unwrap())).unwrap_err();

        assert_eq!(
            miss.to_string(),
            "two hovers in a row ended before their readings came"
        );
    }

    #[test]
    fn a_busier_second_of_this_mac_is_named_as_the_peak_found() {
        // The Mac's own readings follow the generated ones. Let one of them pass the generated
        // peak.
        let page = json!({"table":{"rows":[{
            "cells":["Whole Mac", "35%", "22%", "97%"], "highest_second":1700,
            "highest_tick":{"second":1700, "part":0, "tick":41, "run":([7_u8; 16])}
        }]}});

        let error = peak_tick(&page, 1000).unwrap_err().to_string();

        assert!(
            error.contains("90% peak of the whole Mac at 1000"),
            "{error}"
        );
        assert!(error.contains(r#""97%""#), "{error}");
        assert!(error.contains(r#""highest_second":1700"#), "{error}");
    }

    #[test]
    fn finding_the_right_process_cannot_excuse_opening_another_app() {
        // A process search over the whole Mac can succeed after opening the wrong row.
        let mut page = json!({"held_second":20,"shown_second":20,"board":{"apps":{"rows":[
            {"app":"executable:61", "name":"fd_probe_a", "CPU":"67%", "depth":0},
            {"app":"executable:62", "process":PROCESS, "depth":1}
        ]}}});
        assert!(opened_app(&page, 20).is_err());
        page["board"]["apps"]["rows"][1]["app"] = json!("executable:61");
        opened_app(&page, 20).unwrap();
        assert!(opened_app(&page, 21).is_err());
    }

    #[test]
    fn a_motion_interval_leaves_out_both_partial_seconds() {
        // Use a three-second chart and place both boundaries within a second.
        let points = [1, 2, 3].map(|s| json!({"first_second":s,"last_second":s}));
        let window = json!({"wall_start_ms":1001,"wall_end_ms":3999});
        assert_eq!(covered_points(&window, &points), [&points[1]]);
    }
}
