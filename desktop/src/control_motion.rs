//! Watches how the charts move on the screen for a while, so a stall, a step back or a bare edge is
//! a number and not a matter of catching it with the eye.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{App, Entity, Global, Task};
use serde_json::{Value, json};

use crate::live_dashboard::LiveDashboard;
use crate::live_plot::Standing;

/// The longest one watch lasts.
const WATCH_MAX: Duration = Duration::from_mins(10);
/// How long passes between two looks, less than a frame of the fastest screen.
const LOOK: Duration = Duration::from_millis(4);
/// A place of a chart that differs by less is the same, in pixels.
const SAME_PIXELS_MAX: f64 = 0.01;

/// The watch under way, whose task ends with it.
#[derive(Default)]
struct Watching(Option<(Rc<RefCell<Watch>>, Task<()>)>);

impl Global for Watching {}

/// What a watch saw so far.
struct Watch {
    walks: BTreeMap<String, Walk>,
    begun: Instant,
    looks: u32,
    looked: Instant,
    /// The longest the page kept the watch from looking.
    unlooked: Duration,
}

pub(super) fn execute(
    word: &str,
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    match word {
        "start" => {
            start(dashboard, cx);
            Ok(Value::Null)
        }
        "stop" => stop(cx),
        other => Err(format!("motion takes start or stop, not {other}")),
    }
}

/// Begins to watch the charts, in place of any watch before it.
fn start(dashboard: &Entity<LiveDashboard>, cx: &mut App) {
    let begun = Instant::now();
    let watch = Rc::new(RefCell::new(Watch::new(begun)));
    let (seen, page) = (Rc::clone(&watch), dashboard.downgrade());
    let task = cx.spawn(async move |cx| {
        while begun.elapsed() < WATCH_MAX {
            cx.background_executor().timer(LOOK).await;
            let now = Instant::now();
            // The page has closed where it cannot be read, and its charts move no longer.
            let Ok(standing) = page.read_with(cx, |page, _| page.plots.standing(now)) else {
                return;
            };
            seen.borrow_mut().look(now, standing);
        }
    });
    cx.set_global(Watching(Some((watch, task))));
}

/// Ends the watch and says what it saw.
fn stop(cx: &mut App) -> Result<Value, String> {
    let watching = cx.default_global::<Watching>().0.take();
    let (watch, _) = watching.ok_or("no watch is under way; motion start begins one")?;
    let report = watch.borrow().report();
    Ok(report)
}

impl Watch {
    fn new(begun: Instant) -> Self {
        Self {
            walks: BTreeMap::new(),
            begun,
            looks: 0,
            looked: begun,
            unlooked: Duration::ZERO,
        }
    }

    fn look(&mut self, now: Instant, standing: Vec<(String, Standing)>) {
        self.unlooked = self.unlooked.max(now - self.looked);
        self.looked = now;
        self.looks += 1;
        for (key, stands) in standing {
            let walk = self.walks.entry(key);
            let walk = walk.or_insert_with(|| Walk::new(now, &stands));
            // A chart that was scrolled away moved where no one saw it.
            if walk.seen + 1 < self.looks {
                (walk.right, walk.stood) = (stands.right, (now, now));
            }
            walk.seen = self.looks;
            walk.look(now, &stands);
        }
    }

    fn report(&self) -> Value {
        let walks = &self.walks;
        let charts: serde_json::Map<String, Value> = walks
            .iter()
            .map(|(key, walk)| (key.clone(), walk.report()))
            .collect();
        let most = |of: fn(&Walk) -> f64| walks.values().map(of).fold(0.0, f64::max);
        let spare = walks.values().map(|walk| walk.spare_seconds_min * 1e3);
        json!({
            "seconds": self.begun.elapsed().as_secs_f64(),
            "looks": self.looks,
            "longest_unlooked_ms": self.unlooked.as_secs_f64() * 1e3,
            "worst": {
                "stood_ms": most(|walk| walk.stood_seconds_max * 1e3),
                "leap_pixels": most(|walk| walk.leap_pixels_max),
                "back_pixels": most(|walk| walk.back_pixels_max),
                "off_pixels": most(|walk| walk.off_pixels_max),
                "spare_ms": spare.reduce(f64::min),
                "bare_looks": walks.values().map(|walk| walk.bare).max(),
                "redrawn_seconds": walks.values().map(Walk::redrawn).max(),
            },
            "charts": charts,
        })
    }
}

