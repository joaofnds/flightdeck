//! Sample the private desktop's process tree. Each sweep sums current footprints, never
//! lifetime peaks. A sweep can straddle a change or miss a short-lived helper entirely.
use std::io;
use std::mem::MaybeUninit;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[cfg(test)]
#[path = "memory/tests.rs"]
mod tests;

const PERIOD: Duration = Duration::from_millis(50);
const PERIODS_MAX: u32 = 30 * 60 * 20;
const PROCESSES_MAX: usize = 32;
const _: () = assert!(size_of::<libc::rusage_info_v4>() == 296);

/// The caller keeps its child unreaped through finish, so the PID cannot be reused.
pub(super) fn watch(pid: u32) -> io::Result<Meter> {
    let root = process_id(pid)?;
    let (stop, receiver) = mpsc::sync_channel(0);
    let mut report = Report::default();
    report.sample(root)?;
    let worker = thread::Builder::new().spawn(move || {
        let start = Instant::now();
        for index in 1..=PERIODS_MAX {
            let due = start + PERIOD * index;
            let Some(delay) = due.checked_duration_since(Instant::now()) else {
                report.skipped += 1;
                continue;
            };
            let finished = match receiver.recv_timeout(delay) {
                Err(RecvTimeoutError::Disconnected) => true,
                Err(RecvTimeoutError::Timeout) => false,
                Ok(()) => unreachable!("only closing the channel stops the meter"),
            };
            report.sample(root)?;
            if finished {
                let mut summary = report.summary();
                summary["desktop_last"] = desktop(pid)?;
                return Ok(summary);
            }
        }
        Err(io::Error::other(
            "R7 memory measurement exceeded 30 minutes",
        ))
    })?;
    Ok(Meter {
        stop: Some(stop),
        worker: Some(worker),
    })
}

pub(super) struct Meter {
    stop: Option<mpsc::SyncSender<()>>,
    worker: Option<thread::JoinHandle<io::Result<Value>>>,
}

impl Meter {
    pub(super) fn finish(mut self) -> io::Result<Value> {
        self.join()
    }

    fn join(&mut self) -> io::Result<Value> {
        self.stop.take();
        let Some(worker) = self.worker.take() else {
            unreachable!("only finish or drop joins the meter");
        };
        worker
            .join()
            .map_err(|_| io::Error::other("R7 memory worker panicked"))?
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        if self.worker.is_some() {
            if let Err(error) = self.join() {
                eprintln!("R7 memory measurement stopped with {error}");
            }
        }
    }
}

/// Cumulative desktop counters for comparing two boundaries of the same interval.
pub(super) fn desktop(pid: u32) -> io::Result<Value> {
    let timebase = collector::clock::Timebase::read()?;
    let usage = collector::processes::read_usage(timebase, process_id(pid)?)?
        .map_err(|reason| io::Error::other(format!("desktop counters unavailable ({reason:?})")))?;
    Ok(json!({
        "awake_ns_at_start": usage.awake_ns_at_start,
        "cpu_ns": usage.user_ns.strict_add(usage.system_ns),
        "energy_nj": usage.energy_nj,
        "idle_wakeups": usage.idle_wakeups,
        "interrupt_wakeups": usage.interrupt_wakeups,
        "footprint_bytes": usage.footprint_bytes,
        "disk_read_bytes": usage.disk_read_bytes,
        "disk_written_bytes": usage.disk_written_bytes,
    }))
}

