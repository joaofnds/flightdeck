use super::{MachineStaged, machine_codes, machine_read, machine_readings};
use crate::Refusal;
use crate::second::Series;
use crate::test_files::{codes_pushed, codes_read};

const SECONDS: usize = 60;
/// A CPU's user ticks, a counter the recorder keeps to no step.
const USER: u16 = 30;

fn series(reading: u16, instance: u32) -> Series {
    Series { reading, instance }
}

/// The values `values` of the series of `series` they name by place, each with its second, staged
/// as a seal stages them.
fn staged(values: &[(usize, usize, i64)]) -> Vec<MachineStaged> {
    let mut staged: Vec<_> = (values.iter().enumerate())
        .map(|(place, &(series, second, value))| MachineStaged::new((series, place, second), value))
        .collect();
    staged.sort_unstable_by_key(|staged| staged.key);
    staged
}

fn read(codes: &[u64], seconds: usize) -> Result<Vec<(u32, usize, i64)>, Refusal> {
    let mut values = Vec::new();
    codes_read(codes, |codes| {
        machine_read(codes, USER, seconds, |series, second, value| {
            assert_eq!(series.reading, USER);
            values.push((series.instance, second, value));
        })
    })?;
    Ok(values)
}

#[test]
fn the_values_of_each_instance_read_back() {
    // Goal: each core reads what it read, in the seconds it was read in.
    // Method: write three instances of one reading, one of them the highest number, two with
    // seconds missing, and read them.
    let instances = [series(USER, 0), series(USER, 4), series(USER, u32::MAX)];
    let values = [
        (0, 0, 5),
        (0, 59, 6),
        (1, 7, i64::MAX),
        (2, 0, 1),
        (2, 1, 0),
    ];

    let codes =
        codes_pushed(|push| machine_codes((USER, &instances), &staged(&values), SECONDS, push))
            .unwrap();

    let expected: Vec<_> = values
        .iter()
        .map(|&(place, second, value)| (instances[place].instance, second, value))
        .collect();
    assert_eq!(read(&codes, SECONDS), Ok(expected));
}

#[test]
fn a_second_that_holds_a_series_twice_keeps_the_first() {
    // Goal: a second reads one value of a series, the one it read first.
    // Method: write a series twice in one second and read it.
    let codes = codes_pushed(|push| {
        let staged = staged(&[(0, 3, 10), (0, 3, 99), (0, 4, 11)]);
        machine_codes((USER, &[series(USER, 0)]), &staged, SECONDS, push)
    })
    .unwrap();

    assert_eq!(read(&codes, SECONDS), Ok(vec![(0, 3, 10), (0, 4, 11)]));
}

#[test]
fn a_minute_s_values_part_by_reading() {
    // Goal: each reading's column holds its own instances and no other's.
    // Method: part the staged values of two readings.
    let listed = [series(USER, 0), series(USER, 1), series(31, 0)];
    let staged = staged(&[(2, 0, 3), (0, 0, 1), (1, 5, 2)]);

    let parted: Vec<(u16, Vec<i64>)> = machine_readings(&listed, &staged)
        .map(|(reading, values)| (reading, values.iter().map(|value| value.value).collect()))
        .collect();

    assert_eq!(parted, [(USER, vec![1, 2]), (31, vec![3])]);
}

macro_rules! refused_machine_cases {
    ($($name:ident: $edit:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a damaged column gives no core a reading it did not have.
            // Method: change the codes of two instances, the second read in seconds 0 and 2 of
            // three, and read them.
            let mut codes = codes_pushed(|push| {
                let values = staged(&[(0, 0, 1), (0, 1, 1), (0, 2, 1), (1, 0, 8), (1, 2, 9)]);
                let instances = [series(USER, 2), series(USER, 5)];
                machine_codes((USER, &instances), &values, 3, push)
            })
            .unwrap();
            // The layout's two, how many instances, each one's gap and the two halves of the
            // seconds it misses, and the values.
            assert_eq!(codes[2..9], [2, 2, 0, 0, 2, 0b10, 0]);
            assert_eq!(codes.len(), 9 + 5);
            let edit: fn(&mut Vec<u64>) = $edit;

            edit(&mut codes);

            assert_eq!(read(&codes, 3), Err(Refusal));
        }
    )*};
}

refused_machine_cases! {
    refuses_a_layout_no_column_has: |codes| codes[0] = 4;
    refuses_more_instances_than_a_file_has_series: |codes| codes[2] = 16_385;
    refuses_an_instance_past_a_u32: |codes| codes[6] = 1 << 32;
    refuses_an_instance_past_a_u64: |codes| codes[6] = u64::MAX;
    refuses_a_missing_second_past_the_file: |codes| codes[7] = 0b1010;
    refuses_a_missing_second_far_past_the_file: |codes| codes[8] = 1;
    refuses_an_instance_with_no_value: |codes| codes[7] = 0b111;
    refuses_a_value_too_few: |codes| assert!(codes.pop().is_some());
    refuses_a_value_too_many: |codes| codes.push(0);
}
