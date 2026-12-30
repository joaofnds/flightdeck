use std::ffi::{c_int, c_void};
use std::io;
use std::mem::offset_of;

use crate::clock::Timebase;
use crate::kernel::{self, EPERM, ESRCH};
use crate::push_without_growing;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Process {
    pub pid: i32,
    pub usage: Usage,
    pub task: Task,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub awake_ns_at_start: u64,
    pub user_ns: u64,
    pub system_ns: u64,
    pub energy_nj: u64,
    pub instructions: u64,
    /// The part of its user and system time it spent on the Mac's fastest cores.
    pub fastest_ns: u64,
    pub cycles: u64,
    pub idle_wakeups: u64,
    pub interrupt_wakeups: u64,
    pub pageins: u64,
    pub resident_bytes: u64,
    pub footprint_bytes: u64,
    pub disk_read_bytes: u64,
    pub disk_written_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Task {
    pub threads: i32,
    pub faults: i32,
    pub context_switches: i32,
    pub mach_syscalls: i32,
    pub unix_syscalls: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    Refused,
    Gone,
}

/// The sweeps in which each process gives its usage at least once, however long it stands still.
const SWEEPS_PER_USAGE: u32 = 10;

pub struct Sweep {
    pub readings: Vec<Process>,
    pub refused: u32,
    pub gone: u32,
    /// The readings of the sweep before.
    last: Vec<Process>,
    /// How many sweeps `begin` started since every process last had its turn.
    turn: u32,
}

impl Sweep {
    /// A sweep with room taken once for every process a listing holds, at most
    /// `process_limit`.
    #[must_use]
    pub fn new(process_limit: usize) -> Self {
        assert!(process_limit > 0);

        Self {
            readings: Vec::with_capacity(process_limit),
            refused: 0,
            gone: 0,
            last: Vec::with_capacity(process_limit),
            turn: 0,
        }
    }

    pub fn run(&mut self, timebase: Timebase, pids: &[i32]) -> io::Result<()> {
        assert!(pids.len() <= self.readings.capacity());
        self.clear();

        for &pid in pids {
            self.push_reading(pid, read(timebase, pid)?);
        }

        // Each pid is read or counted once.
        assert!(self.readings.len() <= pids.len());
        let unread = pids.len() - self.readings.len();
        assert_eq!(Ok(unread), usize::try_from(self.refused + self.gone));
        Ok(())
    }

    /// Starts a sweep that pushes its readings in order of pid, and keeps those of the last one.
    pub(crate) fn begin(&mut self) {
        std::mem::swap(&mut self.last, &mut self.readings);
        self.clear();
        self.turn = (self.turn + 1) % SWEEPS_PER_USAGE;
    }

    /// The last sweep's reading of `pid`. In one sweep of ten a process has none, since macOS can
    /// change the footprint of one that does not run.
    pub(crate) fn last_of(&self, pid: i32) -> Option<&Process> {
        if pid.unsigned_abs() % SWEEPS_PER_USAGE == self.turn {
            return None;
        }

        let row = self.last.binary_search_by_key(&pid, |last| last.pid);
        row.ok().map(|row| &self.last[row])
    }

    pub(crate) fn clear(&mut self) {
        self.readings.clear();
        self.refused = 0;
        self.gone = 0;
    }

    pub(crate) fn push_reading(&mut self, pid: i32, reading: Result<Process, Unreadable>) {
        match reading {
            Ok(process) => {
                assert_eq!(pid, process.pid);
                push_without_growing(&mut self.readings, process);
            }
            Err(Unreadable::Refused) => self.refused += 1,
            Err(Unreadable::Gone) => self.gone += 1,
        }
    }
}

/// `PID_MAX` in XNU's `bsd/sys/proc_internal.h`, which the SDK does not declare, and above every
/// pid macOS gives a process: pids count up to one below it and then wrap to 100.
pub const PID_MAX: i32 = 99_999;

#[repr(C)]
struct RusageInfoV6 {
    uuid: [u8; 16],
    user_time: u64,
    system_time: u64,
    pkg_idle_wkups: u64,
    interrupt_wkups: u64,
    pageins: u64,
    wired_size: u64,
    resident_size: u64,
    phys_footprint: u64,
    proc_start_abstime: u64,
    proc_exit_abstime: u64,
    child_user_time: u64,
    child_system_time: u64,
    child_pkg_idle_wkups: u64,
    child_interrupt_wkups: u64,
    child_pageins: u64,
    child_elapsed_abstime: u64,
    diskio_bytesread: u64,
    diskio_byteswritten: u64,
    cpu_time_qos_default: u64,
    cpu_time_qos_maintenance: u64,
    cpu_time_qos_background: u64,
    cpu_time_qos_utility: u64,
    cpu_time_qos_legacy: u64,
    cpu_time_qos_user_initiated: u64,
    cpu_time_qos_user_interactive: u64,
    billed_system_time: u64,
    serviced_system_time: u64,
    logical_writes: u64,
    lifetime_max_phys_footprint: u64,
    instructions: u64,
    cycles: u64,
    billed_energy: u64,
    serviced_energy: u64,
    interval_max_phys_footprint: u64,
    runnable_time: u64,
    flags: u64,
    user_ptime: u64,
    system_ptime: u64,
    pinstructions: u64,
    pcycles: u64,
    energy_nj: u64,
    penergy_nj: u64,
    secure_time_in_system: u64,
    secure_ptime_in_system: u64,
    neural_footprint: u64,
    lifetime_max_neural_footprint: u64,
    interval_max_neural_footprint: u64,
    conclave_footprint: u64,
    page_wait_time_mach: u64,
    page_cache_hits: u64,
    reserved: [u64; 6],
}

const _: () = assert!(size_of::<RusageInfoV6>() == 464);
const _: () = assert!(offset_of!(RusageInfoV6, user_time) == 16);
const _: () = assert!(offset_of!(RusageInfoV6, system_time) == 24);
const _: () = assert!(offset_of!(RusageInfoV6, pkg_idle_wkups) == 32);
const _: () = assert!(offset_of!(RusageInfoV6, interrupt_wkups) == 40);
const _: () = assert!(offset_of!(RusageInfoV6, pageins) == 48);
const _: () = assert!(offset_of!(RusageInfoV6, resident_size) == 64);
const _: () = assert!(offset_of!(RusageInfoV6, phys_footprint) == 72);
const _: () = assert!(offset_of!(RusageInfoV6, proc_start_abstime) == 80);
const _: () = assert!(offset_of!(RusageInfoV6, proc_exit_abstime) == 88);
const _: () = assert!(offset_of!(RusageInfoV6, diskio_bytesread) == 144);
const _: () = assert!(offset_of!(RusageInfoV6, diskio_byteswritten) == 152);
const _: () = assert!(offset_of!(RusageInfoV6, instructions) == 248);
const _: () = assert!(offset_of!(RusageInfoV6, cycles) == 256);
const _: () = assert!(offset_of!(RusageInfoV6, user_ptime) == 304);
const _: () = assert!(offset_of!(RusageInfoV6, system_ptime) == 312);
const _: () = assert!(offset_of!(RusageInfoV6, pinstructions) == 320);
const _: () = assert!(offset_of!(RusageInfoV6, energy_nj) == 336);

const RUSAGE_INFO_V6: c_int = 6;

/// Info `proc_pidinfo` gives about a process, which it gives under one flavor.
pub(crate) trait PidInfo {
    const FLAVOR: c_int;
}

/// A process's task, as `struct proc_taskinfo` declares it.
#[repr(C)]
struct ProcTaskinfo {
    virtual_size: u64,
    resident_size: u64,
    total_user: u64,
    total_system: u64,
    threads_user: u64,
    threads_system: u64,
    policy: i32,
    faults: i32,
    pageins: i32,
    cow_faults: i32,
    messages_sent: i32,
    messages_received: i32,
    syscalls_mach: i32,
    syscalls_unix: i32,
    csw: i32,
    threadnum: i32,
    numrunning: i32,
    priority: i32,
}

const _: () = assert!(size_of::<ProcTaskinfo>() == 96);
const _: () = assert!(offset_of!(ProcTaskinfo, faults) == 52);
const _: () = assert!(offset_of!(ProcTaskinfo, syscalls_mach) == 72);
const _: () = assert!(offset_of!(ProcTaskinfo, syscalls_unix) == 76);
const _: () = assert!(offset_of!(ProcTaskinfo, csw) == 80);
const _: () = assert!(offset_of!(ProcTaskinfo, threadnum) == 84);

impl PidInfo for ProcTaskinfo {
    const FLAVOR: c_int = 4; // PROC_PIDTASKINFO
}

/// Room for `struct proc_bsdshortinfo`, which `is_alive` asks for and never reads.
#[repr(C)]
struct ProcBSDShortInfo([u32; 16]);

const _: () = assert!(size_of::<ProcBSDShortInfo>() == 64);
const _: () = assert!(align_of::<ProcBSDShortInfo>() == 4);

impl PidInfo for ProcBSDShortInfo {
    const FLAVOR: c_int = 13; // PROC_PIDT_SHORTBSDINFO
}

unsafe extern "C" {
    fn proc_listallpids(buffer: *mut c_void, buffer_size: c_int) -> c_int;
    fn proc_pidinfo(
        pid: c_int,
        flavor: c_int,
        argument: u64,
        buffer: *mut c_void,
        buffer_size: c_int,
    ) -> c_int;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    fn kill(pid: c_int, signal: c_int) -> c_int;
}

/// Returns how many entries a list takes to hold one for every process macOS runs at once,
/// which `kern.maxproc` gives.
pub fn process_limit() -> io::Result<usize> {
    kernel::read_limit(c"kern.maxproc")
}

/// Returns an empty pid list with room for every process `process_limit` allows and one more,
/// so a listing that fills it holds more processes than the limit allows.
#[must_use]
pub fn pid_list(process_limit: usize) -> Vec<i32> {
    assert!(process_limit > 0);

    Vec::with_capacity(process_limit + 1)
}

/// Lists the pid of every process into `into`, up to the capacity it has, which it never
/// grows. A listing that fills `into` may have been cut short, so it is an error, and so is a
/// pid macOS gives no process. An error leaves `into` empty.
pub fn list_pids(into: &mut Vec<i32>) -> io::Result<()> {
    into.clear();
    let capacity = into.capacity();
    assert!(capacity > 0);
    let buffer_size = c_int::try_from(capacity * size_of::<i32>()).map_err(io::Error::other)?;

    let returned =
        unsafe { proc_listallpids(into.spare_capacity_mut().as_mut_ptr().cast(), buffer_size) };
    let count = list_pids_count(returned, capacity)?;
    // SAFETY: proc_listallpids initializes the prefix its count reports. The count fits the
    // allocation, and clearing the vector exposed all capacity to that call.
    unsafe { into.set_len(count) };

    let listed = list_pids_check(into);
    if listed.is_err() {
        into.clear();
    }
    listed
}

fn list_pids_count(returned: c_int, capacity: usize) -> io::Result<usize> {
    match usize::try_from(returned) {
        Ok(count) if count < capacity => Ok(count),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::QuotaExceeded,
            format!("the pids listed filled the room for {capacity}"),
        )),
        Err(_) => Err(io::Error::last_os_error()),
    }
}

