use super::{Facts, Level, facts_decode, facts_encode};
use crate::bounds::FACTS_BYTES_MAX;

fn every_fact() -> Facts<'static> {
    Facts {
        model: Some(b"Mac17,8"),
        chip: Some(b"Apple M5 Pro"),
        architecture: Some(b"arm64"),
        cpu_cores: Some(18),
        gpu_cores: Some(20),
        memory_bytes: Some(48 << 30),
        levels: Some([
            Level {
                name: b"Super",
                logical_cpus: 6,
            },
            Level {
                name: b"Performance",
                logical_cpus: 12,
            },
        ]),
        boot_wall_ns: Some(1_764_000_000_123_456_789),
    }
}

#[test]
fn every_fact_reads_back_as_it_was_written() {
    // Goal: a header keeps each machine fact the collector read.
    // Method: encode facts with every field present and decode them.
    let mut buffer = [0; FACTS_BYTES_MAX];

    let length = facts_encode(&every_fact(), &mut buffer).unwrap();

    assert_eq!(facts_decode(&buffer[..length]).unwrap(), every_fact());
}

#[test]
fn a_fact_not_read_reads_back_as_not_read() {
    // Goal: a fact whose read failed is absent, never a made-up value.
    // Method: encode facts with no field present and decode them.
    let none = Facts::default();
    let mut buffer = [0; FACTS_BYTES_MAX];

    let length = facts_encode(&none, &mut buffer).unwrap();

    assert_eq!(facts_decode(&buffer[..length]).unwrap(), none);
}

#[test]
fn the_tests_facts_of_no_fact_are_what_the_encoder_writes_of_none() {
    // Goal: the facts the tests give their files pass the checks a seal and a reader make.
    // Method: encode facts with no field present and compare them with the tests' facts.
    let mut buffer = [0; FACTS_BYTES_MAX];

    let length = facts_encode(&Facts::default(), &mut buffer).unwrap();

    assert_eq!(buffer[..length], crate::test_files::FACTS_NONE);
}

#[test]
fn facts_with_bytes_past_their_end_are_refused() {
    // Goal: a decoder refuses facts it cannot account for every byte of.
    // Method: decode encoded facts with one byte appended, and facts cut one byte short.
    let mut buffer = [0; FACTS_BYTES_MAX];
    let length = facts_encode(&every_fact(), &mut buffer).unwrap();

    assert!(facts_decode(&buffer[..=length]).is_err());
    assert!(facts_decode(&buffer[..length - 1]).is_err());
}
