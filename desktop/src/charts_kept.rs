//! What the next picture of a plot keeps of the last one. A chart that moves on draws the curves it
//! drew before with a point more at their end, and drawing all of them again for that point took
//! most of what a chart of many Apps costs. So a picture takes the seconds that look the same from
//! the last one, and draws the rest.
use super::content::{Content, Dot, Trace};

/// The second up to which `next` draws what `last` did, none where nothing in view stays. A chart
/// of rows has none, since its rectangles take next to no time.
pub(super) fn kept_until(last: &Content, next: &Content) -> Option<u64> {
    let first = next.strip.first;
    let sized = last.strip.draws_alike(next.strip) && last.strip.first <= first;
    let scaled = last.scale == next.scale && last.rules == next.rules && last.bend == next.bend;
    let rows = !last.fills.is_empty() || !next.fills.is_empty();
    if !sized || !scaled || rows {
        return None;
    }

    let until = last.read.min(next.read);
    let until = until.min(kept_until_ticks((&last.ticks, &next.ticks), first));
    let until = until.min(kept_until_traces((&last.traces, &next.traces), first));
    (until > first).then_some(until)
}

/// The first tick from `first` on that the two do not share.
fn kept_until_ticks((last, next): (&[u64], &[u64]), first: u64) -> u64 {
    let seen = |ticks: &[u64]| ticks.partition_point(|tick| *tick < first);
    let (last, next) = (&last[seen(last)..], &next[seen(next)..]);
    let shared = last
        .iter()
        .zip(next)
        .take_while(|(last, next)| last == next);
    let shared = shared.count();
    let parted = last[shared..].iter().chain(&next[shared..]);
    parted.copied().min().unwrap_or(u64::MAX)
}

/// The second from which on the curves of the two part, each painted in the order given. A layer
/// draws nothing while it has no height, as before its App starts.
fn kept_until_traces((last, next): (&[Trace], &[Trace]), first: u64) -> u64 {
    let drawn = |trace: &Trace, dot: &&Dot| {
        dot.end > first && (!trace.look.is_layer() || dot.top > dot.bottom)
    };
    let start = |trace: &&Trace| {
        let dot = trace.dots.iter().find(|dot| drawn(trace, dot))?;
        Some(dot.start.max(first))
    };
    let shown = |traces: &'_ [Trace]| -> Vec<(u64, usize)> {
        let starts = traces.iter().enumerate();
        let starts = starts.filter_map(|(index, trace)| Some((start(&trace)?, index)));
        starts.collect()
    };
    let (last_shown, next_shown) = (shown(last), shown(next));
    let (mut last_left, mut next_left) = (&last_shown[..], &next_shown[..]);

    let mut until = u64::MAX;
    while let (Some((before, last_at)), Some((after, next_at))) =
        (last_left.first(), next_left.first())
    {
        match kept_until_trace((&last[*last_at], &next[*next_at]), first) {
            Some(second) => {
                until = until.min(second);
                (last_left, next_left) = (&last_left[1..], &next_left[1..]);
            }
            // The one that starts later is only in one of the two, and those around it go on.
            None if before > after => {
                until = until.min(*before);
                last_left = &last_left[1..];
            }
            None => {
                until = until.min(*after);
                next_left = &next_left[1..];
            }
        }
    }
    let left = last_left.iter().chain(next_left);
    left.map(|(start, _)| *start).fold(until, u64::min)
}

/// The same for one curve, none where `next` is another one than `last`.
fn kept_until_trace((last, next): (&Trace, &Trace), first: u64) -> Option<u64> {
    let start = next.dots.first()?;
    let lead = last.dots.partition_point(|dot| dot.end < start.end);
    // A curve leaves out the points that ended before it came into view.
    let goes_on = lead == 0 || start.end <= first;
    if last.look != next.look || last.dots.get(lead) != Some(start) || !goes_on {
        return None;
    }

    let last = &last.dots[lead..];
    let pairs = last.iter().zip(&next.dots);
    let alike = pairs.take_while(|(last, next)| last == next).count();
    if alike == last.len() && alike == next.dots.len() {
        return Some(u64::MAX);
    }
    // A curve bends into a point by the one after it.
    Some(next.dots[alike - 1].start)
}

#[cfg(test)]
#[path = "charts_kept_tests.rs"]
mod tests;
