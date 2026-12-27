use std::ffi::c_int;
use std::io;
use std::mem::offset_of;

use crate::clock::Timebase;
use crate::kernel::ESRCH;
use crate::processes::{self, Unreadable};
use crate::push_without_growing;

pub(crate) mod programs;

pub struct Coalitions {
    timebase: Timebase,
    /// The most coalitions the list holds.
    coalition_limit: usize,
    /// The coalitions to read, sorted, with each id once. A coalition leaves once a read finds
    /// no process in it.
    ids: Vec<u64>,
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

impl Coalition {
    /// Returns whether a process still belongs to the coalition, which holds while fewer of its
    /// tasks exited than started.
    #[must_use]
    pub fn holds_a_process(&self) -> bool {
        self.tasks_exited < self.tasks_started
    }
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
    /// Holds at most `coalition_limit` coalitions, with room for them taken once here.
    #[must_use]
    pub fn new(timebase: Timebase, coalition_limit: usize) -> Self {
        assert!(coalition_limit > 0);

        Self {
            timebase,
            coalition_limit,
            ids: Vec::with_capacity(coalition_limit),
            readings: Vec::with_capacity(coalition_limit),
        }
    }

    /// Adds the coalition `id` unless it holds it already. A coalition past the limit is an
    /// error, and the list does not grow.
    pub fn add(&mut self, id: u64) -> io::Result<()> {
        let capacity = self.ids.capacity();
        assert!(self.ids.len() <= self.coalition_limit);
        assert!(self.coalition_limit <= capacity);
        let Err(position) = self.ids.binary_search(&id) else {
            return Ok(());
        };

        if self.ids.len() < self.coalition_limit {
            self.ids.insert(position, id);
            // The ids stay sorted, with each id once.
            if position > 0 {
                assert!(self.ids[position - 1] < id);
            }
            if position + 1 < self.ids.len() {
                assert!(id < self.ids[position + 1]);
            }
            assert_eq!(capacity, self.ids.capacity());
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::QuotaExceeded,
                format!(
                    "the coalitions reached the limit of {}",
                    self.coalition_limit
                ),
            ))
        }
    }

    pub fn read(&mut self) -> io::Result<()> {
        assert!(self.ids.len() <= self.coalition_limit);
        assert!(self.coalition_limit <= self.readings.capacity());
        assert!(self.ids.windows(2).all(|pair| pair[0] < pair[1]));
        self.readings.clear();

        for &id in &self.ids {
            let mut usage = CoalitionResourceUsage::default();
            let returned = unsafe {
                coalition_info_resource_usage(
                    id,
                    &raw mut usage,
                    size_of::<CoalitionResourceUsage>(),
                )
            };
            if read_returned(returned, io::Error::last_os_error())? {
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

        read_retain(&mut self.ids, &self.readings);

        assert!(self.readings.len() <= self.coalition_limit);
        Ok(())
    }
}

/// Keeps among `ids` each coalition whose reading in `readings` holds a process. `readings`
/// holds a reading for each coalition macOS still has, in the order of `ids`.
///
/// A coalition with no process left stays readable for minutes at least, so holding it would
/// fill the list over a long run. Its last reading is in `readings`, and a start that names it
/// again adds it back.
fn read_retain(ids: &mut Vec<u64>, readings: &[Coalition]) {
    assert!(readings.len() <= ids.len());

    let mut unmatched = readings.iter().peekable();
    ids.retain(|&id| {
        unmatched
            .next_if(|coalition| coalition.id == id)
            .is_some_and(Coalition::holds_a_process)
    });

    assert!(unmatched.next().is_none());
    assert!(ids.len() <= readings.len());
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

    /// A reading with every count at zero, for a test to fill the counts it needs.
    const READING: Coalition = Coalition {
        id: 1,
        tasks_started: 0,
        tasks_exited: 0,
        cpu_ns: 0,
        interrupt_wakeups: 0,
        idle_wakeups: 0,
        disk_read_bytes: 0,
        disk_written_bytes: 0,
        gpu_ns: 0,
        energy_nj: 0,
        fastest_ns: 0,
    };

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
        coalitions.add(own_coalition()).unwrap();
        coalitions.read().unwrap();
        let before = coalitions.readings[0];

        spin_on_this_thread_for(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(1));
        coalitions.read().unwrap();

        let after = coalitions.readings[0];
        assert!(
            after.cpu_ns - before.cpu_ns >= 50_000_000,
            "grew {} ns",
            after.cpu_ns - before.cpu_ns
        );
        assert!(after.fastest_ns <= after.cpu_ns);
    }

    #[test]
    fn reads_each_coalition_once_however_many_processes_it_holds() {
        // Goal: a coalition added twice, as two of its processes would add it, is read once.
        // Method: add this process's coalition twice, and read every coalition.
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), COALITION_LIMIT);
        coalitions.add(own_coalition()).unwrap();
        coalitions.add(own_coalition()).unwrap();

        coalitions.read().unwrap();

        assert_eq!(1, coalitions.readings.len());
    }

    #[test]
    fn refuses_a_coalition_past_its_limit_without_growing() {
        // Goal: a coalition past the limit is an error, and the list keeps the room it was given.
        // Method: fill a set with room for one coalition, then add a second.
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), 1);
        coalitions.add(1).unwrap();
        let capacity = coalitions.ids.capacity();

        let added = coalitions.add(2);

        assert_eq!(io::ErrorKind::QuotaExceeded, added.unwrap_err().kind());
        assert_eq!(capacity, coalitions.ids.capacity());
    }

    #[test]
    fn adds_a_coalition_it_holds_already_at_its_limit() {
        // Goal: a full set still takes a coalition it holds, since holding it again takes no room.
        // Method: fill a set with room for one coalition, then add that one again.
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), 1);
        coalitions.add(1).unwrap();

        let added = coalitions.add(1);

        assert!(added.is_ok(), "{added:?}");
    }

    #[test]
    fn finds_a_coalition_it_holds_whatever_order_the_coalitions_came_in() {
        // Goal: a full set finds a coalition it holds after a lower one was added, since it
        // keeps its ids sorted.
        // Method: fill a set with room for two with 3 and then 1, and add 3 again.
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), 2);
        coalitions.add(3).unwrap();
        coalitions.add(1).unwrap();

        let added = coalitions.add(3);

        assert!(added.is_ok(), "{added:?}");
    }

    #[test]
    fn holds_a_process_until_every_task_it_started_exited() {
        // Goal: a coalition holds a process while fewer of its tasks exited than started, and
        // none once as many exited as started, which is how an ended app's coalition reads.
        // Method: a reading with one task left, and the same reading once that task exited.
        let running = Coalition {
            tasks_started: 4,
            tasks_exited: 3,
            ..READING
        };
        let ended = Coalition {
            tasks_exited: 4,
            ..running
        };

        assert!(running.holds_a_process());
        assert!(!ended.holds_a_process());
    }

    #[test]
    fn keeps_only_the_coalitions_read_holding_a_process() {
        // Goal: after a read, the list keeps a coalition only while its reading holds a process,
        // so neither one macOS no longer has nor one whose processes all exited stays.
        // Method: keep from coalitions 1 to 4 with readings for 2 and 4, holding a process, and
        // 3, holding none, as a read that found 1 gone would give.
        let running = Coalition {
            tasks_started: 1,
            ..READING
        };
        let ended = Coalition {
            id: 3,
            tasks_started: 1,
            tasks_exited: 1,
            ..READING
        };
        let readings = [
            Coalition { id: 2, ..running },
            ended,
            Coalition { id: 4, ..running },
        ];
        let mut ids = vec![1, 2, 3, 4];

        read_retain(&mut ids, &readings);

        assert_eq!(vec![2, 4], ids);
    }

    #[test]
    fn drops_a_coalition_macos_does_not_have() {
        // Goal: a coalition macOS no longer has leaves the list without a reading, since its last
        // reading was taken while it had one.
        // Method: fill a set with room for one with coalition 0, which macOS reports with ESRCH,
        // read every coalition, and add this process's coalition in the room 0 held.
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), 1);
        coalitions.add(0).unwrap();

        coalitions.read().unwrap();
        let added = coalitions.add(own_coalition());

        assert!(coalitions.readings.is_empty());
        assert!(added.is_ok(), "{added:?}");
    }

    #[test]
    fn reports_a_coalition_read_failing_with_another_errno() {
        // Goal: a coalition read that fails with an errno other than ESRCH is that error, rather
        // than the coalition leaving the list as if macOS no longer had it.
        // Method: add this process's jetsam coalition, which is no resource coalition, so macOS
        // refuses to read its resource usage with EINVAL.
        const COALITION_TYPE_JETSAM: usize = 1;
        let pid = std::process::id().cast_signed();
        let info = unsafe { processes::pid_info::<ProcPidcoalitioninfo>(pid) };
        let jetsam = info.unwrap().ok().unwrap().coalition_id[COALITION_TYPE_JETSAM];
        let mut coalitions = Coalitions::new(Timebase::read().unwrap(), COALITION_LIMIT);
        coalitions.add(jetsam).unwrap();

        let read = coalitions.read();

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
            coalitions.add(own_coalition()).unwrap();
            coalitions.read().unwrap();
            let before = coalitions.readings[0];
            let own_before = processes::read_usage(timebase, pid).unwrap().unwrap();

            spin_on_this_thread_for(Duration::from_millis(50));

            let own_after = processes::read_usage(timebase, pid).unwrap().unwrap();
            coalitions.read().unwrap();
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
