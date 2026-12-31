use super::{PackedLine, SpanLines};
use crate::lines::counts::Count;
use crate::read::summaries::LineSpan;
use crate::read::{Evidence, ReadingName};
use crate::summary::LineSummary;

const NAME: ReadingName = ReadingName {
    wall_second: 1_800_000_000,
    run: [1; 16],
    part: 2,
    tick: 40,
};

/// A line whose only reading is `value`, which `name` read.
fn line(value: f64, name: ReadingName) -> LineSpan {
    let mut values = LineSummary::default();
    values.add(value, name);
    LineSpan {
        values,
        count: Count {
            ticks: 1,
            evidence: Evidence {
                measured: 1,
                ..Evidence::default()
            },
        },
    }
}

/// `line` as spans give it back.
fn kept(line: &LineSpan) -> LineSpan {
    let mut spans = SpanLines::new(1);
    spans.change(60, 0, |kept| *kept = *line);
    spans.line(0, 0)
}

fn same(one: &LineSpan, other: &LineSpan) {
    assert_eq!(one.values, other.values);
    assert_eq!(one.count.ticks, other.count.ticks);
    assert_eq!(one.count.evidence, other.count.evidence);
}

/// The means of each span's lines, by the span's first wall second.
fn means(spans: &SpanLines) -> Vec<(u64, Vec<Option<f64>>)> {
    (spans.iter())
        .map(|(start, lines)| (start, lines.map(|line| line.values.mean()).collect()))
        .collect()
}

#[test]
fn spans_that_come_out_of_order_keep_their_own_lines_and_read_oldest_first() {
    // Goal: an hour read after the one that follows it changes nothing of either, and sums add up
    // in the same order on every read. Method: give the later of two spans its lines first, then
    // the earlier one, then add to the later one again.
    let mut spans = SpanLines::new(2);

    spans.change(120, 0, |kept| *kept = line(3.0, NAME));
    spans.change(60, 1, |kept| *kept = line(5.0, NAME));
    spans.change(120, 1, |kept| *kept = line(7.0, NAME));

    assert_eq!(
        means(&spans),
        [
            (60, vec![None, Some(5.0)]),
            (120, vec![Some(3.0), Some(7.0)])
        ]
    );
}

#[test]
fn a_summary_reads_back_as_it_was_given() {
    // Goal: a summary loses nothing in the smaller size it is kept in, whatever it counts and
    // whichever reading was its highest. Method: keep one with a different number in each place,
    // two no second read, and one with each count too large for the smaller place.
    let evidence = Evidence {
        measured: 3,
        missing: 4,
        refused: 5,
        dropped: 6,
    };
    let count = Count { ticks: 7, evidence };
    let mut values = line(-1.5, NAME).values;
    values.add(0.25, NAME);
    let full = LineSpan { values, count };
    let mut lines = vec![full, LineSpan { count, ..EMPTY }, EMPTY];
    let large = u64::from(u32::MAX) + 1;
    let of_evidence = |evidence| LineSpan {
        count: Count { evidence, ..count },
        ..full
    };
    lines.push(LineSpan {
        values: LineSummary {
            count: large,
            ..full.values
        },
        ..full
    });
    lines.push(LineSpan {
        count: Count {
            ticks: large,
            ..count
        },
        ..full
    });
    for evidence in [
        Evidence {
            measured: large,
            ..evidence
        },
        Evidence {
            missing: large,
            ..evidence
        },
        Evidence {
            refused: large,
            ..evidence
        },
        Evidence {
            dropped: large,
            ..evidence
        },
    ] {
        lines.push(of_evidence(evidence));
    }

    for line in &lines {
        same(&kept(line), line);
    }
}

const EMPTY: LineSpan = LineSpan {
    values: LineSummary {
        count: 0,
        sum: 0.0,
        high: None,
    },
    count: Count {
        ticks: 0,
        evidence: Evidence {
            measured: 0,
            missing: 0,
            refused: 0,
            dropped: 0,
        },
    },
};

#[test]
fn a_summary_that_no_longer_fits_its_place_takes_more_in() {
    // Goal: a count that outgrows the smaller place goes on adding up, and is charged for the room
    // it then takes. Method: bring a count to the last the place holds, then past it twice.
    let mut spans = SpanLines::new(1);
    let ticks = |spans: &SpanLines| spans.line(0, 0).count.ticks;
    spans.change(60, 0, |line| line.count.ticks = u64::from(u32::MAX) - 1);
    let within = spans.kept_bytes();

    spans.change(60, 0, |line| line.count.ticks += 1);
    let past = spans.kept_bytes();
    spans.change(60, 0, |line| line.count.ticks += 1);

    assert_eq!(ticks(&spans), u64::from(u32::MAX) + 1);
    assert_eq!(past, within + size_of::<(usize, LineSpan)>());
    assert_eq!(spans.kept_bytes(), past);
    spans.change(60, 0, |line| line.count.ticks = 1);
    assert_eq!(spans.kept_bytes(), within);
}

#[test]
fn a_day_of_lines_takes_half_of_what_its_summaries_would() {
    // Goal: the charts of a day fit in the app's memory while the user edits a dashboard, which
    // reads every line there is. Method: give a day of minutes 100 lines each and compare what
    // they keep with their summaries.
    let mut spans = SpanLines::with_room(100, 1_440);
    let room = spans.summaries.capacity();

    for minute in 0..1_440 {
        for position in 0..100 {
            let name = ReadingName {
                wall_second: NAME.wall_second + minute * 60,
                tick: minute * 60,
                part: u32::try_from(minute).unwrap(),
                ..NAME
            };
            spans.change(minute * 60, position, |kept| *kept = line(1.0, name));
        }
    }

    let places = 1_440 * size_of::<(u64, usize)>();
    let summaries = 144_000 * size_of::<LineSpan>();
    assert!(spans.kept_bytes() < places + summaries / 2 + 1_024);
    assert_eq!(spans.summaries.len(), 144_000);
    assert_eq!(spans.summaries.capacity(), room);
    assert_eq!(room, 144_000);
}

#[test]
fn room_for_more_than_a_read_may_keep_is_not_asked_for() {
    // Goal: a read of a range longer than any recording fails on what it finds, and not on the
    // memory it asks for first. Method: ask for the spans of every second there is.
    let spans = SpanLines::with_room(100, usize::MAX);

    let room = spans.summaries.capacity() * size_of::<PackedLine>();
    assert!(room <= crate::read::open_cache::POINT_BYTES_MAX);
}
