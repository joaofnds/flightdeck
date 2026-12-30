use std::ffi::c_int;
use std::io;
use std::mem::offset_of;

use crate::clock::Timebase;
use crate::kernel::ESRCH;
use crate::processes::{self, Unreadable};
use crate::push_without_growing;

pub(crate) mod programs;

/// The totals of the coalitions a tick needs.
pub struct Coalitions {
    timebase: Timebase,
    /// The most coalitions a tick reads.
    coalition_limit: usize,
    /// The last read's, in order of id.
    pub readings: Vec<Coalition>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coalition {
    pub id: u64,
    pub tasks_started: u64,
    pub tasks_exited: u64,
    pub cpu_ns: u64,
    pub interrupt_wakeups: u64,
    pub idle_wakeups: u64,
    pub disk_read_bytes: u64,
    pub disk_written_bytes: u64,
    pub gpu_ns: u64,
    pub energy_nj: u64,
    /// The part of `cpu_ns` spent on the Mac's fastest cores.
    pub fastest_ns: u64,
}

/// The first 184 bytes of `struct coalition_resource_usage`, which the call fills only up to
/// the size it is given.
#[repr(C)]
#[derive(Default)]
struct CoalitionResourceUsage {
    tasks_started: u64,
    tasks_exited: u64,
    time_nonempty: u64,
    cpu_time: u64,
    interrupt_wakeups: u64,
    platform_idle_wakeups: u64,
    bytesread: u64,
    byteswritten: u64,
    gpu_time: u64,
    cpu_time_billed_to_me: u64,
    cpu_time_billed_to_others: u64,
    energy: u64,
    logical_immediate_writes: u64,
    logical_deferred_writes: u64,
    logical_invalidated_writes: u64,
    logical_metadata_writes: u64,
    logical_immediate_writes_to_external: u64,
    logical_deferred_writes_to_external: u64,
    logical_invalidated_writes_to_external: u64,
    logical_metadata_writes_to_external: u64,
    energy_billed_to_me: u64,
    energy_billed_to_others: u64,
    cpu_ptime: u64,
}

const _: () = assert!(size_of::<CoalitionResourceUsage>() == 184);
const _: () = assert!(offset_of!(CoalitionResourceUsage, tasks_started) == 0);
const _: () = assert!(offset_of!(CoalitionResourceUsage, tasks_exited) == 8);
const _: () = assert!(offset_of!(CoalitionResourceUsage, cpu_time) == 24);
const _: () = assert!(offset_of!(CoalitionResourceUsage, interrupt_wakeups) == 32);
const _: () = assert!(offset_of!(CoalitionResourceUsage, platform_idle_wakeups) == 40);
const _: () = assert!(offset_of!(CoalitionResourceUsage, bytesread) == 48);
const _: () = assert!(offset_of!(CoalitionResourceUsage, byteswritten) == 56);
const _: () = assert!(offset_of!(CoalitionResourceUsage, gpu_time) == 64);
const _: () = assert!(offset_of!(CoalitionResourceUsage, energy) == 88);
const _: () = assert!(offset_of!(CoalitionResourceUsage, cpu_ptime) == 176);

unsafe extern "C" {
    fn coalition_info_resource_usage(
        coalition_id: u64,
        usage: *mut CoalitionResourceUsage,
        size: usize,
    ) -> c_int;
}

impl Coalitions {
    /// Reads at most `coalition_limit` coalitions a tick, with room for them taken once here.
    #[must_use]
    pub fn new(timebase: Timebase, coalition_limit: usize) -> Self {
        assert!(coalition_limit > 0);

        Self {
            timebase,
            coalition_limit,
            readings: Vec::with_capacity(coalition_limit),
        }
    }

