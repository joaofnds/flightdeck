use super::{LineCodes, LineShape, line_write};
use crate::Refusal;
use crate::level::Level;
use crate::lines::{Line, LineCode};
use crate::minute::SpanTotals;
use crate::period::Period;
use crate::period::ticks::{PeriodTick, Ticks};
use crate::summary::{High, LineSummary, Name};
use crate::varint::{Cursor, Writer};

fn name(offset: u32) -> Name {
    Name {
        offset,
        run: 0,
        part: 0,
        tick: u64::from(offset) + 1_000,
    }
}

/// The ticks of the first two minutes of an hour.
fn ticks() -> Ticks {
    let mut ticks = Ticks::for_build(Period::Hour);
    for offset in 0..120 {
        ticks
            .push(PeriodTick {
                name: name(offset),
                elapsed_ns: Some(1_000_000_000),
            })
            .unwrap();
    }
    ticks.order();
    ticks
}

fn totals() -> Vec<SpanTotals> {
    (0..60)
        .map(|minute| SpanTotals {
            seconds: if minute < 2 { 60 } else { 0 },
            elapsed_ns: 0,
        })
        .collect()
}

fn shape<'file>(totals: &'file [SpanTotals], ticks: &'file Ticks) -> LineShape<'file> {
    LineShape {
        level: Level::Minute,
        totals,
        ticks,
    }
}

fn written(instance: u32, spans: &[LineSummary]) -> Vec<u8> {
    let (totals, ticks) = (totals(), ticks());
    let mut bytes = vec![0; 4_096];
    let mut values = Writer::new(&mut bytes);
    let shape = shape(&totals, &ticks);
    line_write(instance, spans, shape, &mut Vec::new(), &mut values).unwrap();
    let length = values.length();
    bytes.truncate(length);
    bytes
}

fn read(bytes: &[u8], mut last: Option<u32>) -> Result<Vec<LineSummary>, Refusal> {
    let (totals, ticks) = (totals(), ticks());
    let fan = LineCode::of(Line::FanSpeed(0).code()).unwrap();
    let mut spans = Vec::new();
    let mut cursor = Cursor::new(bytes);
    LineCodes::new().read(
        &mut cursor,
        (fan, &mut last),
        shape(&totals, &ticks),
        &mut |_, _, summary| spans.push(*summary),
    )?;
    assert!(cursor.is_empty());
    Ok(spans)
}

/// A minute of `count` seconds of mean `mean` and highest `value`, at second `offset`.
fn minute(count: u64, mean: f64, (value, offset): (f64, u32)) -> LineSummary {
    LineSummary {
        count,
        sum: mean * f64::from(u32::try_from(count).unwrap()),
        high: Some(High {
            value,
            name: name(offset),
        }),
    }
}

fn spans(first: [LineSummary; 2]) -> Vec<LineSummary> {
    let mut spans = vec![LineSummary::default(); 60];
    spans[..2].copy_from_slice(&first);
    spans
}

#[test]
fn a_line_reads_back_to_a_part_in_a_million() {
    // Goal: a chart over hours draws what the seconds gave, to more digits than any page shows,
    // and names the second of each highest exactly.
    // Method: write two minutes of a fan, whose means and highests no short float holds, and read
    // them.
    let kept = [
        minute(60, 1_234.567_89, (2_345.678_9, 17)),
        minute(59, 0.1, (1.0 / 3.0, 119)),
    ];

    let read = read(&written(1, &spans(kept)), None).unwrap();

    for (read, kept) in read.iter().zip(&kept) {
        let near = |left: f64, right: f64| (left - right).abs() <= right.abs() / 1e6;
        assert_eq!(read.count, kept.count);
        assert!(near(read.mean().unwrap(), kept.mean().unwrap()));
        assert!(near(read.high.unwrap().value, kept.high.unwrap().value));
        assert_eq!(read.high.unwrap().name, kept.high.unwrap().name);
    }
    assert!(read[2..].iter().all(|span| *span == LineSummary::default()));
}

#[test]
fn a_zero_and_a_whole_number_read_back_as_they_were() {
    // Goal: a fan that stood still reads as zero and never as next to it.
    // Method: write a minute of zeros and one of 1,000 rpm.
    let kept = [
        minute(60, 0.0, (0.0, 0)),
        minute(60, 1_000.0, (1_000.0, 60)),
    ];

    let read = read(&written(1, &spans(kept)), None).unwrap();

    assert_eq!(read, spans(kept));
}

#[test]
fn a_row_a_fault_made_is_refused() {
    // Goal: a damaged row never draws a line.
    // Method: read a row whose instance does not follow the last, one of a count past its minute's
    // seconds, one whose mean is no number, and one whose highest has no tick.
    let bytes = written(
        1,
        &spans([minute(60, 1.0, (1.0, 0)), LineSummary::default()]),
    );
    // The instance, two counts of 60 and none, the mean, the highest and the first place.
    assert_eq!(
        bytes,
        [1, 2, 0, 0, 120, 119, 0, 0, 0xF0, 0x3F, 0, 0, 0xF0, 0x3F, 0]
    );
    let with = |place: usize, byte: u8| {
        let mut bytes = bytes.clone();
        bytes[place] = byte;
        bytes
    };

    assert_eq!(read(&bytes, Some(1)), Err(Refusal));
    assert_eq!(read(&with(4, 122), None), Err(Refusal));
    assert_eq!(read(&with(9, 0x7F), None), Err(Refusal));
    let mut placed = with(14, 1);
    placed.extend([0, 60]);
    assert_eq!(read(&placed, None), Err(Refusal));
}