fn process_id(pid: u32) -> io::Result<i32> {
    match i32::try_from(pid) {
        Ok(value @ 1..=collector::processes::PID_MAX) => Ok(value),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}

#[derive(Default)]
struct Report {
    desktop: u64,
    collector: Option<u64>,
    builder: Option<u64>,
    combined: u64,
    collectors_max: u32,
    nested_collector_samples: u32,
    processes_max: usize,
    samples: u32,
    skipped: u32,
    failures: u32,
    /// The samples that held a `top` without its footprint, which macOS gives root alone.
    unmeasured_top_samples: u32,
    exited: bool,
}

impl Report {
    fn sample(&mut self, root: i32) -> io::Result<()> {
        self.samples += 1;
        let desktop = usage(root)?;
        self.desktop = self.desktop.max(peak(&desktop));
        self.exited = desktop.ri_proc_exit_abstime != 0;
        let mut current = desktop.ri_phys_footprint;
        let mut collectors = 0;
        let mut processes = 1;
        let mut tree = [0; PROCESSES_MAX];
        tree[0] = root;
        for index in 0..PROCESSES_MAX {
            if self.exited || index >= processes {
                break;
            }
            let parent = tree[index];
            let mut children = [0; PROCESSES_MAX];
            let Some(list) = list_children(parent, &mut children) else {
                self.failures += 1;
                continue;
            };
            for &pid in list {
                if tree[..processes].contains(&pid) || processes == PROCESSES_MAX {
                    self.failures += 1;
                    continue;
                }
                let Ok((name, record)) = child(pid, parent) else {
                    self.failures += 1;
                    continue;
                };
                tree[processes] = pid;
                processes += 1;
                let Some(record) = record else {
                    self.unmeasured(&name);
                    continue;
                };
                current = current.strict_add(record.ri_phys_footprint);
                if self.helper(&name, parent == root, peak(&record)) {
                    collectors += 1;
                }
            }
        }
        self.processes_max = self.processes_max.max(processes);
        self.collectors_max = self.collectors_max.max(collectors);
        self.combined = self.combined.max(current);
        Ok(())
    }

    /// Counts a helper macOS gives only root the footprint of. The recorder keeps one `top`,
    /// which always runs as root, so any other is a part of the tree the sample missed.
    fn unmeasured(&mut self, name: &[u8]) {
        if name_text(name) == b"top" {
            self.unmeasured_top_samples += 1;
        } else {
            self.failures += 1;
        }
    }

    /// Return whether this helper counts toward the desktop's recorder count.
    fn helper(&mut self, name: &[u8], direct: bool, bytes: u64) -> bool {
        match name_text(name) {
            b"collector" if !direct => {
                self.nested_collector_samples += 1;
                false
            }
            b"collector" => {
                self.collector = self.collector.max(Some(bytes));
                true
            }
            b"recording_build" => {
                self.builder = self.builder.max(Some(bytes));
                false
            }
            _ => false,
        }
    }

    fn summary(&self) -> Value {
        json!({
            "desktop_peak_bytes": self.desktop,
            "desktop_exit_observed": self.exited,
            "combined_sampled_peak_bytes": self.combined,
            "collector_peak_bytes": self.collector,
            "builder_peak_bytes": self.builder,
            "collectors_max": self.collectors_max,
            "nested_collector_samples": self.nested_collector_samples,
            "processes_max": self.processes_max,
            "samples": self.samples,
            "sample_failures": self.failures,
            "skipped_samples": self.skipped,
            "unmeasured_top_samples": self.unmeasured_top_samples,
            "period_ms": PERIOD.as_millis(),
            "coverage": "sampled only, short helpers and between-sample peaks may be missed"
        })
    }
}

/// The part of a kernel's process name before its padding.
fn name_text(name: &[u8]) -> &[u8] {
    name.split(|byte| *byte == 0).next().unwrap_or_default()
}

/// The lifetime maximum can lag the current charge.
fn peak(record: &libc::rusage_info_v4) -> u64 {
    record
        .ri_phys_footprint
        .max(record.ri_lifetime_max_phys_footprint)
}

fn usage(pid: i32) -> io::Result<libc::rusage_info_v4> {
    let mut record = MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: libproc writes the v4 record into the argument on success.
    let result =
        unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, record.as_mut_ptr().cast()) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: libproc filled the whole record.
    Ok(unsafe { record.assume_init() })
}

fn list_children(parent: i32, children: &mut [i32; PROCESSES_MAX]) -> Option<&[i32]> {
    let size = i32::try_from(size_of_val(children)).ok()?;
    // SAFETY: the writable buffer has size bytes. proc_listchildpids returns a PID count.
    let count = unsafe { libc::proc_listchildpids(parent, children.as_mut_ptr().cast(), size) };
    let count = usize::try_from(count).ok()?;
    (count < PROCESSES_MAX).then(|| &children[..count])
}

/// The name of child `pid` of `parent` and its usage, none where macOS gives that to root alone.
fn child(
    pid: i32,
    parent: i32,
) -> io::Result<([u8; libc::MAXCOMLEN], Option<libc::rusage_info_v4>)> {
    let record = match usage(pid) {
        Ok(record) => Some(record),
        Err(error) if error.raw_os_error() == Some(libc::EPERM) => None,
        Err(error) => return Err(error),
    };
    let mut info = MaybeUninit::<libc::proc_bsdshortinfo>::zeroed();
    let size = i32::try_from(size_of_val(&info)).map_err(io::Error::other)?;
    // SAFETY: the flavor and buffer size correspond to proc_bsdshortinfo.
    let count = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDT_SHORTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if count != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // SAFETY: the kernel returned the exact requested size.
    let info = unsafe { info.assume_init() };
    if process_id(info.pbsi_ppid)? != parent || process_id(info.pbsi_pid)? != pid {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((info.pbsi_comm.map(i8::cast_unsigned), record))
}
