use super::SpanLines;
use crate::read::ReadingName;
use crate::read::summaries::LineSpan;
use crate::summary::LineSummary;

/// A line whose only reading is `value`.
fn line(value: f64) -> LineSpan {
    let name = ReadingName {
        wall_second: 0,
        run: [0; 16],
        part: 0,
        tick: 0,
    };
    let mut values = LineSummary::default();
    values.add(value, name);
    LineSpan {
        values,
        ..LineSpan::default()
    }
}

/// The means of each span's lines, by the span's first wall second.
fn means(spans: &SpanLines) -> Vec<(u64, Vec<Option<f64>>)> {
    let mean = |line: &LineSpan| line.values.mean();
    (spans.iter())
        .map(|(start, lines)| (start, lines.iter().map(mean).collect()))
        .collect()
}

#[test]
fn spans_that_come_out_of_order_keep_their_own_lines_and_read_oldest_first() {
    // Goal: an hour read after the one that follows it changes nothing of either, and sums add up
    // in the same order on every read. Method: give the later of two spans its lines first, then
    // the earlier one, then add to the later one again.
    let mut spans = SpanLines::new(2);

    spans.of_mut(120)[0] = line(3.0);
    spans.of_mut(60)[1] = line(5.0);
    spans.of_mut(120)[1] = line(7.0);

    assert_eq!(
        means(&spans),
        [
            (60, vec![None, Some(5.0)]),
            (120, vec![Some(3.0), Some(7.0)])
        ]
    );
}

#[test]
fn a_read_of_no_line_still_has_its_spans() {
    // Goal: a file read for its Apps alone gives its spans, which have no line. Method: ask for a
    // span of a table of no lines.
    let mut spans = SpanLines::new(0);

    assert!(spans.of_mut(60).is_empty());

    assert_eq!(means(&spans), [(60, Vec::new())]);
    assert!(spans.of(0).is_none());
}
