//! A builder in the test's process whose builds run on for as long as the test holds them.
use std::cell::Cell;
use std::io;
use std::path::Path;
use std::rc::Rc;

use super::{Build, BuildRequest, InProcessBuild};
use crate::period::{LeftOut, Period};

/// What the test has its builds do, which it can change while one runs.
pub(crate) type Hold = Rc<Cell<Builds>>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Builds {
    /// Each ends in its call, and one that ran on ends.
    #[default]
    End,
    /// Those of the period's files run on.
    RunOn(Period),
    /// Each runs on until it is next asked after, and then fails, its output still there.
    Fail,
}

pub(crate) struct HeldBuild {
    hold: Hold,
    running: Option<(Period, LeftOut)>,
}

impl HeldBuild {
    pub(crate) fn new(hold: &Hold) -> Self {
        Self {
            hold: Rc::clone(hold),
            running: None,
        }
    }

    /// Whether a build of a file of `period` ends in its call.
    fn ends(&self, period: Period) -> bool {
        match self.hold.get() {
            Builds::End => true,
            Builds::RunOn(held) => held != period,
            Builds::Fail => false,
        }
    }
}

impl Build for HeldBuild {
    fn build(
        &mut self,
        recording: &Path,
        request: &BuildRequest<'_>,
    ) -> io::Result<Option<LeftOut>> {
        assert!(self.running.is_none(), "one build runs at a time");
        let built = InProcessBuild.build(recording, request)?;
        if self.ends(request.period) {
            return Ok(built);
        }
        self.running = built.map(|left_out| (request.period, left_out));
        Ok(None)
    }

    fn ended(&mut self) -> Option<io::Result<LeftOut>> {
        let (period, left_out) = self.running.expect("a build is under way");
        if self.hold.get() == Builds::RunOn(period) {
            return None;
        }
        self.running = None;
        Some(if self.hold.get() == Builds::Fail {
            Err(io::ErrorKind::Other.into())
        } else {
            Ok(left_out)
        })
    }

    fn cancel(&mut self) {
        assert!(self.running.take().is_some(), "a build is under way");
    }
}