/// Checks that `pids` holds a pid, as a listing holds this process's at least, and that each
/// is one macOS gives a process, from 0 to `PID_MAX`.
fn list_pids_check(pids: &[i32]) -> io::Result<()> {
    if pids.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the listing holds no pid, not even this process's",
        ));
    }

    pids.iter().try_for_each(|&pid| {
        if (0..=PID_MAX).contains(&pid) {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the listing holds pid {pid}, outside 0 to {PID_MAX}"),
            ))
        }
    })
}

/// Returns the pid of this process.
pub fn own_pid() -> io::Result<i32> {
    own_pid_check(std::process::id())
}

/// Checks that `pid`, which macOS reports as this process's, is one macOS gives a process.
fn own_pid_check(pid: u32) -> io::Result<i32> {
    if pid <= PID_MAX.cast_unsigned() {
        Ok(pid.cast_signed())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("this process has pid {pid}, past {PID_MAX}"),
        ))
    }
}

pub fn read(timebase: Timebase, pid: i32) -> io::Result<Result<Process, Unreadable>> {
    read_since(timebase, pid, None)
}

/// Reads a process a caller has a `last` reading of. One that has not run since keeps its usage,
/// which macOS takes longer to add up than the task's own counters.
pub(crate) fn read_since(
    timebase: Timebase,
    pid: i32,
    last: Option<&Process>,
) -> io::Result<Result<Process, Unreadable>> {
    assert!(pid >= 0);
    assert!(pid <= PID_MAX);
    if let Some(last) = last {
        assert_eq!(pid, last.pid);
    }

    let task = match unsafe { pid_info::<ProcTaskinfo>(pid) }? {
        Ok(task) => task,
        Err(unreadable) => return Ok(Err(unreadable)),
    };
    if let Some(last) = last
        && last.stands_at(timebase, &task)
    {
        return Ok(Ok(*last));
    }
    let usage = match read_usage(timebase, pid)? {
        Ok(usage) => usage,
        Err(unreadable) => return Ok(Err(unreadable)),
    };

    Ok(Ok(Process {
        pid,
        usage,
        task: task.counters(),
    }))
}

