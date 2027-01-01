use super::SpansRead;
use crate::level::Level;
use crate::lines::Line;
use crate::read::question::Asked;
use crate::read::summaries::Spans;
use crate::read::{Evidence, Points, ReadingName};

#[test]
fn a_tick_that_counts_no_line_is_one_the_line_misses() {
    // Goal: a chart says how many readings a line lacks, a tick with only a baseline among them.
    // Method: give one minute three ticks of which one measured the line, and a later minute one
    // tick and no line, then read what is behind both.
    let asked = Asked {
        lines: &[Line::CpuBusy],
        questions: &[],
    };
    let mut spans = Spans::of(Level::Minute, 0..180, asked);
    spans.add_ticks(5, 3);
    spans.add_ticks(125, 1);
    let measured = spans.line_take(5, 0, |line| {
        line.count.ticks = 1;
        line.count.evidence.measured = 1;
    });
    assert!(measured.is_some());

    let read = SpansRead::of(&spans);

    let evidence: Vec<_> = (0..read.count())
        .map(|index| read.evidence(index, 0))
        .collect();
    assert_eq!(
        evidence,
        [
            Evidence {
                measured: 1,
                missing: 2,
                ..Evidence::default()
            },
            Evidence {
                missing: 1,
                ..Evidence::default()
            }
        ]
    );
}

/// Four spans of the network, each of a tick in which an interface received 300 bytes a second and
/// one in which it received 100, sending 20 in both: one built by Flightdeck 0.8.32, which holds no
/// line of both ways, one built since, one that holds no more of a way than what was received, and
/// one 0.8.32 built that lacks what was sent in the first tick.
fn network_spans(points: &Points, level: Level) -> Spans {
    let name = |wall_second| ReadingName {
        wall_second,
        run: [1; 16],
        part: 0,
        tick: wall_second,
    };
    let length = level.span_seconds();
    let mut spans = Spans::of(level, 0..4 * length, points.asked());
    for (span, tick) in (0..4).flat_map(|span| [(span, 0), (span, 1)]) {
        let second = span * length + tick;
        spans.add_ticks(second, 1);
        let received = if tick == 0 { 300.0 } else { 100.0 };
        for (position, &line) in points.lines().iter().enumerate() {
            let (held, value) = match line {
                Line::NetworkReceived => (true, received),
                Line::NetworkSent => (span < 2 || (span, tick) == (3, 1), 20.0),
                _ => (span == 1, received + 20.0),
            };
            if held {
                let taken = spans.line_take(second, position, |line| {
                    line.values.add(value, name(second));
                    line.count.ticks += 1;
                    line.count.evidence.measured += 1;
                });
                assert!(taken.is_some());
            }
        }
    }
    spans
}

#[test]
fn the_network_of_a_span_built_without_its_line_is_both_ways_added_up() {
    // Goal: the network's graph goes on over the days Flightdeck 0.8.33 and before built, with
    // the mean it would have and no highest second, which those files never say.
    // Method: ask for the network both ways alone at each level of summaries, over a span without
    // that line, one with it, one of which nobody read what was sent, and one without the line that
    // lacks what was sent in one of its seconds.
    for level in [
        Level::TenSeconds,
        Level::Minute,
        Level::TenMinutes,
        Level::Hour,
    ] {
        let mut points = Points::new(&[Line::NetworkReceivedSent]);
        points.level = level;
        let both = Line::NetworkReceivedSent;

        network_spans(&points, level).points(&mut points);

        let read = |index| (points.value(index, both), points.seconds_read(index, both));
        assert_eq!(
            [0, 1, 2, 3].map(read),
            [
                (Some(220.0), 2),
                (Some(220.0), 2),
                (None, 0),
                (Some(220.0), 1)
            ]
        );
        let highest = |index| points.high(index, both).map(|high| high.value);
        assert_eq!([0, 1, 2, 3].map(highest), [None, Some(320.0), None, None]);
        let measured = |index| points.evidence(index, both).measured;
        assert_eq!([0, 1, 2, 3].map(measured), [2, 2, 0, 1]);
    }
}
