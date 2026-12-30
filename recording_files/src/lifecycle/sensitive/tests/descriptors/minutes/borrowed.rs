use super::*;

#[test]
fn a_tick_that_miscounts_the_list_of_the_tick_before_refuses_the_whole_minute() {
    // Let two ticks borrow the same rows and claim one row more at the second.
    let (scratch, _) = root();
    let mut store = Store::start_minutes(&scratch.0, Source::Files, GRANT, &at(1)).unwrap();
    let mut bytes = Vec::with_capacity(128);
    let counted = Observation {
        coverage: Coverage {
            listed: 2,
            ..REPEAT.coverage
        },
        ..observation(PROCESS, MARKER, &mut bytes)
    };
    let miscounted = Observation {
        count: 2,
        ..counted
    };
    let samples = [
        Sample {
            place: PLACE,
            sampled_ns: SECOND,
            interval: FIRST,
            processes: &[counted],
        },
        Sample {
            place: LATER,
            sampled_ns: 3 * SECOND,
            interval: LAST,
            processes: &[miscounted],
        },
    ];

    let result = store.save_minute(&store.enroll().unwrap(), &at(4), &samples);

    assert_eq!(result, Err(Error::Damaged));
}
