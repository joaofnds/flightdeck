//! A program a test speaks for.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use super::{Error, PrintingProgram};
use crate::recording::child::Finished;

/// The CPU time each run takes.
pub(crate) const RUN_CPU_NS: u64 = 500_000_000;
/// The most bytes one read gives, so a line arrives in pieces.
const READ_BYTES_MAX: usize = 7;
/// The status `wait4` gives a child SIGKILL ended.
const KILLED: i32 = 9;

/// A program that prints what a test gives it. Each of its copies is the same program.
#[derive(Clone, Default)]
pub(crate) struct FakeProgram(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    /// The runs to come.
    runs: VecDeque<Run>,
    running: Option<Run>,
    /// What the pipe still holds.
    printed: VecDeque<u8>,
    /// What comes next each time the pipe was found empty.
    later: VecDeque<String>,
    starts: u32,
    stops: u32,
    wait_error: Option<Error>,
}

struct Run {
    output: String,
    /// The status it ends with, none for one that ends only when stopped.
    status: Option<i32>,
}

impl FakeProgram {
    /// Has the next run print `output` and end with `status`, or never where none. A start past
    /// the last of them fails.
    pub(crate) fn add_run(&self, output: &str, status: Option<i32>) {
        self.0.borrow_mut().runs.push_back(Run {
            output: output.to_owned(),
            status,
        });
    }

    /// Has the run under way print `output`.
    pub(crate) fn print(&self, output: &str) {
        self.0.borrow_mut().printed.extend(output.bytes());
    }

    /// Has the run under way print `output` once a read found its pipe empty, after what is to come
    /// by then.
    pub(crate) fn print_later(&self, output: &str) {
        self.0.borrow_mut().later.push_back(output.to_owned());
    }

    /// Ends the run under way with `status`.
    pub(crate) fn end(&self, status: i32) {
        let mut state = self.0.borrow_mut();
        state.running.as_mut().unwrap().status = Some(status);
    }

    /// Loses the run under way, whose next wait fails with `error`.
    pub(crate) fn fail_wait(&self, error: Error) {
        self.0.borrow_mut().wait_error = Some(error);
    }

    pub(crate) fn starts(&self) -> u32 {
        self.0.borrow().starts
    }

    pub(crate) fn stops(&self) -> u32 {
        self.0.borrow().stops
    }
}

impl PrintingProgram for FakeProgram {
    fn start(&mut self) -> Result<i32, Error> {
        let mut state = self.0.borrow_mut();
        assert!(state.running.is_none());
        let run = state.runs.pop_front().ok_or(Error::Start(2))?;
        state.printed.extend(run.output.bytes());
        state.starts += 1;
        state.running = Some(run);
        Ok(3)
    }

    fn ended(&mut self) -> Result<Option<Finished>, Error> {
        let mut state = self.0.borrow_mut();
        if let Some(error) = state.wait_error.take() {
            state.running = None;
            return Err(error);
        }
        let status = state.running.as_ref().and_then(|run| run.status);
        if status.is_some() {
            state.running = None;
        }
        Ok(status.map(|status| Finished {
            cpu_ns: RUN_CPU_NS,
            status,
        }))
    }

    fn read(&mut self, room: &mut [u8]) -> Result<usize, Error> {
        let mut state = self.0.borrow_mut();
        let length = state.printed.len().min(room.len()).min(READ_BYTES_MAX);
        for (to, from) in room.iter_mut().zip(state.printed.drain(..length)) {
            *to = from;
        }
        if length == 0
            && let Some(output) = state.later.pop_front()
        {
            state.printed.extend(output.bytes());
        }
        Ok(length)
    }

    fn stop(&mut self) -> Result<(), Error> {
        let mut state = self.0.borrow_mut();
        state.stops += 1;
        if let Some(run) = &mut state.running {
            run.status = Some(KILLED);
        }
        Ok(())
    }
}
