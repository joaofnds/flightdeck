use std::io;
use std::time::{Duration, Instant};

use super::*;

/// The status `wait4` gives a child SIGPIPE ended.
pub(crate) const ENDED_BY_SIGPIPE: i32 = 13;

/// How `program` ends once the pipe it prints to has lost its only reader, as it does when a
/// collector is killed before it can stop the program.
pub(crate) fn status_once_unread(mut program: ChildProgram) -> i32 {
    program.start().unwrap();
    program.output = io::pipe().unwrap().0;

    status_of(&mut program)
}

fn status_of(program: &mut ChildProgram) -> i32 {
    let began = Instant::now();
    loop {
        assert!(began.elapsed() < Duration::from_secs(10));
        if let Some(finished) = program.ended().unwrap() {
            return finished.status;
        }
        std::thread::sleep(DROP_WAIT);
    }
}

fn copier(input: Input) -> ChildProgram {
    ChildProgram::open(Command {
        purpose: "copy of its input",
        path: c"/bin/cat",
        arguments: &[],
        environment: &[],
        input,
    })
    .unwrap()
}

#[test]
fn a_program_with_a_silent_input_waits_for_more_of_it() {
    // Goal: a program given a silent input never finds its end, where one given none does at once.
    // Method: start two copiers of their input, and look at the silent one's once the other ended.
    let mut silent = copier(Input::Silent);
    let mut ended = copier(Input::Ended);
    silent.start().unwrap();
    ended.start().unwrap();

    let status = status_of(&mut ended);

    assert_eq!(status, 0);
    assert!(silent.ended().unwrap().is_none());
}

#[test]
fn a_program_takes_its_arguments_and_only_its_environment() {
    // Goal: a program is told what it is run with, and nothing of the collector's environment.
    // Method: have env set a variable beside the one it was given and print them all.
    let mut program = ChildProgram::open(Command {
        purpose: "environment",
        path: c"/usr/bin/env",
        arguments: &[c"SECOND=2"],
        environment: &[c"FIRST=1"],
        input: Input::Ended,
    })
    .unwrap();
    program.start().unwrap();
    status_of(&mut program);

    let mut printed = [0; 256];
    let length = program.read(&mut printed).unwrap();

    assert_eq!(&printed[..length], b"FIRST=1\nSECOND=2\n");
}