    /// Reads each coalition of `ids`, which rise. One macOS no longer has gives no reading, and one
    /// past the limit is an error.
    pub(crate) fn read(&mut self, ids: impl Iterator<Item = u64>) -> io::Result<()> {
        self.readings.clear();

        for id in ids {
            if let Some(last) = self.readings.last() {
                assert!(last.id < id);
            }
            let mut usage = CoalitionResourceUsage::default();
            let returned = unsafe {
                coalition_info_resource_usage(
                    id,
                    &raw mut usage,
                    size_of::<CoalitionResourceUsage>(),
                )
            };
            if read_returned(returned, io::Error::last_os_error())? {
                if self.readings.len() == self.coalition_limit {
                    return Err(io::Error::new(
                        io::ErrorKind::QuotaExceeded,
                        format!(
                            "the coalitions reached the limit of {}",
                            self.coalition_limit
                        ),
                    ));
                }
                let coalition = Coalition {
                    id,
                    tasks_started: usage.tasks_started,
                    tasks_exited: usage.tasks_exited,
                    cpu_ns: self.timebase.nanoseconds(usage.cpu_time)?,
                    interrupt_wakeups: usage.interrupt_wakeups,
                    idle_wakeups: usage.platform_idle_wakeups,
                    disk_read_bytes: usage.bytesread,
                    disk_written_bytes: usage.byteswritten,
                    gpu_ns: usage.gpu_time,
                    energy_nj: usage.energy,
                    fastest_ns: self.timebase.nanoseconds(usage.cpu_ptime)?,
                };
                push_without_growing(&mut self.readings, coalition);
            }
        }

        assert!(self.readings.len() <= self.coalition_limit);
        Ok(())
    }
}

/// Reads what a `coalition_info_resource_usage` `returned`, and the `error` it set where it
/// failed, which it does by returning -1: true where it read the coalition, false where macOS
/// no longer has it, and any other failure as the error it is.
fn read_returned(returned: c_int, error: io::Error) -> io::Result<bool> {
    assert!(error.raw_os_error().is_some());

    if returned == 0 {
        Ok(true)
    } else {
        if returned == -1 {
            if error.raw_os_error() == Some(ESRCH) {
                Ok(false)
            } else {
                Err(error)
            }
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("coalition_info_resource_usage returned {returned}, neither 0 nor -1"),
            ))
        }
    }
}

/// A process's coalitions, as `struct proc_pidcoalitioninfo` declares it, one id for each
/// coalition type.
#[repr(C)]
struct ProcPidcoalitioninfo {
    coalition_id: [u64; 2],
    reserved: [u64; 3],
}

const _: () = assert!(size_of::<ProcPidcoalitioninfo>() == 40);
const _: () = assert!(offset_of!(ProcPidcoalitioninfo, coalition_id) == 0);

impl processes::PidInfo for ProcPidcoalitioninfo {
    const FLAVOR: c_int = 20; // PROC_PIDCOALITIONINFO
}
const COALITION_TYPE_RESOURCE: usize = 0;

pub fn coalition_of(pid: i32) -> io::Result<Option<u64>> {
    assert!(pid >= 0);
    assert!(pid <= processes::PID_MAX);

    let info = unsafe { processes::pid_info::<ProcPidcoalitioninfo>(pid) }?;
    coalition_of_info(pid, info)
}

