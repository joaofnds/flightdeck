use super::LineExtremes;
use crate::data::{LineReach, Peak};

/// What a value reached at tick `tick` of run `run`.
fn reach(run: u8, tick: u32) -> LineReach {
    LineReach {
        high: f64::from(tick) / 3.0,
        peak: Peak {
            wall_second: 1_800_000_000 + u64::from(tick),
            run: [run; 16],
            part: 1,
            tick: u64::from(tick),
        },
    }
}

#[test]
fn each_value_names_the_reading_it_was_given() {
    // Goal: holding a line's highest reading holds the very second that read it, across a restart
    // of the recorder too. Method: give a line a reading of each of two runs with a value that
    // names none between them, and read each value and the place past the last.
    let line: LineExtremes = [Some(reach(1, 7)), None, Some(reach(2, 3))]
        .into_iter()
        .collect();

    let read: Vec<_> = (0..4).map(|index| line.at(index)).collect();

    assert_eq!(read, [Some(reach(1, 7)), None, Some(reach(2, 3)), None]);
}

#[test]
fn a_cut_line_reaches_what_its_own_values_do() {
    // Goal: a chart over part of what its plot draws names the readings of that part alone, and
    // none where that part names none. Method: cut a line to its last two values and to its middle
    // one.
    let line = LineExtremes::from(vec![Some(reach(1, 7)), None, Some(reach(2, 3))]);

    assert_eq!(
        line.cut(&(1..3)),
        Some(LineExtremes::from(vec![None, Some(reach(2, 3))]))
    );
    assert_eq!(line.cut(&(1..2)), None);
}
