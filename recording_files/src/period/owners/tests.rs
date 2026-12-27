use super::{OwnerSpan, RowCodes, RowShape, row_write};
use crate::Refusal;
use crate::level::Level;
use crate::machine::Kind;
use crate::minute::SpanTotals;
use crate::period::Period;
use crate::period::ticks::{PeriodTick, Ticks};
use crate::read::Evidence;
use crate::steps::{MEASURE_STEPS, SOME, summary_kept};
use crate::summary::{AppSecond, AppSummary, MEASURES, Name};
use crate::varint::{Cursor, Writer};

const CPU: usize = 0;
const RESIDENT: usize = 1;
const DISK: usize = 2;
const WAKEUPS: usize = 6;
const MS: i64 = 1_000_000;

/// The first two minutes of an hour, each second read once but for second 5, which no tick read.
struct Hour {
    ticks: Ticks,
    totals: Vec<SpanTotals>,
}

fn name(offset: u32) -> Name {
    Name {
        offset,
        run: 0,
        part: 0,
        tick: u64::from(offset) + 1_000,
    }
}

fn elapsed(offset: u32) -> u64 {
    1_000_000_000 + u64::from(offset) * 250_000
}

fn hour() -> Hour {
    let mut ticks = Ticks::for_build(Period::Hour);
    let mut totals = vec![SpanTotals::default(); 60];
    for offset in (0..120).filter(|&offset| offset != 5) {
        let elapsed_ns = elapsed(offset);
        ticks
            .push(PeriodTick {
                name: name(offset),
                elapsed_ns: Some(elapsed_ns),
            })
            .unwrap();
        let minute = &mut totals[usize::try_from(offset / 60).unwrap()];
        minute.seconds += 1;
        minute.elapsed_ns += elapsed_ns;
    }
    ticks.order();
    Hour { ticks, totals }
}

impl Hour {
    fn shape(&self, measure: usize) -> RowShape<'_> {
        RowShape {
            period: Period::Hour,
            level: Level::Minute,
            measure,
            totals: &self.totals,
            ticks: &self.ticks,
        }
    }

    /// The summary of `measure` of an App over the seconds `readings` gives, each a second and
    /// its members' values, none for a member whose value was withheld.
    fn summary(&self, measure: usize, readings: &[(u32, &[Option<i64>])]) -> AppSummary {
        let mut summary = AppSummary::default();
        for &(offset, members) in readings {
            assert!(self.ticks.find(name(offset)).is_some());
            let known: Vec<i64> = members.iter().flatten().copied().collect();
            let second = AppSecond {
                known_sum: known.iter().sum(),
                known: u32::try_from(known.len()).unwrap(),
                unknown: u32::try_from(members.len() - known.len()).unwrap(),
            };
            let kind = MEASURES[measure].kind;
            summary
                .add(kind, second, Some(elapsed(offset)), name(offset))
                .unwrap();
            summary.evidence.measured += u64::from(second.known);
            summary.evidence.refused += u64::from(second.unknown);
        }
        summary
    }

    fn written(&self, measure: usize, minutes: &[AppSummary]) -> Result<Vec<u8>, Refusal> {
        let mut spans = vec![OwnerSpan::default(); 60];
        for (span, summary) in spans.iter_mut().zip(minutes) {
            *span = OwnerSpan {
                summary: summary_kept(summary, measure),
                present: true,
            };
        }
        let mut bytes = vec![0; 4_096];
        let mut values = Writer::new(&mut bytes);
        row_write(&spans, self.shape(measure), &mut Vec::new(), &mut values)?;
        let length = values.length();
        bytes.truncate(length);
        Ok(bytes)
    }

    fn read(&self, measure: usize, bytes: &[u8]) -> Result<Vec<(usize, AppSummary)>, Refusal> {
        let mut cursor = Cursor::new(bytes);
        let mut codes = RowCodes::new();
        codes.read(&mut cursor, self.shape(measure))?;
        assert!(cursor.is_empty());
        let mut read = Vec::new();
        codes.summaries(self.shape(measure), |span, summary| {
            read.push((span, *summary));
        })?;
        Ok(read)
    }
}

#[test]
fn a_row_reads_back_in_the_steps_of_its_measure() {
    // Goal: an App's sums, counts and highests over an hour are what its minutes gave, each to the
    // digits a page shows, and bytes and counts exactly.
    // Method: for each measure write two minutes, of members that come, go, do nothing and are
    // refused, and read them.
    let hour = hour();
    for measure in 0..MEASURES.len() {
        let step = MEASURE_STEPS[measure];
        let minutes = [
            hour.summary(
                measure,
                &[
                    (0, &[Some(0), None]),
                    (1, &[Some(7 * step), Some(3 * step)]),
                    (30, &[Some(2 * step)]),
                    (31, &[None]),
                ],
            ),
            hour.summary(
                measure,
                &[(60, &[Some(5 * step + step / 2)]), (61, &[Some(0)])],
            ),
        ];

        let read = hour
            .read(measure, &hour.written(measure, &minutes).unwrap())
            .unwrap();

        let kept = minutes.map(|summary| summary_kept(&summary, measure));
        assert_eq!(
            read,
            [(0, kept[0]), (1, kept[1])],
            "{}",
            MEASURES[measure].name
        );
        assert_eq!(kept[0], minutes[0]);
    }
}

