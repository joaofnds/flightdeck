use crate::identity::ProcessCreation;
use crate::processes::{self, Process, Task, Unreadable, Usage};
use crate::programs::test_dictionary::TestDictionary;

use super::super::*;

pub struct Harness {
    pub dictionary: TestDictionary,
    pub sweep: Sweep,
    pub numeric: processes::Sweep,
    pub listing: Vec<i32>,
    pub calls: u32,
}

impl Harness {
    pub fn new(entries: usize) -> Self {
        Self::with_dictionary(TestDictionary::new(entries))
    }

    pub fn with_dictionary(dictionary: TestDictionary) -> Self {
        Self {
            dictionary,
            sweep: Sweep::new(4),
            numeric: processes::Sweep::new(4),
            listing: Vec::with_capacity(4),
            calls: 0,
        }
    }

    pub fn run(&mut self, pids: &[i32], numeric: Result<Process, Unreadable>) {
        self.run_amended(pids, numeric, |_, _, _| {});
    }

    pub fn run_amended(
        &mut self,
        pids: &[i32],
        numeric: Result<Process, Unreadable>,
        amend: impl FnMut(i32, &mut Acquisition, &mut [u8; 4096]),
    ) {
        self.run_in_chunks(pids, pids.len().max(1), numeric, amend);
    }

    /// Sweeps `pids` as `run_amended` does, `chunk_count` pids a call to `run_with`.
    pub fn run_in_chunks(
        &mut self,
        pids: &[i32],
        chunk_count: usize,
        numeric: Result<Process, Unreadable>,
        mut amend: impl FnMut(i32, &mut Acquisition, &mut [u8; 4096]),
    ) {
        self.listing.clear();
        self.listing.extend_from_slice(pids);
        self.sweep.begin(&mut self.numeric, &mut self.listing);
        let listing = std::mem::take(&mut self.listing);
        for chunk in listing.chunks(chunk_count) {
            self.run_chunk(chunk, numeric, &mut amend);
        }
        self.sweep.end(&self.numeric, &listing);
        self.listing = listing;
    }

    pub fn run_chunk(
        &mut self,
        pids: &[i32],
        numeric: Result<Process, Unreadable>,
        amend: &mut impl FnMut(i32, &mut Acquisition, &mut [u8; 4096]),
    ) {
        let calls = &mut self.calls;
        self.sweep
            .run_with(
                &mut self.numeric,
                pids,
                &mut self.dictionary,
                |pid, scratch, output| {
                    *calls += 1;
                    scratch[..15].copy_from_slice(b"/A.app/bin/x\xff\0\0");
                    output.creation_before = Ok(ProcessCreation {
                        unique_id: u64::try_from(pid).unwrap() + 7,
                        pid_version: pid + 1,
                    });
                    output.creation_after = output.creation_before;
                    output.readiness = Ok(());
                    output.path = Some(Ok(13));
                    output.candidate = true;
                    amend(pid, output, scratch);
                    match numeric {
                        Ok(mut process) => {
                            process.pid = pid;
                            process.usage.user_ns = u64::try_from(pid).unwrap();
                            Ok(Ok(process))
                        }
                        Err(error) => Ok(Err(error)),
                    }
                },
            )
            .unwrap();
    }
}

pub fn process() -> Process {
    Process {
        pid: 2,
        usage: Usage {
            awake_ns_at_start: 1,
            user_ns: 2,
            system_ns: 3,
            energy_nj: 4,
            instructions: 5,
            super_instructions: 6,
            cycles: 7,
            idle_wakeups: 8,
            interrupt_wakeups: 9,
            pageins: 10,
            resident_bytes: 11,
            footprint_bytes: 12,
            disk_read_bytes: 13,
            disk_written_bytes: 14,
        },
        task: Task {
            threads: 1,
            faults: 2,
            context_switches: 3,
            mach_syscalls: 4,
            unix_syscalls: 5,
        },
    }
}
