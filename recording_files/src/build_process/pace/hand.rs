//! A clock a test moves by hand, which passes the time of a rest at once.
use std::cell::{Cell, RefCell};
use std::io;
use std::rc::Rc;

use super::Clock;

/// Keeps the rests asked of it, in their order.
#[derive(Default)]
pub(crate) struct Hand {
    pub cpu_ns: Cell<u64>,
    pub awake_ns: Cell<u64>,
    /// The CPU the build uses between two looks at it.
    pub cpu_per_look_ns: Cell<u64>,
    pub rests: RefCell<Vec<u64>>,
    /// Whether a rest finds that nobody waits for the build.
    pub alone: Cell<bool>,
}

impl Hand {
    pub(crate) fn at(cpu_ns: u64, awake_ns: u64) -> Rc<Self> {
        Rc::new(Self {
            cpu_ns: Cell::new(cpu_ns),
            awake_ns: Cell::new(awake_ns),
            ..Self::default()
        })
    }
}

impl Clock for Rc<Hand> {
    fn cpu_ns(&self) -> io::Result<u64> {
        self.cpu_ns
            .set(self.cpu_ns.get() + self.cpu_per_look_ns.get());
        Ok(self.cpu_ns.get())
    }

    fn awake_ns(&self) -> u64 {
        self.awake_ns.get()
    }

    fn rest(&self, rest_ns: u64) -> io::Result<()> {
        if self.alone.get() {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        self.rests.borrow_mut().push(rest_ns);
        self.awake_ns.set(self.awake_ns.get() + rest_ns);
        Ok(())
    }
}
