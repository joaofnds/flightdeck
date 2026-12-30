use std::io;
use std::time::{Duration, Instant};

use super::*;

/// The status `wait4` gives a child SIGPIPE ended.
const ENDED_BY_SIGPIPE: i32 = 13;

#[test]
fn a_program_nobody_reads_ends_at_its_next_listing() {
    // Goal: a collector killed before it can stop the program leaves none running for good.
    // Method: close the pipe's only reader as a killed collector would, and wait for the first
    // listing to end the program.
    let mut top = Top::open().unwrap();
    top.start().unwrap();
    let began = Instant::now();

    top.output = io::pipe().unwrap().0;
    let status = loop {
        assert!(began.elapsed() < Duration::from_secs(10));
        if let Some(finished) = top.ended().unwrap() {
            break finished.status;
        }
        std::thread::sleep(DROP_WAIT);
    };

    assert_eq!(status, ENDED_BY_SIGPIPE);
}
