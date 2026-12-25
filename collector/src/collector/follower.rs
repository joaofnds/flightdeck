//! A fork notice names the parent. Waiting for the next sensor read or write to finish
//! before looking for the child can lose its whole lifetime. Wait for readiness without
//! taking the notice, then take and handle one batch under the same lock as the sweep.
use std::io::{self, PipeReader, PipeWriter};
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use recording_files::open_file::Programs;

use crate::cost::{Meter, Source};
use crate::files::FilesDictionary;
use crate::identity::{IdentityAvailability, ProgramBytes, ProgramReference};
use crate::programs::ProgramDictionary;
use crate::programs::sweep::Sweep;
use crate::tracker::Tracker;

pub(super) struct Follower {
    shared: Arc<Mutex<Tracking>>,
    worker: Option<(PipeWriter, JoinHandle<()>)>,
}

pub(super) struct Tracking {
    pub tracker: Tracker,
    pub capture: Sweep,
    pub dictionary: Option<FilesDictionary>,
    pub meter: Meter,
    failure: Option<io::Error>,
}

impl Follower {
    pub(super) fn new(tracker: Tracker, dictionary: Option<FilesDictionary>) -> io::Result<Self> {
        let recording = dictionary.is_some();
        let shared = Arc::new(Mutex::new(Tracking {
            tracker,
            capture: Sweep::new(1),
            dictionary,
            meter: Meter::default(),
            failure: None,
        }));
        let worker = if recording {
            let (stop, running) = io::pipe()?;
            let following = Arc::clone(&shared);
            let thread = thread::Builder::new()
                .name("process discovery".to_owned())
                .stack_size(256 * 1024)
                .spawn(move || follow(&following, &stop))?;
            Some((running, thread))
        } else {
            None
        };
        Ok(Self { shared, worker })
    }

    pub(super) fn acquire(&self) -> io::Result<MutexGuard<'_, Tracking>> {
        let mut tracking = self.shared.lock().map_err(|_| io::ErrorKind::Other)?;
        if let Some(error) = tracking.failure.take() {
            return Err(error);
        }
        Ok(tracking)
    }

    /// Only a borrowed dictionary needs synchronous polls between sources. A recording
    /// follows independently, and a numeric tick has no program names to look up.
    pub(super) fn poll_borrowed(
        &self,
        meter: &mut Meter,
        dictionary: Option<&mut (dyn ProgramDictionary + '_)>,
    ) -> io::Result<()> {
        if let Some(dictionary) = dictionary {
            let mut tracking = self.acquire()?;
            let Tracking {
                tracker, capture, ..
            } = &mut *tracking;
            tracker.poll_with_identity(meter, capture, dictionary)?;
        }
        Ok(())
    }

    /// A failed poll ends discovery, but leaves every name from the last drain intact.
    /// Keep its error for acquisition so the drained tick can finish writing first.
    pub(super) fn programs(&self) -> io::Result<&impl Programs> {
        let tracking = self.shared.lock().map_err(|_| io::ErrorKind::Other)?;
        if tracking.dictionary.is_none() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(self)
    }

    /// Closing the writer wakes a quiet follower too. Join without holding the
    /// lock, including on an error before the collector has read its first tick.
    pub(super) fn stop(&mut self) -> io::Result<()> {
        if let Some((running, thread)) = self.worker.take() {
            drop(running);
            thread
                .join()
                .map_err(|_| io::Error::other("process discovery panicked"))?;
            drop(self.acquire()?);
        }
        Ok(())
    }
}

#[cfg(any(test, feature = "incident-probe"))]
impl Follower {
    pub(super) fn shared_programs(&self) -> impl Programs + Send + 'static + use<> {
        SharedPrograms(Arc::clone(&self.shared))
    }
}

#[cfg(any(test, feature = "incident-probe"))]
struct SharedPrograms(Arc<Mutex<Tracking>>);

// A child can live and die during a coalition leader's path lookup. Only the
// verified name needs the dictionary shared with discovery.
impl ProgramDictionary for Follower {
    fn intern_program(
        &mut self,
        bytes: &ProgramBytes,
        program: &mut Option<ProgramReference>,
    ) -> Result<(), IdentityAvailability> {
        with_dictionary(&self.shared, |names| names.intern_program(bytes, program))
    }
}

impl Programs for Follower {
    fn with_program<T>(
        &self,
        entry: u32,
        read: impl FnOnce(model::programs::Program<'_>) -> T,
    ) -> T {
        with_dictionary(&self.shared, |names| read(names.program(entry)))
    }
}

#[cfg(any(test, feature = "incident-probe"))]
impl Programs for SharedPrograms {
    fn with_program<T>(
        &self,
        entry: u32,
        read: impl FnOnce(model::programs::Program<'_>) -> T,
    ) -> T {
        with_dictionary(&self.0, |names| read(names.program(entry)))
    }
}

fn with_dictionary<T>(
    shared: &Mutex<Tracking>,
    use_names: impl FnOnce(&mut FilesDictionary) -> T,
) -> T {
    let Ok(mut tracking) = shared.lock() else {
        unreachable!("process discovery panicked while holding the program dictionary");
    };
    let Some(dictionary) = &mut tracking.dictionary else {
        unreachable!("only a recording accesses its program dictionary");
    };

    use_names(dictionary)
}

impl Drop for Follower {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            crate::diagnostics::error(format_args!(
                "collector: stopping process discovery: {error}"
            ));
        }
    }
}

