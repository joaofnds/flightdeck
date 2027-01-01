//! Runs `/usr/bin/nettop` for a report of every process's external traffic each second.
use crate::child_program::{ChildProgram, Command, Error, Input};

pub(super) fn open() -> Result<ChildProgram, Error> {
    ChildProgram::open(Command {
        purpose: "external traffic reports",
        path: c"/usr/bin/nettop",
        arguments: &[
            // A row for each process rather than each socket, without looking up host names.
            c"-P",
            c"-n",
            // Whole bytes, counted since the report before.
            c"-x",
            c"-d",
            // Reports without an end, one a second.
            c"-L",
            c"0",
            c"-s",
            c"1",
            c"-t",
            c"external",
            c"-J",
            c"time,bytes_in,bytes_out",
        ],
        // It prints to a pipe, so it would hold its reports back in a buffer.
        environment: &[c"_STDBUF_O=L"],
        // It asks an input that ended for more as fast as it can.
        input: Input::Silent,
    })
}