/// Returns the resource coalition that `info`, a read of the coalitions of `pid`, gives. A
/// process that is gone has none. One that refused is in one all the same, so the refusal is
/// an error.
fn coalition_of_info(
    pid: i32,
    info: Result<ProcPidcoalitioninfo, Unreadable>,
) -> io::Result<Option<u64>> {
    match info {
        Ok(info) => Ok(Some(info.coalition_id[COALITION_TYPE_RESOURCE])),
        Err(Unreadable::Gone) => Ok(None),
        Err(Unreadable::Refused) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("pid {pid} refused to say its coalition"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::cost::spin_on_this_thread_for;
    use crate::kernel::EINVAL;

    const COALITION_LIMIT: usize = 16;

    fn own_coalition() -> u64 {
        coalition_of(std::process::id().cast_signed())
            .unwrap()
            .unwrap()
    }

    #[test]
    fn counts_the_cpu_time_this_process_spends_in_its_coalition() {
        // Goal: a coalition's CPU time grows by at least the time one of its processes spends.
        // Method: read this process's coalition before and after spinning 50 ms on one thread,
        // and sleep before the second read, since the coalition takes in a running thread's time
        // only when the thread blocks or its 10 ms time slice ends.
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), COALITION_LIMIT);
        coalitions.read([own_coalition()].into_iter()).unwrap();
        let before = coalitions.readings[0];

        spin_on_this_thread_for(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(1));
        coalitions.read([own_coalition()].into_iter()).unwrap();

        let after = coalitions.readings[0];
        assert!(
            after.cpu_ns - before.cpu_ns >= 50_000_000,
            "grew {} ns",
            after.cpu_ns - before.cpu_ns
        );
        assert!(after.fastest_ns <= after.cpu_ns);
    }

    #[test]
    fn refuses_a_coalition_past_its_limit_without_growing() {
        // Goal: a coalition past the limit is an error, and the list keeps the room it was given.
        // Method: read two coalitions with room for one.
        let mut ids = [coalition_of(1).unwrap().unwrap(), own_coalition()];
        ids.sort_unstable();
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), 1);
        let capacity = coalitions.readings.capacity();

        let read = coalitions.read(ids.into_iter());

        assert_eq!(io::ErrorKind::QuotaExceeded, read.unwrap_err().kind());
        assert_eq!(capacity, coalitions.readings.capacity());
    }

    #[test]
    fn a_coalition_macos_does_not_have_gives_no_reading() {
        // Goal: a coalition macOS dropped since it was named ends no run and leaves no reading.
        // Method: read coalition 0, which macOS reports with ESRCH, and then this process's.
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), COALITION_LIMIT);

        coalitions.read([0, own_coalition()].into_iter()).unwrap();

        let [own] = coalitions.readings[..] else {
            panic!("{:?}", coalitions.readings);
        };
        assert_eq!(own.id, own_coalition());
    }

    #[test]
    fn reports_a_coalition_read_failing_with_another_errno() {
        // Goal: a coalition read that fails with an errno other than ESRCH is that error, rather
        // than no reading, as if macOS no longer had the coalition.
        // Method: read this process's jetsam coalition, which is no resource coalition, so macOS
        // refuses to read its resource usage with EINVAL.
        const COALITION_TYPE_JETSAM: usize = 1;
        let pid = std::process::id().cast_signed();
        let info = unsafe { processes::pid_info::<ProcPidcoalitioninfo>(pid) };
        let jetsam = info.unwrap().ok().unwrap().coalition_id[COALITION_TYPE_JETSAM];
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), COALITION_LIMIT);

        let read = coalitions.read([jetsam].into_iter());

        assert_eq!(Some(EINVAL), read.unwrap_err().raw_os_error());
    }

    #[test]
    fn refuses_a_coalition_read_that_returned_neither_success_nor_failure() {
        // Goal: coalition_info_resource_usage returns 0 or -1, so any other value is an error
        // rather than a reading taken from whatever errno an earlier call left.
        // Method: read a call that returned 1 with ESRCH left in errno.
        let returned = read_returned(1, io::Error::from_raw_os_error(ESRCH));

        assert_eq!(io::ErrorKind::InvalidData, returned.unwrap_err().kind());
    }

    #[test]
    fn finds_a_child_in_its_parents_coalition() {
        // Goal: a child starts in its parent's coalition.
        // Method: spawn a child that sleeps, and find its coalition.
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("1")
            .spawn()
            .unwrap();

        let found = coalition_of(child.id().cast_signed()).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();

        assert_eq!(Some(own_coalition()), found);
    }

    #[test]
    fn finds_no_coalition_for_a_reaped_pid() {
        // Goal: a pid whose process exited and was reaped has no coalition.
        // Method: spawn a child, wait for it, and ask for its pid's coalition.
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        child.wait().unwrap();

        assert_eq!(None, coalition_of(child.id().cast_signed()).unwrap());
    }

    #[test]
    fn reports_a_process_refusing_its_coalition_as_an_error() {
        // Goal: a process that refuses to say its coalition is an error, rather than a process in
        // no coalition, since every process is in one.
        // Method: take a refused read, since no process this user can name refuses it.
        let coalition = coalition_of_info(1, Err(Unreadable::Refused));

        assert_eq!(
            io::ErrorKind::PermissionDenied,
            coalition.unwrap_err().kind()
        );
    }

    /// The tests whose subject is the energy this Mac counts, which only an Apple silicon Mac
    /// runs. CI's virtual Mac counts none, so its check skips this module.
    mod this_mac {
        use super::*;

        #[test]
        fn counts_the_energy_this_process_spends_in_its_coalition() {
            // Goal: a coalition's energy grows by at least what one of its processes spends.
            // Method: read this process's coalition and usage before and after spinning 50 ms.
            let timebase = Timebase::read().unwrap();
            let pid = std::process::id().cast_signed();
            let mut coalitions = Coalitions::new(timebase, COALITION_LIMIT);
            coalitions.read([own_coalition()].into_iter()).unwrap();
            let before = coalitions.readings[0];
            let own_before = processes::read_usage(timebase, pid).unwrap().unwrap();

            spin_on_this_thread_for(Duration::from_millis(50));

            let own_after = processes::read_usage(timebase, pid).unwrap().unwrap();
            coalitions.read([own_coalition()].into_iter()).unwrap();
            let after = coalitions.readings[0];
            let own_nj = own_after.energy_nj - own_before.energy_nj;
            assert!(
                after.energy_nj - before.energy_nj >= own_nj,
                "coalition grew {} nJ, this process {own_nj} nJ",
                after.energy_nj - before.energy_nj
            );
        }
    }
}
