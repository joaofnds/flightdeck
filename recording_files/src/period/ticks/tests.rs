use super::{ELAPSED_STEP_NS, PeriodTick, TICK_NS, Ticks, elapsed_kept};
use crate::Refusal;
use crate::level::Level;
use crate::period::Period;
use crate::summary::Name;
use crate::varint::{Writer, zigzag};

fn tick(offset: u32, run: u32, number: u64) -> PeriodTick {
    let place = u64::from(number.is_multiple_of(5)) * 9 * ELAPSED_STEP_NS;
    PeriodTick {
        name: Name {
            offset,
            run,
            part: 3,
            tick: number,
        },
        elapsed_ns: (number != 40).then_some(TICK_NS + place),
    }
}

/// Seconds 58 to 61 of an hour, second 60 read by two runs, handed out of order.
fn ticks_of_two_runs() -> Ticks {
    ordered(&[
        tick(60, 1, 7),
        tick(58, 0, 40),
        tick(59, 0, 41),
        tick(60, 0, 42),
        tick(61, 0, 43),
    ])
}

fn ordered(added: &[PeriodTick]) -> Ticks {
    let mut ticks = Ticks::for_build(Period::Hour);
    for &one in added {
        ticks.push(one).unwrap();
    }
    ticks.order();
    ticks
}

/// A column of `ticks` and how many values it says it holds.
type Column = (Vec<u8>, usize);

fn written(write: impl FnOnce(&mut Writer<'_>) -> Result<usize, Refusal>) -> Column {
    let mut bytes = vec![0; 8_192];
    let mut values = Writer::new(&mut bytes);
    let count = write(&mut values).unwrap();
    let length = values.length();
    bytes.truncate(length);
    (bytes, count)
}

/// The ticks of `runs` runs the columns `names` and `elapsed` hold.
fn read(names: &Column, elapsed: &Column, runs: usize) -> Result<Vec<PeriodTick>, Refusal> {
    let mut ticks = Ticks::new(Period::Hour);
    ticks.read(&names.0, names.1, runs)?;
    ticks.elapsed_read(&elapsed.0, elapsed.1)?;
    Ok(ticks.iter().collect())
}

fn read_back(ticks: &Ticks, runs: usize) -> Result<Vec<PeriodTick>, Refusal> {
    let names = written(|values| ticks.write(values));
    let elapsed = written(|values| ticks.elapsed_write(values));
    read(&names, &elapsed, runs)
}

#[test]
fn ticks_read_back_in_the_order_of_their_names() {
    // Goal: a period names each tick as the minute that read it did, a run's first tick, which
    // has no elapsed time, among them.
    // Method: write the ticks of two runs that overlap and read them.
    let read = read_back(&ticks_of_two_runs(), 2);

    assert_eq!(
        read,
        Ok(vec![
            tick(58, 0, 40),
            tick(59, 0, 41),
            tick(60, 0, 42),
            tick(60, 1, 7),
            tick(61, 0, 43)
        ])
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
            assert_eq!(ticks.at(level, span, place), Some(one));
        }
        assert_eq!(ticks.find(one.name), Some(one));
    }
    assert_eq!(ticks.at(Level::Minute, 1, 3), None);
    assert_eq!(ticks.place(Level::Minute, 1, tick(58, 0, 40).name), None);
    assert_eq!(ticks.find(tick(60, 2, 7).name), None);
    assert_eq!(ticks.find(tick(3_600, 0, 7).name), None);
}

#[test]
fn an_hour_of_one_run_takes_a_stretch_for_each_of_its_parts() {
    // Goal: a chart of a month reads the names of its peaks without reading every tick.
    // Method: write an hour of a run whose every minute is a part of its own, with a tick missed in
    // one, and count the stretches, then take a tick on each side of what was missed.
    let ticks: Vec<PeriodTick> = (0..3_600)
        .filter(|&offset| offset != 1_830)
        .map(|offset| PeriodTick {
            name: Name {
                offset,
                run: 0,
                part: offset / 60,
                tick: 9_000 + u64::from(offset),
            },
            elapsed_ns: Some(TICK_NS),
        })
        .collect();
    let ordered = ordered(&ticks);

    let (names, stretches) = written(|values| ordered.write(values));

    assert_eq!(stretches, 60 + 1);
    assert!(names.len() < 61 * 6);
    assert_eq!(read_back(&ordered, 1), Ok(ticks.clone()));
    for offset in [1_829, 1_831, 1_859, 1_860] {
        let index = usize::try_from(offset - 1_800 - u32::from(offset > 1_830)).unwrap();
        let held = ordered.at(
            Level::Minute,
            usize::try_from(offset / 60).unwrap(),
            index % 59,
        );
        assert_eq!(held.map(|tick| tick.name.offset), Some(offset));
    }
}