/// How one chart moved.
struct Walk {
    right: f64,
    /// The last look that found it on the page.
    seen: u32,
    /// When it was first and last seen where it stands.
    stood: (Instant, Instant),
    steps: u32,
    stood_seconds_max: f64,
    leap_pixels_max: f64,
    back_pixels_max: f64,
    /// The farthest it stood from where the clock has it.
    off_pixels_max: f64,
    /// The least it still had to go on with before its next reading came, below zero where it
    /// showed time without it.
    spare_seconds_min: f64,
    /// How many looks found a part of its plot that no picture covered.
    bare: u32,
    redrawn: (usize, usize),
}

impl Walk {
    fn new(now: Instant, stands: &Standing) -> Self {
        Self {
            right: stands.right,
            seen: 0,
            stood: (now, now),
            steps: 0,
            stood_seconds_max: 0.0,
            leap_pixels_max: 0.0,
            back_pixels_max: 0.0,
            off_pixels_max: 0.0,
            spare_seconds_min: f64::INFINITY,
            bare: 0,
            redrawn: (stands.redrawn, stands.redrawn),
        }
    }

    fn look(&mut self, now: Instant, stands: &Standing) {
        let pixels = (stands.right - self.right) * stands.pixels_per_second;
        let off = (stands.right - stands.due).abs() * stands.pixels_per_second;
        self.off_pixels_max = self.off_pixels_max.max(off);
        self.spare_seconds_min = self.spare_seconds_min.min(stands.spare);
        self.bare += u32::from(stands.bare);
        self.redrawn.1 = self.redrawn.1.max(stands.redrawn);
        if pixels.abs() < SAME_PIXELS_MAX {
            self.stood.1 = now;
            let stood = (self.stood.1 - self.stood.0).as_secs_f64();
            self.stood_seconds_max = self.stood_seconds_max.max(stood);
            return;
        }
        self.steps += 1;
        self.leap_pixels_max = self.leap_pixels_max.max(pixels);
        self.back_pixels_max = self.back_pixels_max.max(-pixels);
        self.right = stands.right;
        self.stood = (now, now);
    }

    fn redrawn(&self) -> usize {
        self.redrawn.1 - self.redrawn.0
    }

    fn report(&self) -> Value {
        json!({
            "steps": self.steps,
            "stood_ms": self.stood_seconds_max * 1e3,
            "leap_pixels": self.leap_pixels_max,
            "back_pixels": self.back_pixels_max,
            "off_pixels": self.off_pixels_max,
            "bare_looks": self.bare,
            "redrawn_seconds": self.redrawn(),
        })
    }
}

#[cfg(test)]
mod tests {
    use num_traits::ToPrimitive;

    use super::*;

    /// How many pixels a chart leapt that stood at the seconds `places` one look after another,
    /// with none for a look that found it off the page.
    fn leapt(places: &[Option<f64>]) -> u64 {
        let begun = Instant::now();
        let mut watch = Watch::new(begun);
        for place in places {
            let stands = |right: f64| Standing {
                right,
                due: right,
                pixels_per_second: 10.0,
                spare: 2.0,
                bare: false,
                redrawn: 0,
            };
            let standing = place.map(|right| ("cpu".to_owned(), stands(right)));
            watch.look(begun, standing.into_iter().collect());
        }
        let leapt = watch.walks["cpu"].leap_pixels_max.round();
        leapt.to_u64().unwrap()
    }

    #[test]
    fn a_chart_scrolled_away_leaps_only_where_it_is_seen() {
        // Goal: a chart that comes back into view has moved on meanwhile, which no one saw.
        assert_eq!(leapt(&[Some(1.0), None, None, Some(3.0)]), 0);
        assert_eq!(leapt(&[Some(1.0), None, Some(3.0), Some(4.0)]), 10);
        assert_eq!(leapt(&[Some(1.0), Some(3.0)]), 20);
    }
}