impl Process {
    /// A thread that ran since moved the task's CPU time, and macOS adds up the usage's from the
    /// same counters. So a usage with the time the task has now is still its own.
    fn stands_at(&self, timebase: Timebase, task: &ProcTaskinfo) -> bool {
        task.numrunning == 0
            && timebase.checked_nanoseconds(task.total_user) == Some(self.usage.user_ns)
            && timebase.checked_nanoseconds(task.total_system) == Some(self.usage.system_ns)
            && task.resident_size == self.usage.resident_bytes
            && task.counters() == self.task
    }
}

impl ProcTaskinfo {
    fn counters(&self) -> Task {
        Task {
            threads: self.threadnum,
            faults: self.faults,
            context_switches: self.csw,
            mach_syscalls: self.syscalls_mach,
            unix_syscalls: self.syscalls_unix,
        }
    }
}

/// The Unix system calls a process has made. The kernel stops counting at `i32::MAX`.
#[cfg(any(test, feature = "process-history"))]
pub(crate) fn unix_syscalls(pid: i32) -> io::Result<Result<i32, Unreadable>> {
    let task = unsafe { pid_info::<ProcTaskinfo>(pid) }?;
    Ok(task.map(|task| task.syscalls_unix))
}

pub fn read_usage(timebase: Timebase, pid: i32) -> io::Result<Result<Usage, Unreadable>> {
    let mut overflow = UsageOverflow::default();
    let result = read_exit_usage(
        timebase,
        pid,
        &mut Err(ExitTimeUnavailable::Unread),
        &mut overflow,
    )?;
    overflow.require_complete()?;

    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitTimeUnavailable {
    Unread,
    Live,
    Overflow,
}

/// The native clock witnesses exit even if its nonzero value overflows nanoseconds.
pub(crate) fn exit_witness(time: Result<u64, ExitTimeUnavailable>) -> Option<bool> {
    match time {
        Err(ExitTimeUnavailable::Unread) => None,
        Ok(0) | Err(ExitTimeUnavailable::Live) => Some(false),
        Ok(_) | Err(ExitTimeUnavailable::Overflow) => Some(true),
    }
}

/// Fields beyond u64 nanoseconds cannot enter a complete reading.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct UsageOverflow {
    pub start: bool,
    pub user: bool,
    pub system: bool,
}

impl UsageOverflow {
    pub(crate) fn require_complete(self) -> io::Result<()> {
        if self != Self::default() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("process time exceeds u64 nanoseconds: {self:?}"),
            ));
        }

        Ok(())
    }
}

/// Exit time comes from the same native sample as the returned counters.
pub(crate) fn read_exit_usage(
    timebase: Timebase,
    pid: i32,
    exit_awake_ns: &mut Result<u64, ExitTimeUnavailable>,
    overflow: &mut UsageOverflow,
) -> io::Result<Result<Usage, Unreadable>> {
    assert!(pid >= 0);
    assert!(pid <= PID_MAX);
    *exit_awake_ns = Err(ExitTimeUnavailable::Unread);
    *overflow = UsageOverflow::default();

    let mut usage = std::mem::MaybeUninit::<RusageInfoV6>::zeroed();
    let returned = unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V6, usage.as_mut_ptr().cast()) };
    if let Err(unreadable) = read_usage_returned(returned, io::Error::last_os_error())? {
        return Ok(Err(unreadable));
    }

    let usage = unsafe { usage.assume_init_ref() };

    *exit_awake_ns = match usage.proc_exit_abstime {
        0 => Err(ExitTimeUnavailable::Live),
        ticks => timebase
            .checked_nanoseconds(ticks)
            .ok_or(ExitTimeUnavailable::Overflow),
    };

    Ok(Ok(usage_of(timebase, usage, overflow)))
}

fn usage_of(timebase: Timebase, usage: &RusageInfoV6, overflow: &mut UsageOverflow) -> Usage {
    let start = timebase.checked_nanoseconds(usage.proc_start_abstime);
    let user = timebase.checked_nanoseconds(usage.user_time);
    let system = timebase.checked_nanoseconds(usage.system_time);
    // Each half rounds down on its own, as the user and the system time do, so the part never
    // passes the whole.
    let user_fastest = timebase.checked_nanoseconds(usage.user_ptime);
    let system_fastest = timebase.checked_nanoseconds(usage.system_ptime);
    let fastest = user_fastest.and_then(|user| user.checked_add(system_fastest?));
    *overflow = UsageOverflow {
        start: start.is_none(),
        user: user.is_none(),
        system: system.is_none(),
    };

    // Saturation keeps overflow outside the signed change columns. Only the overflow
    // bits distinguish it from a genuine u64::MAX in a full-width lifetime reading.
    Usage {
        awake_ns_at_start: start.unwrap_or(u64::MAX),
        user_ns: user.unwrap_or(u64::MAX),
        system_ns: system.unwrap_or(u64::MAX),
        energy_nj: usage.energy_nj,
        instructions: usage.instructions,
        fastest_ns: fastest.unwrap_or(u64::MAX),
        cycles: usage.cycles,
        idle_wakeups: usage.pkg_idle_wkups,
        interrupt_wakeups: usage.interrupt_wkups,
        pageins: usage.pageins,
        resident_bytes: usage.resident_size,
        footprint_bytes: usage.phys_footprint,
        disk_read_bytes: usage.diskio_bytesread,
        disk_written_bytes: usage.diskio_byteswritten,
    }
}

