//! Inspect two overlapping lifetimes through the recorder's own helper.
use super::{
    Child, Opened, Recorded, Recorder, Worker, controlled, create_recording_child, io,
    recorded_finish, recorded_identity, recorded_points, recorded_start, recorded_wait,
};

pub(crate) struct Children {
    pub first: Recorded,
    pub second: Recorded,
    pub recorder: Recorded,
    pub controller: Recorded,
    pub overlap: u64,
}

const TICKS: u8 = 10;

pub(crate) fn recorded_children<T>(
    inspect: impl FnOnce(&Children) -> Result<T, String>,
    reopen: impl FnOnce(&Children, &[u64], &T) -> Result<String, String>,
) -> Result<String, String> {
    let (children, live) = controlled(|first| {
        let controller = recorded_identity(std::process::id())?;
        let scope = format!("children:{}", controller.id);
        let mut recorder =
            recorded_start(&scope, Recorder::Live { flush_ticks: 1 }, u64::from(TICKS))?;

        let result = recorded_overlap(first, &mut recorder, controller, inspect);
        recorded_finish(&mut recorder)?;
        result
    })?;

    let answer = recorded_times(&children.first, usize::from(TICKS))
        .map_err(|error| error.to_string())
        .and_then(|times| reopen(&children, &times, &live));
    std::fs::remove_dir_all(scratch::directory().join("descriptors"))
        .map_err(|error| format!("trial cleanup failed: {}", error.kind()))?;
    answer
}

fn recorded_overlap<T>(
    first: &mut Worker,
    recorder: &mut Child,
    controller: Recorded,
    inspect: impl FnOnce(&Children) -> Result<T, String>,
) -> io::Result<(Children, T)> {
    recorded_wait(recorder, 1)?;
    let result = create_recording_child(|second| {
        first.add_pair()?;
        for _ in 0..4 {
            second.add_pair()?;
        }
        let mut first_record = recorded_identity(first.process.id())?;
        let mut second_record = recorded_identity(second.process.id())?;
        if cfg!(debug_assertions) {
            first_record.opened = Some(Opened::request(&mut first.control)?);
            second_record.opened = Some(Opened::request(&mut second.control)?);
        }

        // A sweep may already be in progress when both workers acknowledge
        // their handles. Skip that sweep and wait for the next one to publish.
        let overlap = recorded_points(&first_record)?.count() + 2;
        recorded_wait(recorder, overlap)?;
        let times = recorded_times(&first_record, overlap)?;
        let children = Children {
            first: first_record,
            second: second_record,
            recorder: recorded_identity(recorder.id())?,
            controller,
            overlap: times[overlap - 1],
        };
        let live = inspect(&children).map_err(io::Error::other)?;
        Ok((children, live))
    })?;

    if recorder.try_wait()?.is_some() {
        return Err(io::Error::other(
            "collector stopped before the second child exited",
        ));
    }

    Ok(result)
}

// The card selects a wall second. Two ticks sharing that second would
// silently select the later one. Refuse ambiguous holds and skipped ticks.
fn recorded_times(trial: &Recorded, through: usize) -> io::Result<Vec<u64>> {
    let points = recorded_points(trial)?;
    let readings = (0..points.count()).map(|i| (points.place(i).tick, points.wall_second(i)));
    continuous_times(readings, through)
}

fn continuous_times(
    readings: impl Iterator<Item = (u64, u64)>,
    through: usize,
) -> io::Result<Vec<u64>> {
    let mut times = Vec::with_capacity(usize::from(TICKS));
    for (expected, (tick, time)) in (1_u64..).zip(readings) {
        if tick != expected || times.last().is_some_and(|&last| last >= time) {
            return Err(io::Error::other("missing or ambiguous trial tick"));
        }
        times.push(time);
    }
    if times.len() < through {
        return Err(io::Error::other("incomplete trial recording"));
    }
    Ok(times)
}

#[test]
fn the_held_seconds_require_every_tick_in_order_and_distinct_wall_seconds() {
    // Removing an intermediate tick or merging its wall second must fail
    // even if the last tick still opens successfully.
    let check = |rows: &[(u64, u64)]| continuous_times(rows.iter().copied(), 3);
    assert_eq!(check(&[(1, 10), (2, 11), (3, 12)]).unwrap(), [10, 11, 12]);
    assert!(check(&[(1, 10), (3, 12), (4, 13)]).is_err());
    assert!(check(&[(1, 10), (2, 10), (3, 12)]).is_err());
    assert!(check(&[(1, 10), (2, 11)]).is_err());
}