#[test]
fn a_row_of_a_process_that_barely_ran_says_so() {
    // Goal: an App that used less CPU than a step reads as neither idle nor as a step's worth.
    // Method: write a minute of a nanosecond and one of none.
    let hour = hour();
    let minutes = [
        hour.summary(CPU, &[(3, &[Some(1)])]),
        hour.summary(CPU, &[(63, &[Some(0)])]),
    ];

    let read = hour
        .read(CPU, &hour.written(CPU, &minutes).unwrap())
        .unwrap();

    assert_eq!([read[0].1.sum, read[1].1.sum], [SOME, 0]);
    let highs = [0, 1].map(|minute: usize| read[minute].1.high.unwrap());
    assert_eq!(highs.map(|high| high.reading.value), [SOME, 0]);
    assert_eq!(highs.map(|high| high.name), [name(3), name(63)]);
}

#[test]
fn a_time_withheld_is_told_from_the_whole_of_its_minute() {
    // Goal: an App macOS refused for a whole minute has no mean, and one it refused for part of
    // one keeps the mean of the rest.
    // Method: write a minute whose every second is withheld and one with one second withheld.
    let hour = hour();
    let refused: [Option<i64>; 1] = [None];
    let every: Vec<(u32, &[Option<i64>])> = (0..60)
        .filter(|&offset| offset != 5)
        .map(|offset| (offset, refused.as_slice()))
        .collect();
    let minutes = [
        hour.summary(CPU, &every),
        hour.summary(CPU, &[(60, &[Some(MS)]), (61, &[None])]),
    ];

    let read = hour
        .read(CPU, &hour.written(CPU, &minutes).unwrap())
        .unwrap();

    assert_eq!(read, [(0, minutes[0]), (1, minutes[1])]);
    assert_eq!(read[0].1.withheld, hour.totals[0].elapsed_ns);
    assert_eq!(read[1].1.withheld, elapsed(61));
}

#[test]
fn a_value_no_page_of_memory_or_block_of_a_disk_divides_stays_exact() {
    // Goal: a disk that counts single bytes, or a Mac of smaller pages, loses none.
    // Method: write odd sums under disk and resident memory.
    let hour = hour();
    for measure in [DISK, RESIDENT, WAKEUPS] {
        let minutes = [hour.summary(measure, &[(0, &[Some(4_097)]), (1, &[Some(12_288)])])];

        let read = hour.read(measure, &hour.written(measure, &minutes).unwrap());

        assert_eq!(read, Ok(vec![(0, minutes[0])]));
    }
}

#[test]
fn an_app_that_ran_for_a_minute_and_did_nothing_takes_few_bytes() {
    // Goal: the hundreds of Apps that sit idle cost next to nothing.
    // Method: write a minute of an App that read every second and used nothing.
    let hour = hour();
    let idle: Vec<(u32, &[Option<i64>])> = (0..60)
        .filter(|&offset| offset != 5)
        .map(|offset| (offset, [Some(0)].as_slice()))
        .collect();

    let bytes = hour
        .written(WAKEUPS, &[hour.summary(WAKEUPS, &idle)])
        .unwrap();

    assert!(bytes.len() <= 18, "{bytes:?}");
}

#[test]
fn a_row_no_reading_gave_is_not_written() {
    // Goal: a build stops on an input's value that no process reads rather than keep another.
    // Method: write a sum below zero, a highest of a second no tick read, and one whose second took
    // longer than its tick.
    let hour = hour();
    let mut below = hour.summary(CPU, &[(0, &[Some(MS)])]);
    below.sum = -MS;
    let mut unnamed = hour.summary(CPU, &[(0, &[Some(MS)])]);
    unnamed.high.as_mut().unwrap().name = name(5);
    let mut other_elapsed = hour.summary(CPU, &[(0, &[Some(MS)])]);
    other_elapsed.high.as_mut().unwrap().reading.elapsed += 250_000;

    for summary in [below, unnamed, other_elapsed] {
        assert_eq!(hour.written(CPU, &[summary]), Err(Refusal));
    }
}

/// The parts of a row in order: six that hold a value of every span, then the sums, highests and
/// places of the spans that measured a member. Each is the count of its values, the zeros before
/// each, and each.
fn row(parts: [&[u8]; 9]) -> Vec<u8> {
    parts.concat()
}

#[test]
fn a_row_a_fault_made_is_refused() {
    // Goal: a damaged row never draws an App as idle, as busy or as gone.
    // Method: read rows made by hand, the first as an App would leave it, and each other with one
    // part changed.
    let hour = hour();
    // One member measured in minute 0, whose change to minute 1 takes it away again.
    let measured: &[u8] = &[2, 0, 0, 2, 1];
    let (none, sum, place): (&[u8], &[u8], &[u8]) = (&[0], &[1, 0, 11], &[0]);
    let good = [measured, none, none, none, none, none, sum, sum, place];
    let read = |parts| hour.read(CPU, &row(parts));
    let with = |part: usize, bytes: &'static [u8]| {
        let mut parts = good;
        parts[part] = bytes;
        read(parts)
    };

    let evidence = Evidence {
        measured: 1,
        ..Evidence::default()
    };
    let whole = read(good).unwrap();
    assert_eq!(whole.len(), 1);
    assert_eq!((whole[0].1.sum, whole[0].1.evidence), (MS, evidence));
    // A member that made no value partial, of none that gave none.
    assert_eq!(with(4, &[1, 0, 1]), Err(Refusal));
    // Time withheld from a minute with no member.
    assert_eq!(with(5, &[1, 1, 5]), Err(Refusal));
    // A highest that takes a value past any count, and a place past the minute's ticks.
    assert_eq!(
        with(7, &[1, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 1]),
        Err(Refusal)
    );
    assert_eq!(with(8, &[1, 0, 59]), Err(Refusal));
    // More members than an hour's minutes hold.
    assert_eq!(with(1, &[1, 0, 255, 255, 255, 255, 127]), Err(Refusal));
    assert_eq!(MEASURES[CPU].kind, Kind::Counter);
}