/// The trial must sum ticks before conversion. getrusage loses up to two
/// microseconds for every descendant before adding it to the reaped total.
#[cfg(any(test, feature = "incident-probe"))]
pub fn reaped_cpu_ns() -> io::Result<u64> {
    let pid = own_pid()?;
    let mut usage = std::mem::MaybeUninit::<RusageInfoV6>::zeroed();
    // SAFETY: this is writable storage for the requested V6 structure.
    if unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V6, usage.as_mut_ptr().cast()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call filled the structure, whose fields are integers.
    let usage = unsafe { usage.assume_init_ref() };
    let ticks = usage
        .child_user_time
        .checked_add(usage.child_system_time)
        .ok_or(io::ErrorKind::InvalidData)?;
    Timebase::read()?.nanoseconds(ticks)
}

/// Reads the CPU time, user and system together, of the children this process has waited for
/// and of the children they waited for, which macOS adds up as it reaps each of them.
pub fn read_own_children_cpu_ns() -> io::Result<u64> {
    let mut usage = std::mem::MaybeUninit::<Rusage>::zeroed();
    // SAFETY: getrusage writes a `struct rusage` into memory of that size this function owns.
    if unsafe { getrusage(RUSAGE_CHILDREN, usage.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: getrusage returned 0, so it wrote the whole struct, and zeroed memory is a valid
    // `Rusage` in any case.
    let usage = unsafe { usage.assume_init() };

    let user_ns = usage.utime.nanoseconds()?;
    let system_ns = usage.stime.nanoseconds()?;
    let Some(cpu_ns) = user_ns.checked_add(system_ns) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "a children's user time of {user_ns} ns and system time of {system_ns} ns pass \
                 what a u64 holds"
            ),
        ));
    };
    Ok(cpu_ns)
}

/// A time in seconds and microseconds, as `struct timeval` declares it.
#[repr(C)]
#[derive(Clone, Copy)]
struct Timeval {
    tv_sec: i64,
    tv_usec: i32,
}

const _: () = assert!(size_of::<Timeval>() == 16);
const _: () = assert!(offset_of!(Timeval, tv_sec) == 0);
const _: () = assert!(offset_of!(Timeval, tv_usec) == 8);

impl Timeval {
    /// The time in nanoseconds, or an error where it is negative, its microseconds hold a
    /// second or more, or a u64 cannot hold it.
    fn nanoseconds(self) -> io::Result<u64> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("a time of {} s and {} us", self.tv_sec, self.tv_usec),
            )
        };
        let seconds = u64::try_from(self.tv_sec).map_err(|_| invalid())?;
        let microseconds = u64::try_from(self.tv_usec).map_err(|_| invalid())?;
        if microseconds >= 1_000_000 {
            return Err(invalid());
        }
        seconds
            .checked_mul(1_000_000)
            .and_then(|seconds_us| seconds_us.checked_add(microseconds))
            .and_then(|time_us| time_us.checked_mul(1_000))
            .ok_or_else(invalid)
    }
}

/// What a process has used, as `struct rusage` of <sys/resource.h> declares it.
#[repr(C)]
struct Rusage {
    utime: Timeval,
    stime: Timeval,
    maxrss: i64,
    ixrss: i64,
    idrss: i64,
    isrss: i64,
    minflt: i64,
    majflt: i64,
    nswap: i64,
    inblock: i64,
    oublock: i64,
    msgsnd: i64,
    msgrcv: i64,
    nsignals: i64,
    nvcsw: i64,
    nivcsw: i64,
}

const _: () = assert!(size_of::<Rusage>() == 144);
const _: () = assert!(offset_of!(Rusage, utime) == 0);
const _: () = assert!(offset_of!(Rusage, stime) == 16);

/// <sys/resource.h> of the macOS 27.2 SDK.
const RUSAGE_CHILDREN: c_int = -1;

unsafe extern "C" {
    fn getrusage(who: c_int, usage: *mut Rusage) -> c_int;
}

/// Reads what a `proc_pid_rusage` `returned`, and the `error` it set where it failed, which it
/// does by returning -1.
fn read_usage_returned(returned: c_int, error: io::Error) -> io::Result<Result<(), Unreadable>> {
    assert!(error.raw_os_error().is_some());

    if returned == 0 {
        Ok(Ok(()))
    } else {
        if returned == -1 {
            unreadable_of(error).map(Err)
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }
}

/// Returns whether a process holds `pid`, one running or one that exited and that its parent
/// has not reaped yet, which `is_alive` reports as gone. Asking with signal 0 sends no signal.
pub fn pid_held(pid: i32) -> io::Result<bool> {
    assert!(pid > 0);
    assert!(pid <= PID_MAX);

    // SAFETY: signal 0 only checks that the pid names a process the call could signal.
    let returned = unsafe { kill(pid, 0) };
    pid_held_of(returned, io::Error::last_os_error())
}

/// Reads what `kill` with signal 0 `returned`, and the `error` it set where it failed: a pid
/// another user's process holds refuses the signal and is held, and one no process holds is
/// gone.
fn pid_held_of(returned: c_int, error: io::Error) -> io::Result<bool> {
    if returned == 0 {
        return Ok(true);
    }
    if returned != -1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "kill returned neither 0 nor -1",
        ));
    }
    match unreadable_of(error)? {
        Unreadable::Refused => Ok(true),
        Unreadable::Gone => Ok(false),
    }
}

/// Returns whether a process has `pid`.
pub fn is_alive(pid: i32) -> io::Result<bool> {
    assert!(pid >= 0);
    assert!(pid <= PID_MAX);

    let info = unsafe { pid_info::<ProcBSDShortInfo>(pid) }?;
    Ok(is_alive_of(&info))
}

/// Returns whether the process a read of `info` was about is alive. One that refuses to be
/// read is, since macOS reports a pid no process has as gone, never as refused.
fn is_alive_of<T>(info: &Result<T, Unreadable>) -> bool {
    match info {
        Ok(_) | Err(Unreadable::Refused) => true,
        Err(Unreadable::Gone) => false,
    }
}

