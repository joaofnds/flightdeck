use super::{Layout, ValuesReader, ValuesWriter};
use crate::Refusal;
use crate::machine::{code, detail};
use crate::sparse::Codes;
use crate::steps::{SOME, celsius_kept};
use crate::varint::Writer;

/// The codes of a column of `values`, each owner's list on its own.
fn codes_of(layout: Layout, owners: &[&[i64]]) -> Result<Vec<u64>, Refusal> {
    let mut codes = Vec::new();
    let mut writer = ValuesWriter::new(layout, &mut |code| {
        codes.push(code);
        Ok(())
    })
    .unwrap();
    for values in owners {
        writer.owner();
        for &value in *values {
            codes.push(writer.code(value)?);
        }
    }
    Ok(codes)
}

fn values_of(codes: &[u64], owners: &[&[i64]]) -> Result<Vec<Vec<i64>>, Refusal> {
    let mut bytes = vec![0; 64 + codes.len() * 20];
    let mut writer = Writer::new(&mut bytes);
    crate::sparse::sparse_write(codes, &mut writer).unwrap();
    let length = writer.length();
    let mut read = Codes::new(&bytes[..length], codes.len());
    let mut reader = ValuesReader::read(&mut read)?;
    owners
        .iter()
        .map(|values| {
            reader.owner();
            values.iter().map(|_| reader.value(read.next()?)).collect()
        })
        .collect()
}

/// The codes of `owners`, a column of whole-Mac reading `reading`, once they read back as the
/// values they were made from.
fn machine_codes(reading: u16, owners: &[&[i64]]) -> Vec<u64> {
    let layout = Layout::of_machine(reading, owners.concat().into_iter());
    let codes = codes_of(layout, owners).unwrap();
    assert_eq!(values_of(&codes, owners).unwrap(), owners);
    codes
}

fn bits(value: f64) -> i64 {
    value.to_bits().cast_signed()
}

#[test]
fn a_counter_in_steps_takes_a_small_code_for_each_value() {
    // Goal: a counter kept to a step costs a small code, and nothing, `SOME` and one step stay
    // three different readings.
    // Method: encode the recorder's own CPU time, whose step is a tenth of a millisecond.
    let codes = machine_codes(code("recording_cpu_ns"), &[&[0, SOME, 100_000, 2_500_000]]);

    assert_eq!(codes, [0, 100_000, 0, 1, 2, 26]);
}

#[test]
fn a_counter_with_a_value_in_no_step_keeps_every_digit() {
    // Goal: the open file an older version left, whose readings are in no step, loses nothing when
    // this one seals it.
    // Method: encode such a counter, with a value below zero and the largest there is.
    let codes = machine_codes(
        code("recording_cpu_ns"),
        &[&[0, 100_000, 123_456, i64::MAX], &[-1]],
    );

    assert_eq!(codes[..2], [0, 1]);
}

#[test]
fn a_gauge_that_holds_takes_a_zero_for_each_second_after_its_first() {
    // Goal: a reading that does not move costs next to nothing.
    // Method: encode two instances of a gauge, the second of which starts from zero again.
    let codes = machine_codes(code("disk_failed"), &[&[7, 7, 7], &[7, 5]]);

    assert_eq!(codes, [1, 1, 14, 0, 0, 14, 3]);
}

#[test]
fn a_gauge_at_either_end_of_its_type_reads_back() {
    // Goal: no gauge is refused or changed for its size.
    // Method: encode one that goes from the least there is to the most and back.
    machine_codes(code("open_files"), &[&[i64::MIN, i64::MAX, 0, i64::MIN]]);
}

#[test]
fn a_temperature_takes_its_change_in_tenths() {
    // Goal: a temperature, which the recorder keeps to a tenth of a degree, costs its change.
    // Method: encode the chip's, a float widened from the one the recorder rounded, and a sensor's,
    // which holds the bits of that float and -1 where it was not available.
    let [warm, warmer, hot] = [45.61, 45.7, 119.9].map(celsius_kept);
    let celsius = [warm, warmer, 0.0, hot];
    let widened = celsius.map(|value| bits(f64::from(value)));
    let narrow = celsius.map(|value| i64::from(value.to_bits()));

    let chip = machine_codes(code("cpu_celsius"), &[&widened]);
    let sensor = machine_codes(
        detail::TEMPERATURE_CELSIUS,
        &[&narrow, &[-1, narrow[0], -1]],
    );

    assert_eq!(chip, [2, 0, 912, 2, 913, 2_398]);
    // The sensor's second instance starts from its own zero, the reading that was not there.
    assert_eq!(sensor, [3, 0, 914, 2, 913, 2_398, 0, 914, 913]);
}

#[test]
fn a_float_of_no_tenth_reads_back_with_every_bit() {
    // Goal: watts and loads, which are kept as read, lose no bit.
    // Method: encode a float widened from a narrower one, a load in 2048ths, and floats no
    // measurement gives.
    machine_codes(
        code("power_watts"),
        &[&[12.345_678_f32, 9.1].map(|w| bits(f64::from(w)))],
    );
    machine_codes(code("load_average_1"), &[&[bits(3.0 + 5.0 / 2_048.0)]]);
    machine_codes(
        code("load_average_1"),
        &[&[f64::NAN, f64::NEG_INFINITY, -0.0, f64::MAX, -1.5].map(bits)],
    );
}

#[test]
fn a_value_the_layout_was_not_made_for_is_refused() {
    // Goal: a file that changes between the pass that chose a column's layout and the one that
    // writes it fails the seal, and never saves another value.
    // Method: hand each layout a value outside it.
    for (layout, value) in [
        (Layout::Steps(100), 150),
        (Layout::Steps(100), -100),
        (Layout::Changes(100), 150),
        (Layout::Tenths, bits(45.61)),
        (Layout::TenthsBits, 5),
    ] {
        assert_eq!(codes_of(layout, &[&[value]]), Err(Refusal), "{layout:?}");
    }
}

#[test]
fn a_column_a_fault_made_is_refused() {
    // Goal: a damaged column never reads as another one or stops the reader.
    // Method: read a layout there is none of, steps of zero and past an i64, a step to a
    // temperature, a value past an i64 in steps and in changes, and temperatures past their bound
    // and below zero.
    for codes in [
        [4, 1, 0],
        [0, 0, 0],
        [1, u64::MAX, 0],
        [2, 1, 0],
        [0, 1 << 40, 1 << 30],
        [1, 1 << 40, 1 << 30],
        [2, 0, 1 << 26],
        [3, 0, 1],
    ] {
        assert!(values_of(&codes, &[&[0]]).is_err(), "{codes:?}");
    }
}
