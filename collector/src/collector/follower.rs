//! A fork notice names the parent. Waiting for the next sensor read or write to finish
//! before looking for the child can lose its whole lifetime. Wait directly on the
//! process queue and finish the batch before handing the queue to the sampler.
use std::io::{self, PipeWriter};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use recording_files::open_file::Programs;

use crate::cost::{Meter, RowClock, Source};
use crate::files::FilesDictionary;
use crate::identity::{IdentityAvailability, ProgramBytes, ProgramReference};
use crate::programs::ProgramDictionary;
use crate::programs::sweep::Sweep;
use crate::tracker::{DiscoveryBatch, DiscoveryNext, DiscoveryWait, Tracker};

pub(super) struct Follower {
    /// Time acquisition spent taking the tracker during the sweep, drain and coalition reads.
    pub(super) wait: u64,
    shared: Arc<Mutex<Tracking>>,
    worker: Option<Worker>,
}

struct Worker {
    running: PipeWriter,
    wait: Arc<DiscoveryWait>,
    thread: JoinHandle<()>,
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
        let registration = if dictionary.is_some() {
            let (stop, running) = io::pipe()?;
            Some((DiscoveryWait::new(tracker.queue(), stop)?, running))
        } else {
            None
        };
        let shared = Arc::new(Mutex::new(Tracking {
            tracker,
            capture: Sweep::new(1),
            dictionary,
            meter: Meter::default(),
            failure: None,
        }));
        let worker = if let Some((wait, running)) = registration {
            let following = Arc::clone(&shared);
            let wait = Arc::new(wait);
            let registration = Arc::clone(&wait);
            let thread = thread::Builder::new()
                .name("process discovery".to_owned())
                .stack_size(256 * 1024)
                .spawn(move || follow(&following, &registration))?;
            Some(Worker {
                running,
                wait,
                thread,
            })
        } else {
            None
        };
        Ok(Self {
            shared,
            worker,
            wait: 0,
        })
    }

    pub(super) fn acquire(&self) -> io::Result<MutexGuard<'_, Tracking>> {
        Self::acquire_from(&self.shared)
    }

    pub(super) fn acquire_timed(&mut self) -> io::Result<MutexGuard<'_, Tracking>> {
        let start = crate::clock::now();
        let tracking = Self::acquire_from(&self.shared)?;
        self.wait += crate::clock::now() - start;

        Ok(tracking)
    }

    /// Keep the queue through the whole sweep. Dictionary access and the
    /// journal need only the tracker and can proceed during a blocking wait.
    pub(super) fn acquire_for_poll(
        &mut self,
    ) -> io::Result<(Option<MutexGuard<'_, ()>>, MutexGuard<'_, Tracking>)> {
        let start = crate::clock::now();
        let consumer = self
            .worker
            .as_ref()
            .map(|worker| worker.wait.sample(&worker.running))
            .transpose()?;
        let tracking = Self::acquire_from(&self.shared)?;
        self.wait += crate::clock::now() - start;
        Ok((consumer, tracking))
    }

    fn acquire_from(shared: &Mutex<Tracking>) -> io::Result<MutexGuard<'_, Tracking>> {
        let mut tracking = shared.lock().map_err(|_| io::ErrorKind::Other)?;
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
        if let Some(Worker {
            running,
            wait,
            thread,
        }) = self.worker.take()
        {
            drop(running);
            drop(wait);
            thread
                .join()
                .map_err(|_| io::Error::other("process discovery panicked"))?;
            drop(self.acquire()?);
        }
        Ok(())
    }
}

impl Follower {
    pub(super) fn shared_programs(&self) -> impl Programs + Send + 'static + use<> {
        SharedPrograms(Arc::clone(&self.shared))
    }
}

struct SharedPrograms(Arc<Mutex<Tracking>>);

