use super::{PeriodTick, Ticks};
use crate::Refusal;
use crate::level::Level;
use crate::period::Period;
use crate::summary::Name;
use crate::varint::Writer;

fn tick(offset: u32, run: u32, number: u64) -> PeriodTick {
    PeriodTick {
        name: Name {
            offset,
            run,
            part: 3,
            tick: number,
        },
        elapsed_ns: (number != 40).then_some(1_000_000_000 + number),
    }
}

/// Seconds 58 to 61 of an hour, second 60 read by two runs, handed out of order.
fn ticks_of_two_runs() -> Ticks {
    let mut ticks = Ticks::new(Period::Hour);
    for one in [
        tick(60, 1, 7),
        tick(58, 0, 40),
        tick(59, 0, 41),
        tick(60, 0, 42),
        tick(61, 0, 43),
    ] {
        ticks.push(one).unwrap();
    }
    ticks.order();
    ticks
}

fn written(ticks: &Ticks) -> (Vec<u8>, usize) {
    let mut bytes = vec![0; 4_096];
    let mut values = Writer::new(&mut bytes);
    let count = ticks.write(&mut values).unwrap();
    let length = values.length();
    bytes.truncate(length);
    (bytes, count)
}

fn read(bytes: &[u8], count: usize, runs: usize) -> Result<Vec<PeriodTick>, Refusal> {
    let mut ticks = Ticks::new(Period::Hour);
    ticks.read(bytes, count, runs)?;
    Ok(ticks.iter().copied().collect())
}

#[test]
fn ticks_read_back_in_the_order_of_their_names() {
    // Goal: a period names each tick as the minute that read it did, a run's first tick, which
    // has no elapsed time, among them.
    // Method: write the ticks of two runs that overlap and read them.
    let (bytes, count) = written(&ticks_of_two_runs());

    let read = read(&bytes, count, 2).unwrap();

    assert_eq!(
        read,
        [
            tick(58, 0, 40),
            tick(59, 0, 41),
            tick(60, 0, 42),
            tick(60, 1, 7),
            tick(61, 0, 43)
        ]
    );
}

#[test]
fn a_tick_has_a_place_in_its_span_at_each_level() {
    // Goal: a highest reads back as the tick that gave it, whichever level holds it.
    // Method: find each tick's place at ten seconds and at a minute, and take it from there.
    let ticks = ticks_of_two_runs();

    for (one, ten_seconds, minute) in [
        (tick(58, 0, 40), (5, 0), (0, 0)),
        (tick(59, 0, 41), (5, 1), (0, 1)),
        (tick(60, 1, 7), (6, 1), (1, 1)),
        (tick(61, 0, 43), (6, 2), (1, 2)),
    ] {
        for (level, (span, place)) in [(Level::TenSeconds, ten_seconds), (Level::Minute, minute)] {
            assert_eq!(ticks.place(level, span, one.name), Some(place));
            assert_eq!(ticks.at(level, span, place), Some(&one));
        }
        assert_eq!(ticks.find(one.name), Some(&one));
    }
    assert_eq!(ticks.at(Level::Minute, 1, 3), None);
    assert_eq!(ticks.place(Level::Minute, 1, tick(58, 0, 40).name), None);
    assert_eq!(ticks.find(tick(60, 2, 7).name), None);
    assert_eq!(ticks.find(tick(3_600, 0, 7).name), None);
}

#[test]
fn ticks_a_fault_made_are_refused() {
    // Goal: a damaged table never gives a highest another second's name.
    // Method: read the table with a run it does not hold, a tick more than it has, a byte past its
    // end, and two ticks of one name.
    let (bytes, count) = written(&ticks_of_two_runs());
    let mut longer = bytes.clone();
    longer.push(0);

    assert_eq!(read(&bytes, count, 1), Err(Refusal));
    assert_eq!(read(&bytes, count + 1, 2), Err(Refusal));
    assert_eq!(read(&longer, count, 2), Err(Refusal));
    // Offsets 5 and 5, runs, parts, numbers 9 and 9, and elapsed times.
    assert_eq!(read(&[5, 0, 0, 0, 0, 0, 18, 0, 2, 0], 2, 1), Err(Refusal));
    // An offset past the hour.
    assert_eq!(read(&[0x90, 0x1C, 0, 0, 2, 2], 1, 1), Err(Refusal));
}