#[test]
fn a_tick_keeps_its_time_to_a_step_or_whole_where_it_is_far_from_a_second() {
    // Goal: a peak's rate is off by less than its fourth digit, however long its tick took.
    // Method: keep times on both sides of what a code says, at its ends, and far past them, and
    // read them back.
    let first = TICK_NS - 127 * ELAPSED_STEP_NS;
    let last = TICK_NS + 126 * ELAPSED_STEP_NS;
    let times = [
        0,
        1,
        first - ELAPSED_STEP_NS,
        first,
        TICK_NS - 1,
        TICK_NS,
        TICK_NS + ELAPSED_STEP_NS / 2,
        last,
        last + ELAPSED_STEP_NS,
        7 * TICK_NS + 3,
        u64::MAX,
    ];
    let ticks: Vec<PeriodTick> = (0_u32..)
        .zip(times)
        .map(|(offset, elapsed_ns)| PeriodTick {
            elapsed_ns: Some(elapsed_ns),
            ..tick(offset, 0, u64::from(offset))
        })
        .collect();

    let read = read_back(&ordered(&ticks), 1).unwrap();

    for (one, elapsed_ns) in read.iter().zip(times) {
        let kept = one.elapsed_ns.unwrap();
        assert_eq!(kept, elapsed_kept(elapsed_ns));
        assert_eq!(elapsed_kept(kept), kept);
        assert!(kept.abs_diff(elapsed_ns) <= ELAPSED_STEP_NS / 2);
        assert!((first..=last).contains(&elapsed_ns) || kept == elapsed_ns);
    }
}

/// Five fields of `stretches` stretches, each a gap, a count, a run, a part's change and a first
/// number's change.
fn stretches(fields: [&[u64]; 5]) -> Column {
    let count = fields[0].len();
    written(|values| {
        for value in fields.into_iter().flatten() {
            values.unsigned(*value)?;
        }
        Ok(count)
    })
}

macro_rules! refused_ticks_cases {
    ($($name:ident: $fields:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a damaged table never gives a highest another second's name.
            // Method: read such a table, of a period of one run.
            let (bytes, count) = stretches($fields);

            let read = Ticks::new(Period::Hour).read(&bytes, count, 1);

            assert_eq!(read, Err(Refusal));
        }
    )*};
}

refused_ticks_cases! {
    refuses_a_stretch_of_no_ticks: [&[5], &[0], &[0], &[0], &[0]];
    refuses_a_run_the_period_has_not: [&[5], &[1], &[1], &[0], &[0]];
    refuses_a_part_below_zero: [&[5], &[1], &[0], &[zigzag(-1)], &[0]];
    refuses_a_first_tick_past_the_period: [&[3_600], &[1], &[0], &[0], &[0]];
    refuses_a_last_tick_past_the_period: [&[3_590], &[11], &[0], &[0], &[0]];
    refuses_two_stretches_with_a_tick_of_one_name:
        [&[5, 0], &[2, 1], &[0, 0], &[0, 0], &[18, zigzag(-1)]];
    refuses_a_number_past_the_last: [&[5], &[2], &[0], &[0], &[zigzag(-1)]];
}

#[test]
fn columns_that_do_not_hold_what_they_say_are_refused() {
    // Goal: a damaged table is refused whole.
    // Method: read the names and the times with a tick more than they have, a byte past their end
    // and a time of each kind missing.
    let far = PeriodTick {
        elapsed_ns: Some(5 * TICK_NS),
        ..tick(62, 0, 44)
    };
    let ticks = ordered(&[tick(61, 0, 43), far]);
    let names = written(|values| ticks.write(values));
    let elapsed = written(|values| ticks.elapsed_write(values));
    let longer = |(bytes, count): &Column| ([bytes.as_slice(), &[0]].concat(), *count);
    let more = |(bytes, count): &Column| (bytes.clone(), count + 1);
    let cut = |(bytes, count): &Column, to: usize| (bytes[..to].to_vec(), *count);

    assert!(read(&names, &elapsed, 1).is_ok());
    for names in [longer(&names), more(&names), cut(&names, 4)] {
        assert_eq!(read(&names, &elapsed, 1), Err(Refusal));
    }
    for elapsed in [
        longer(&elapsed),
        more(&elapsed),
        cut(&elapsed, 1),
        cut(&elapsed, 2),
    ] {
        assert_eq!(read(&names, &elapsed, 1), Err(Refusal));
    }
}
