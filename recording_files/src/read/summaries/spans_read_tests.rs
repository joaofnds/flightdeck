use super::SpansRead;
use crate::level::Level;
use crate::lines::Line;
use crate::read::Evidence;
use crate::read::question::Asked;
use crate::read::summaries::Spans;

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