/// # Safety
///
/// Every bit pattern must be a valid `T`, as it is for a C struct of integers, since
/// `T` holds whatever bytes the kernel wrote.
pub(crate) unsafe fn pid_info<T: PidInfo>(pid: i32) -> io::Result<Result<T, Unreadable>> {
    const { assert!(T::FLAVOR > 0) };
    assert!(pid >= 0);
    assert!(pid <= PID_MAX);

    let mut info = std::mem::MaybeUninit::<T>::uninit();
    let size = pid_info_size::<T>();
    let written = unsafe { proc_pidinfo(pid, T::FLAVOR, 0, info.as_mut_ptr().cast(), size) };
    if let Err(unreadable) = pid_info_written::<T>(written, io::Error::last_os_error())? {
        return Ok(Err(unreadable));
    }

    Ok(Ok(unsafe { info.assume_init() }))
}

/// The size of `T` as `proc_pidinfo` takes it. A type too large for that fails the build.
fn pid_info_size<T>() -> c_int {
    const { assert!(size_of::<T>() > 0) };
    const { assert!(size_of::<T>() < 1 << 31) };

    match c_int::try_from(size_of::<T>()) {
        Ok(size) => size,
        Err(error) => unreachable!("{error}"),
    }
}

/// Reads what a `proc_pidinfo` asked for a `T` returned: `written`, the count of bytes it
/// wrote, and the `error` it set where it failed, which it does by writing none. A count
/// besides none and the size of `T` is info of another size than `T`.
fn pid_info_written<T>(written: c_int, error: io::Error) -> io::Result<Result<(), Unreadable>> {
    let size = pid_info_size::<T>();
    assert!(error.raw_os_error().is_some());

    if written == size {
        Ok(Ok(()))
    } else {
        if written == 0 {
            unreadable_of(error).map(Err)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("proc_pidinfo wrote {written} bytes of the {size} asked for"),
            ))
        }
    }
}

/// Reads the `error` a call about one process failed with: EPERM as refused, ESRCH as gone,
/// and any other errno as the error it is.
fn unreadable_of(error: io::Error) -> io::Result<Unreadable> {
    assert!(error.raw_os_error().is_some());

    match error.raw_os_error() {
        Some(EPERM) => Ok(Unreadable::Refused),
        Some(ESRCH) => Ok(Unreadable::Gone),
        _ => Err(error),
    }
}

#[cfg(test)]
pub(crate) fn child_that_has_exited() -> std::process::Child {
    use std::ffi::c_uint;

    /// Room for `siginfo_t`, which `waitid` fills and the tests never read.
    #[repr(C)]
    struct Siginfo([u64; 13]);

    const _: () = assert!(size_of::<Siginfo>() == 104);
    const _: () = assert!(align_of::<Siginfo>() == 8);

    const P_PID: c_uint = 1;
    const WEXITED: c_int = 4;
    const WNOWAIT: c_int = 32;

    unsafe extern "C" {
        fn waitid(kind: c_uint, id: u32, info: *mut Siginfo, options: c_int) -> c_int;
    }

    let child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let mut info = std::mem::MaybeUninit::<Siginfo>::zeroed();
    let waited = unsafe { waitid(P_PID, child.id(), info.as_mut_ptr(), WEXITED | WNOWAIT) };
    assert_eq!(0, waited, "{}", io::Error::last_os_error());

    child
}

