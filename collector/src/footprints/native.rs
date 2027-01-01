//! Runs `/usr/bin/top` for its listing of every process's footprint.
use std::ffi::CStr;

use crate::child_program::{ChildProgram, Command, Error, Input};

/// Zero listings asks for a series without an end, since starting top costs more than a listing.
/// `-F` leaves out what the shared libraries take, which nothing here reads and which adds a tenth
/// to a start.
pub(super) const ARGUMENTS: &[&CStr] = &[
    c"-l",
    c"0",
    c"-s",
    c"62",
    c"-F",
    c"-o",
    c"pid",
    c"-stats",
    c"pid,mem,time",
];

pub(super) fn open() -> Result<ChildProgram, Error> {
    ChildProgram::open(Command {
        purpose: "footprint listing",
        path: c"/usr/bin/top",
        arguments: ARGUMENTS,
        environment: &[],
        input: Input::Ended,
    })
}