// A child can live and die during a coalition leader's path lookup. Only the
// verified name needs the dictionary shared with discovery.
impl ProgramDictionary for Follower {
    fn intern_program(
        &mut self,
        bytes: &ProgramBytes,
        program: &mut Option<ProgramReference>,
    ) -> Result<(), IdentityAvailability> {
        let start = crate::clock::now();
        with_dictionary(&self.shared, |names| {
            self.wait += crate::clock::now() - start;
            names.intern_program(bytes, program)
        })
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

    /// The wait for `batch` counts for the first measure here, which is of the events either way.
    fn accept(&mut self, clock: &mut RowClock, batch: &DiscoveryBatch) -> io::Result<()> {
        let Self {
            tracker,
            capture,
            dictionary,
            meter,
            ..
        } = self;
        meter.in_a_row(clock, |meter| {
            if batch.is_empty() {
                meter.measure(Source::Events, || Ok(()))?;
            } else {
                let Some(dictionary) = dictionary else {
                    unreachable!("only a recording starts a follower");
                };
                tracker.accept_batch(meter, capture, dictionary, batch)?;
            }
            tracker.read_young(meter)
        })
    }
}

fn follow(shared: &Mutex<Tracking>, registration: &DiscoveryWait) {
    let mut batch = DiscoveryBatch::new();
    let mut clock = match RowClock::start() {
        Ok(clock) => clock,
        Err(error) => return follow_failed(shared, error),
    };
    let mut consumer = registration.consume();
    for _batch in 0..u64::MAX {
        let guard = match consumer {
            Ok(guard) => guard,
            Err(error) => return follow_failed(shared, error),
        };
        // The sampler can find a process to read early while it has the queue.
        let limit = match shared.lock() {
            Ok(tracking) => tracking.tracker.wait_limit(),
            Err(_) => return,
        };
        let ready = limit.and_then(|limit| registration.take(&mut batch, limit.as_ref()));
        let Ok(mut tracking) = shared.lock() else {
            return;
        };
        if tracking.tracker.failed() {
            return;
        }
        // Keep ownership even on failure. The sampler must see the error
        // before it can consume anything after this batch.
        let accepted = ready.and_then(|next| {
            tracking.accept(&mut clock, &batch)?;
            Ok(next)
        });
        match accepted {
            Ok(DiscoveryNext::Follow) => consumer = Ok(guard),
            Ok(DiscoveryNext::Sample) => {
                drop(tracking);
                consumer = registration.yield_to_sampler(guard);
            }
            Ok(DiscoveryNext::Stop) => return,
            Err(error) => {
                tracking.failure = Some(error);
                return;
            }
        }
    }
    unreachable!("process discovery passed its batch bound");
}

fn follow_failed(shared: &Mutex<Tracking>, error: io::Error) {
    if let Ok(mut tracking) = shared.lock() {
        tracking.failure = Some(error);
    }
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
mod reaped_tests;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::allocator_count::allocator_calls_in;
    use crate::clock::Timebase;
    use crate::collector::Collector;
    use crate::collector::tests::held_child;
    use crate::tracker::Event;

    #[test]
    fn stopping_keeps_a_child_already_waiting_in_the_same_batch() {
        // Queue the fork and the stop before starting the consumer. No later
        // sweep or poll can supply the start if shutdown discards the batch.
        let (mut collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
        collector.stop_following().unwrap();
        let follower = &collector.follower;
        let (stop, running) = io::pipe().unwrap();
        let wait = DiscoveryWait::new(follower.acquire().unwrap().tracker.queue(), stop).unwrap();
        let mut child = held_child();
        let pid = child.child.id().cast_signed();
        drop(running);

        follow(&follower.shared, &wait);

        let starts = follower
            .acquire()
            .unwrap()
            .tracker
            .observations()
            .iter()
            .filter(
                |item| matches!(item.event, Event::Start { pid: started, .. } if started == pid),
            )
            .count();
        drop(child.child.stdin.take());
        assert!(child.wait(Duration::from_secs(10)).success());
        assert_eq!(starts, 1);
    }

    #[test]
    fn following_a_child_uses_only_the_storage_reserved_at_startup() {
        // Goal: neither waiting for notices nor looking up a child allocates.
        // Method: run the same loop with the recorder's buffers and a thread-local
        // allocator count. Leave thread creation and the child outside the count.
        let (mut collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
        collector.stop_following().unwrap();
        let follower = &collector.follower;
        let calls = thread::scope(|scope| {
            let (stop, running) = io::pipe().unwrap();
            let wait =
                DiscoveryWait::new(follower.acquire().unwrap().tracker.queue(), stop).unwrap();
            let worker =
                scope.spawn(move || allocator_calls_in(|| follow(&follower.shared, &wait)));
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