#[cfg(test)]
mod still_tests;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::cost::spin_on_this_thread_for;
    use crate::kernel::EINVAL;

    /// <sys/resource.h> of the macOS 27.2 SDK.
    const RUSAGE_SELF: c_int = 0;

    unsafe extern "C" {
        fn mach_absolute_time() -> u64;
    }

    fn own_cpu_ns() -> u64 {
        let mut usage = std::mem::MaybeUninit::<Rusage>::uninit();
        let measured = unsafe { getrusage(RUSAGE_SELF, usage.as_mut_ptr()) };
        assert_eq!(0, measured, "{}", io::Error::last_os_error());

        let usage = unsafe { usage.assume_init() };
        usage.utime.nanoseconds().unwrap() + usage.stime.nanoseconds().unwrap()
    }

    #[test]
    fn an_overflowing_final_user_counter_keeps_the_other_native_times() {
        // Goal: a bad conversion never loses another field of the native exit sample.
        // Method: convert three-nanosecond ticks with only user time beyond the limit.
        // SAFETY: the native layout contains only integers and byte arrays.
        let mut raw = unsafe { std::mem::zeroed::<RusageInfoV6>() };
        raw.user_time = u64::MAX;
        raw.system_time = 17;
        raw.proc_start_abstime = 10;
        raw.proc_exit_abstime = 100;
        let mut overflow = UsageOverflow::default();

        let usage = usage_of(Timebase::OVERFLOWING_TICKS, &raw, &mut overflow);

        assert!(overflow.user);
        assert!(!overflow.system);
        assert!(!overflow.start);
        assert_eq!(usage.system_ns, 51);
        assert_eq!(usage.awake_ns_at_start, 30);
    }

    #[test]
    fn the_time_on_the_fastest_cores_adds_the_user_and_the_system_part() {
        // Goal: the time on the fastest cores covers both halves of the CPU time, as CPU time
        // itself does, and a sum or a conversion past the limit is never a small number.
        // Method: convert three-nanosecond ticks of each half, then of halves too large to add.
        // SAFETY: the native layout contains only integers and byte arrays.
        let mut raw = unsafe { std::mem::zeroed::<RusageInfoV6>() };
        raw.user_ptime = 11;
        raw.system_ptime = 6;
        let mut overflow = UsageOverflow::default();

        let both = usage_of(Timebase::OVERFLOWING_TICKS, &raw, &mut overflow);
        raw.user_ptime = u64::MAX;
        let beyond = usage_of(Timebase::OVERFLOWING_TICKS, &raw, &mut overflow);

        assert_eq!(both.fastest_ns, 51);
        assert_eq!(beyond.fastest_ns, u64::MAX);
    }

    #[test]
    fn leaves_unused_pid_storage_untouched() {
        // Goal: a native listing writes only its returned prefix, never the unused capacity.
        // Method: initialize every slot, shorten the list, and inspect its untouched suffix.
        const UNUSED_PID: i32 = -1;
        let mut pids = pid_list(process_limit().unwrap());
        let capacity = pids.capacity();
        pids.resize(capacity, UNUSED_PID);
        pids.truncate(1);
        let pointer = pids.as_ptr();

        list_pids(&mut pids).unwrap();

        assert_eq!(capacity, pids.capacity());
        assert_eq!(pointer, pids.as_ptr());
        assert!(pids.contains(&own_pid().unwrap()));
        assert!(pids.iter().all(|pid| (0..=PID_MAX).contains(pid)));
        assert!(pids.len() < capacity);
        // SAFETY: resize initialized every slot and the allocation has not changed. The
        // native call writes integer PIDs, so the unused slots remain initialized i32 values.
        assert!(
            pids.spare_capacity_mut()
                .iter()
                .all(|pid| unsafe { pid.assume_init() } == UNUSED_PID)
        );
    }

    #[test]
    fn replaces_a_longer_listing_with_only_the_current_pids() {
        // Goal: a shorter native listing exposes no stale elements from the previous list.
        // Method: fill the logical list with invalid PIDs, then read the actual shorter list.
        let mut pids = pid_list(process_limit().unwrap());
        let capacity = pids.capacity();
        pids.resize(capacity, -1);

        list_pids(&mut pids).unwrap();

        assert!(pids.len() < capacity);
        assert!(pids.contains(&own_pid().unwrap()));
        assert!(pids.iter().all(|pid| (0..=PID_MAX).contains(pid)));
    }

    #[test]
    fn repeats_pid_listings_without_heap_calls() {
        // Goal: every successful rescan reuses startup storage without Rust heap activity.
        // Method: warm the native call, then count heap calls across 128 validated rescans.
        let mut pids = pid_list(process_limit().unwrap());
        let capacity = pids.capacity();
        let pointer = pids.as_ptr();
        let own_pid = own_pid().unwrap();
        list_pids(&mut pids).unwrap();

        let allocations = crate::allocator_count::allocator_calls_in(|| {
            for _ in 0..128 {
                list_pids(&mut pids).unwrap();
                assert!(pids.contains(&own_pid));
                assert!(pids.iter().all(|pid| (0..=PID_MAX).contains(pid)));
            }
        });

        assert_eq!(0, allocations);
        assert_eq!(capacity, pids.capacity());
        assert_eq!(pointer, pids.as_ptr());
    }

    #[test]
    fn reports_a_listing_that_fills_its_buffer_without_growing_it() {
        // Goal: a pid listing longer than its buffer is an error, and the buffer keeps the
        // capacity it was given without exposing old contents after failure.
        // Method: replace a prior one-pid list in a buffer smaller than any Mac's listing.
        let mut pids = vec![own_pid().unwrap()];
        let capacity = pids.capacity();

        let listed = list_pids(&mut pids);

        assert_eq!(io::ErrorKind::QuotaExceeded, listed.unwrap_err().kind());
        assert_eq!(capacity, pids.capacity());
        assert!(pids.is_empty());
    }

    #[test]
    fn accepts_a_native_pid_count_below_capacity() {
        // Goal: the largest complete prefix fits without treating unused storage as data.
        // Method: interpret a native count one below the buffer capacity.
        assert_eq!(2, list_pids_count(2, 3).unwrap());
    }

    #[test]
    fn refuses_a_native_pid_count_past_capacity() {
        // Goal: an oversized native result cannot become the vector's readable length.
        // Method: interpret a count beyond the allocation without exposing any storage.
        let count = list_pids_count(3, 2);

        assert_eq!(io::ErrorKind::QuotaExceeded, count.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_negative_native_pid_count() {
        // Goal: a negative native result cannot become the vector's readable length.
        // Method: interpret the native failure value and require an operating-system error.
        let count = list_pids_count(-1, 2);

        assert!(count.unwrap_err().raw_os_error().is_some());
    }

    #[test]
    fn refuses_a_listed_pid_past_pid_max() {
        // Goal: a listing holding a pid past the highest macOS gives is an error, since every
        // function given a listed pid asserts it is one macOS gives.
        // Method: check a listing of 1 and PID_MAX + 1.
        let checked = list_pids_check(&[1, PID_MAX + 1]);

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_negative_listed_pid() {
        // Goal: a listing holding a negative pid is an error, since macOS gives no process one.
        // Method: check a listing of 1 and -1.
        let checked = list_pids_check(&[1, -1]);

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn refuses_an_empty_listing() {
        // Goal: a listing that holds no pid is an error, since it holds this process's at least.
        // Method: check a listing of no pid.
        let checked = list_pids_check(&[]);

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn takes_a_listing_of_the_lowest_and_highest_pids() {
        // Goal: 0, the kernel's pid, and PID_MAX are pids macOS gives, so a listing holds them.
        // Method: check a listing of 0 and PID_MAX.
        let checked = list_pids_check(&[0, PID_MAX]);

        assert!(checked.is_ok(), "{checked:?}");
    }

    #[test]
    fn takes_an_own_pid_of_pid_max() {
        // Goal: PID_MAX is a pid macOS gives, so this process may have it.
        // Method: check an own pid of PID_MAX.
        let checked = own_pid_check(PID_MAX.cast_unsigned());

        assert_eq!(PID_MAX, checked.unwrap());
    }

    #[test]
    fn refuses_an_own_pid_past_pid_max() {
        // Goal: an own pid past the highest macOS gives is an error, since every function given
        // a pid asserts it is one macOS gives.
        // Method: check an own pid of PID_MAX + 1.
        let checked = own_pid_check(100_000);

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn refuses_an_own_pid_past_the_range_of_an_i32() {
        // Goal: an own pid too large for an i32 is an error, rather than a negative pid.
        // Method: check an own pid of u32::MAX, which cast_signed reads as -1.
        let checked = own_pid_check(u32::MAX);

        assert_eq!(io::ErrorKind::InvalidData, checked.unwrap_err().kind());
    }

    #[test]
    fn lists_this_process_among_every_pid() {
        // Goal: a listing holds every process, this one included.
        // Method: list every pid into a list sized from the process limit, and look for this
        // process's pid.
        let mut pids = pid_list(process_limit().unwrap());

        list_pids(&mut pids).unwrap();

        assert!(pids.contains(&std::process::id().cast_signed()));
    }

    #[test]
    fn reads_this_process_with_the_cpu_time_getrusage_reports() {
        // Goal: the CPU time read for a process is the time it spent, in nanoseconds, as getrusage
        // reports it for this process.
        // Method: spin 50 ms, then read this process between two getrusage readings, and take
        // the read within 2 ms of them.
        spin_on_this_thread_for(Duration::from_millis(50));
        let pid = std::process::id().cast_signed();

        let before = own_cpu_ns();
        let process = read(Timebase::read().unwrap(), pid).unwrap().unwrap();
        let after = own_cpu_ns();

        let cpu_ns = process.usage.user_ns + process.usage.system_ns;
        assert!(
            before - 2_000_000 <= cpu_ns,
            "read {cpu_ns} ns, getrusage {before} to {after}"
        );
        assert!(
            cpu_ns <= after + 2_000_000,
            "read {cpu_ns} ns, getrusage {before} to {after}"
        );
    }

    #[test]
    fn reads_the_cpu_time_of_a_child_waited_for_in_nanoseconds() {
        // Goal: a builder's CPU reads in nanoseconds, the unit of every other cost.
        // Method: in a process of its own, where no other test reaps a child, wait for a child
        // that spins for at least 50 ms of CPU, and take the growth of the children's time
        // across it above 50 ms and below 5 s, which a time read in microseconds or in whole
        // seconds would miss.
        crate::tests::with_diagnostics(
            "processes::tests::reads_the_cpu_time_of_a_child_waited_for_in_nanoseconds",
            || {
                let before = read_own_children_cpu_ns().unwrap();
                let ticks_before = reaped_cpu_ns().unwrap();

                let spun = std::process::Command::new("/bin/sh")
                    .arg("-c")
                    .arg("i=0; while [ $i -lt 100000 ]; do i=$((i+1)); done")
                    .status()
                    .unwrap();

                assert!(spun.success());
                let grown_ns = read_own_children_cpu_ns().unwrap() - before;
                let measured = reaped_cpu_ns().unwrap() - ticks_before;
                // The times round down to a microsecond each. On a busy Mac they also came to 20 to
                // 102 microseconds more than the ticks, in 3 runs of 45.
                assert!(measured <= grown_ns + 2_000, "{measured} vs {grown_ns}");
                assert!(grown_ns <= measured + 2_000_000, "{measured} vs {grown_ns}");
                assert!(grown_ns > 50_000_000, "{grown_ns}");
                assert!(grown_ns < 5_000_000_000, "{grown_ns}");
            },
        );
    }

    #[test]
    fn refuses_a_time_whose_microseconds_hold_a_second() {
        // Goal: a time macOS gives with a second or more in its microseconds is an error, never
        // a time read a second short.
        // Method: read 1 s and 1,000,000 us.
        let time = Timeval {
            tv_sec: 1,
            tv_usec: 1_000_000,
        };

        assert_eq!(
            io::ErrorKind::InvalidData,
            time.nanoseconds().unwrap_err().kind()
        );
    }

    #[test]
    fn reads_when_a_process_started_in_awake_time() {
        // Goal: a process's start reads in awake time, the clock the collector keeps.
        // Method: spawn a child, read its start, and take it within a second of the awake time
        // mach_absolute_time reads just after.
        let timebase = Timebase::read().unwrap();
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("1")
            .spawn()
            .unwrap();

        let usage = read_usage(timebase, child.id().cast_signed())
            .unwrap()
            .unwrap();
        let awake_ns = timebase
            .nanoseconds(unsafe { mach_absolute_time() })
            .unwrap();
        child.kill().unwrap();
        child.wait().unwrap();

        let age = Duration::from_nanos(awake_ns - usage.awake_ns_at_start);
        assert!(age < Duration::from_secs(1), "started {age:?} ago");
    }

    #[test]
    fn reads_this_process_in_a_sweep() {
        // Goal: a sweep reads each process it is given.
        // Method: sweep this process's pid alone.
        let pid = std::process::id().cast_signed();
        let mut sweep = Sweep::new(1);

        sweep.run(Timebase::read().unwrap(), &[pid]).unwrap();

        let read: Vec<i32> = sweep.readings.iter().map(|process| process.pid).collect();
        assert_eq!(vec![pid], read);
    }

    #[test]
    fn reads_or_counts_every_listed_pid() {
        // Goal: a sweep of every listed pid reads each one or counts it as refused or gone.
        // Method: sweep a listing of every pid, and compare the readings and counts with it.
        let mut pids = pid_list(process_limit().unwrap());
        list_pids(&mut pids).unwrap();
        let mut sweep = Sweep::new(process_limit().unwrap());

        sweep.run(Timebase::read().unwrap(), &pids).unwrap();

        assert_eq!(
            pids.len(),
            sweep.readings.len() + usize::try_from(sweep.refused + sweep.gone).unwrap()
        );
    }

    #[test]
    fn reads_the_process_limit_from_kern_maxproc() {
        // Goal: the process limit is kern.maxproc, the most processes macOS runs at once.
        // Method: compare the limit with kern.maxproc read as raw bytes.
        let maxproc = i32::from_ne_bytes(kernel::sysctl_bytes(c"kern.maxproc"));

        assert_eq!(usize::try_from(maxproc).unwrap(), process_limit().unwrap());
    }

    #[test]
    fn takes_room_for_every_process_the_limit_allows() {
        // Goal: a sweep takes room at startup for every process the limit allows, so no listing
        // makes a tick grow its readings.
        // Method: build a sweep for this Mac's process limit and compare its room with the limit.
        let limit = process_limit().unwrap();

        let sweep = Sweep::new(limit);

        assert!(sweep.readings.capacity() >= limit);
    }

    #[test]
    fn refuses_launchd_to_a_user_without_root() {
        // Goal: a process this user may not read, such as one another user owns, reads as refused.
        // Method: read launchd, pid 1, which runs as root, as a user without root.
        assert_eq!(
            Unreadable::Refused,
            read(Timebase::read().unwrap(), 1).unwrap().unwrap_err()
        );
    }

    #[test]
    fn reads_a_reaped_child_as_gone() {
        // Goal: a pid whose process exited and was reaped reads as gone.
        // Method: spawn a child, wait for it, and read its pid.
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        child.wait().unwrap();

        let read = read(Timebase::read().unwrap(), child.id().cast_signed());

        assert_eq!(Unreadable::Gone, read.unwrap().unwrap_err());
    }

    #[test]
    fn reports_an_errno_besides_refused_and_gone_as_an_error() {
        // Goal: an errno other than EPERM and ESRCH is an error rather than a refusal, so a change
        // in macOS shows as one instead of as every process refusing.
        // Method: ask for an info flavor macOS does not have, which it refuses with EINVAL.
        #[repr(C)]
        struct UnknownInfo([u32; 24]);
        impl PidInfo for UnknownInfo {
            const FLAVOR: c_int = 9_999;
        }
        let pid = std::process::id().cast_signed();

        let info = unsafe { pid_info::<UnknownInfo>(pid) };

        assert_eq!(
            Some(EINVAL),
            info.err().and_then(|error| error.raw_os_error())
        );
    }

    #[test]
    fn refuses_info_shorter_than_asked_for() {
        // Goal: info shorter than its type is an error rather than a reading, since the rest of
        // the type would hold no bytes the kernel wrote, and no errno says why.
        // Method: read a call that wrote 40 of the 96 bytes of a task info and set no errno.
        let written = pid_info_written::<ProcTaskinfo>(40, io::Error::from_raw_os_error(0));

        assert_eq!(io::ErrorKind::InvalidData, written.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_usage_read_that_returned_neither_success_nor_failure() {
        // Goal: proc_pid_rusage returns 0 or -1, so any other value is an error rather than a
        // reading taken from whatever errno an earlier call left, such as ESRCH read as gone.
        // Method: read a call that returned 1 with ESRCH left in errno.
        let calls = crate::allocator_count::allocator_calls_in(|| {
            let returned = read_usage_returned(1, io::Error::from_raw_os_error(ESRCH));
            assert_eq!(io::ErrorKind::InvalidData, returned.unwrap_err().kind());
        });
        assert_eq!(calls, 0);
    }

    #[test]
    fn reports_a_usage_read_failing_with_another_errno() {
        // Goal: a usage read that fails with an errno other than EPERM and ESRCH is that error,
        // rather than a refusal.
        // Method: read a call that returned -1 with EINVAL in errno, which proc_pid_rusage sets
        // for a flavor it does not have.
        let returned = read_usage_returned(-1, io::Error::from_raw_os_error(EINVAL));

        assert_eq!(Some(EINVAL), returned.unwrap_err().raw_os_error());
    }

    #[test]
    fn finds_a_pid_held_where_the_signal_check_succeeds() {
        // Goal: a pid kill with signal 0 may signal is held by a process.
        // Method: read a check that returned 0.
        assert!(pid_held_of(0, io::Error::from_raw_os_error(0)).unwrap());
    }

    #[test]
    fn finds_a_pid_another_user_s_process_holds_held() {
        // Goal: a pid whose process refuses this user's signal is held, so a walk counts a
        // root-owned process as one and does not stop at it as at an empty pid.
        // Method: read a check that failed with EPERM, then ask about launchd, which is root's.
        let refused = pid_held_of(-1, io::Error::from_raw_os_error(EPERM));

        assert!(refused.unwrap());
        assert!(pid_held(1).unwrap());
    }

    #[test]
    fn finds_a_pid_no_process_holds_empty() {
        // Goal: a pid kill reports no process for is empty.
        // Method: read a check that failed with ESRCH.
        assert!(!pid_held_of(-1, io::Error::from_raw_os_error(ESRCH)).unwrap());
    }

    #[test]
    fn refuses_a_signal_check_that_returned_neither_success_nor_failure() {
        // Goal: kill returns 0 or -1, so any other value is an error rather than a reading taken
        // from whatever errno an earlier call left.
        // Method: read a check that returned 5 with ESRCH left in errno.
        let returned = pid_held_of(5, io::Error::from_raw_os_error(ESRCH));

        assert_eq!(io::ErrorKind::InvalidData, returned.unwrap_err().kind());
    }

    #[test]
    fn finds_this_process_alive() {
        // Goal: a running process is alive.
        // Method: ask about this process.
        assert!(is_alive(std::process::id().cast_signed()).unwrap());
    }

    #[test]
    fn finds_a_process_it_cannot_read_alive() {
        // Goal: a process whose task this user may not read is still found alive.
        // Method: ask about launchd, whose task info a user without root is refused, though not
        // the short BSD info that is_alive reads.
        assert!(is_alive(1).unwrap());
    }

    #[test]
    fn finds_a_process_that_refuses_to_be_read_alive() {
        // Goal: a process that refuses to be read is alive, since macOS reports a pid no process
        // has as gone, never as refused.
        // Method: take a refused read, since no process this user can name refuses the short BSD
        // info that is_alive reads.
        assert!(is_alive_of(&Err::<(), _>(Unreadable::Refused)));
    }

    #[test]
    fn finds_an_exited_child_not_yet_reaped_not_alive() {
        // Goal: a process that has exited is not alive, even while its parent has yet to reap it.
        // Method: ask about a child that has exited, which waitid with WNOWAIT leaves unreaped.
        let mut child = child_that_has_exited();

        let alive = is_alive(child.id().cast_signed()).unwrap();
        child.wait().unwrap();

        assert!(!alive);
    }

    /// The tests whose subject is the energy this Mac counts, which only an Apple silicon Mac
    /// runs. CI's virtual Mac counts none, so its check skips this module.
    mod this_mac {
        use super::*;

        #[test]
        fn reads_this_process_spending_energy_while_it_runs() {
            // Goal: a process's energy grows while it runs.
            // Method: read this process's usage before and after spinning 50 ms.
            let pid = std::process::id().cast_signed();
            let before = read_usage(Timebase::read().unwrap(), pid).unwrap().unwrap();

            spin_on_this_thread_for(Duration::from_millis(50));

            let after = read_usage(Timebase::read().unwrap(), pid).unwrap().unwrap();
            assert!(
                after.energy_nj > before.energy_nj,
                "{} nJ then {} nJ",
                before.energy_nj,
                after.energy_nj
            );
        }
    }
}