impl Tracking {
    pub(super) fn charge(&mut self, meter: &mut Meter) -> io::Result<()> {
        meter.absorb(&self.meter)?;
        self.meter = Meter::default();
        Ok(())
    }

    pub(super) fn poll(&mut self) -> io::Result<()> {
        let Some(dictionary) = &mut self.dictionary else {
            unreachable!("only a recording starts a follower");
        };
        self.tracker
            .poll_with_identity(&mut self.meter, &mut self.capture, dictionary)
    }
}

fn follow(shared: &Mutex<Tracking>, stop: &PipeReader) {
    let queue = match shared.lock() {
        Ok(tracking) => tracking.tracker.queue().as_raw_fd(),
        Err(_) => return,
    };
    // Both descriptors live until the join. A main-thread wait can have taken the batch
    // by the time the lock is ours, so always use a nonblocking kevent under the lock.
    for _batch in 0..u64::MAX {
        let mut wait = Meter::default();
        let ready = wait.measure(Source::Events, || follow_ready(queue, stop));
        let Ok(mut tracking) = shared.lock() else {
            return;
        };
        if tracking.tracker.failed() {
            return;
        }
        let result = ready.and_then(|pending| {
            tracking.meter.absorb(&wait)?;
            if pending {
                tracking.poll()?;
            }
            Ok(pending)
        });
        match result {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracking.failure = Some(error);
                return;
            }
        }
    }
    unreachable!("process discovery passed its batch bound");
}

// <sys/poll.h> of the macOS 27 SDK.
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 1;
const POLLHUP: i16 = 0x10;
const _: () = assert!(size_of::<PollFd>() == 8);

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: u32, timeout: i32) -> i32;
}

/// Wait for a process batch, or the end of the run. There is no periodic wake.
fn follow_ready(queue: i32, stop: &PipeReader) -> io::Result<bool> {
    let mut descriptors = [queue, stop.as_raw_fd()].map(|fd| PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    });
    for _attempt in 0..256 {
        // SAFETY: exactly two initialized descriptors remain writable for the call.
        let result = unsafe { poll(descriptors.as_mut_ptr(), 2, -1) };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if descriptors[1].revents & POLLHUP != 0 {
            return Ok(false);
        }
        if descriptors[0].revents == POLLIN && descriptors[1].revents == 0 {
            return Ok(true);
        }
        return Err(io::Error::other(format!(
            "unexpected discovery readiness: queue {}, pipe {}",
            descriptors[0].revents, descriptors[1].revents
        )));
    }
    Err(io::Error::other("signals repeatedly interrupted discovery"))
}

#[cfg(test)]
impl Follower {
    /// A fork can be visible before exec, or even change programs during discovery.
    /// For tests of a particular executable, hold only the lookup until spawn returns.
    pub(super) fn after_exec<T>(&self, spawn: impl FnOnce() -> T) -> T {
        let _tracking = Self::wait_for(&self.shared, None);
        spawn()
    }

    pub(super) fn wait_for_start(&self, pid: i32) {
        drop(Self::wait_for(&self.shared, Some(pid)));
    }

    /// Wait for the lock and, if requested, a start. A writer that kept the lock
    /// across disk I/O would otherwise hang the test inside its write.
    fn wait_for(shared: &Mutex<Tracking>, start: Option<i32>) -> MutexGuard<'_, Tracking> {
        use crate::tracker::Event;
        let has_start = |tracking: &Tracking, pid| {
            tracking.tracker.observations().iter().any(
                |item| matches!(item.event, Event::Start { pid: started, .. } if started == pid),
            )
        };
        for _attempt in 0..1_000 {
            if let Ok(tracking) = shared.try_lock()
                && start.is_none_or(|pid| has_start(&tracking, pid))
            {
                return tracking;
            }
            thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("no access to tracker with required start {start:?}");
    }
}

#[cfg(test)]
mod lookup_tests;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::allocator_count::allocator_calls_in;
    use crate::clock::Timebase;
    use crate::collector::Collector;
    use crate::collector::tests::held_child;

    #[test]
    fn following_a_child_uses_only_the_storage_reserved_at_startup() {
        // Goal: neither waiting for readiness nor looking up a child allocates.
        // Method: run the same loop with the recorder's buffers and a thread-local
        // allocator count. Leave thread creation and the child outside the count.
        let (mut collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
        collector.stop_following().unwrap();
        let follower = &collector.follower;
        let calls = thread::scope(|scope| {
            let (stop, running) = io::pipe().unwrap();
            let worker =
                scope.spawn(move || allocator_calls_in(|| follow(&follower.shared, &stop)));
            let mut child = held_child();
            follower.wait_for_start(child.child.id().cast_signed());
            drop(child.child.stdin.take());
            assert!(child.wait(Duration::from_secs(10)).success());
            drop(running);
            worker.join().unwrap()
        });

        drop(follower.acquire().unwrap());
        assert_eq!(calls, 0);
    }
}
