//! The app's own memory footprint, now and at its highest since the app started, as macOS
//! charges it (GLOSSARY Memory footprint), read through the SDK's `rusage_info_v6`.

use std::ffi::{c_int, c_void};
use std::io;
use std::mem::offset_of;

/// The app's memory footprint now and at its highest since it started, in bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Footprint {
    pub(crate) current_bytes: u64,
    pub(crate) lifetime_bytes_max: u64,
}

impl Footprint {
    /// The app's own footprint, or the error of the kernel call that read it.
    pub(crate) fn read() -> io::Result<Self> {
        let mut record = RusageInfoV6::default();
        // SAFETY: `record` is a `rusage_info_v6` the call fills, and lives through the call.
        let status = unsafe {
            proc_pid_rusage(
                getpid(),
                RUSAGE_INFO_V6,
                std::ptr::from_mut(&mut record).cast(),
            )
        };
        if status != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            current_bytes: record.phys_footprint,
            lifetime_bytes_max: record.lifetime_max_phys_footprint,
        })
    }
}

/// The SDK's `rusage_info_v6`, field for field, of which the app reads its footprints.
#[repr(C)]
#[derive(Default)]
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
const _: () = assert!(offset_of!(RusageInfoV6, phys_footprint) == 72);
const _: () = assert!(offset_of!(RusageInfoV6, lifetime_max_phys_footprint) == 240);
const RUSAGE_INFO_V6: c_int = 6;

unsafe extern "C" {
    fn getpid() -> c_int;
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
}

#[cfg(test)]
mod tests {
    use super::Footprint;

    #[test]
    fn the_app_reads_its_own_footprint_and_its_highest() {
        // Goal: the read fills both figures from the kernel's record of this process, rather
        // than leaving the zeros it starts from. The kernel updates the highest only now and
        // then, so the current figure may pass it between updates, and the test compares none.
        // Method: read the running test's own footprint.
        let footprint = Footprint::read().unwrap();

        assert!(footprint.current_bytes > 0);
        assert!(footprint.lifetime_bytes_max > 0);
    }
}
