use std::os::unix::ffi::OsStrExt;
use std::time::Instant;

use collector::files::FilesDictionary;

use super::Fixture;
use crate::allocation;

impl Fixture {
    pub fn exercise_sweep(&self) {
        let mut dictionary = FilesDictionary::new();
        let mut numeric = collector::processes::Sweep::new(1);
        let mut programs = collector::programs::sweep::Sweep::new(1);
        let mut pids = vec![self.pid()];
        let timebase = collector::clock::Timebase::read().unwrap();
        let mut previous = None;
        for tick in 1..=2 {
            let started = Instant::now();
            let allocations = allocation::calls_in(|| {
                programs
                    .run(timebase, &mut numeric, &mut pids, &mut dictionary)
                    .unwrap();
            });
            let elapsed_ns = started.elapsed().as_nanos();
            assert_eq!(0, allocations);
            assert_eq!(1, programs.diagnostics().measured);
            assert_eq!(1, numeric.readings.len());
            let observation = programs.observations()[0];
            assert_eq!(self.pid(), observation.pid);
            assert_eq!(Some(&self.ack.creation), observation.creation());
            let reference = observation.program().copied().unwrap();
            if let Some(previous) = previous {
                assert_eq!(previous, reference);
            }
            previous = Some(reference);
            let program = dictionary.program(reference.number());
            assert_eq!(b"identity_probe", program.executable_name);
            assert_eq!(Some(self.app_a.as_os_str().as_bytes()), program.app_path);
            eprintln!(
                "actual_sweep tick={tick} pid={} creation={:?} reference={reference:?} \
                elapsed_ns={elapsed_ns} rust_allocator_calls={allocations}",
                self.pid(),
                self.ack.creation,
            );
        }
    }
}
