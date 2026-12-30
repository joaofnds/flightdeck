use std::io::{self, PipeReader, PipeWriter, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::{Mutex, MutexGuard};

use super::{
    EV_ADD, EV_ERROR, EVENTS_PER_WAIT_MAX, INTERRUPTS_PER_WAIT_MAX, Kevent, Timespec, errno_of,
    kevent, take_events,
};

// <sys/event.h> of the macOS SDK.
pub(super) const EVFILT_READ: i16 = -1;
const EV_EOF: u16 = 0x8000;

/// The tracker owns the queue through join. Only the consumer may remove
/// notices, including the time between a blocking wait and taking the tracker.
pub(crate) struct DiscoveryWait {
    queue: RawFd,
    control: usize,
    request: Mutex<PipeReader>,
    consumer: Mutex<()>,
}

pub(crate) struct Batch {
    notices: [Kevent; EVENTS_PER_WAIT_MAX],
    count: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    Follow,
    Sample,
    Stop,
}

impl DiscoveryWait {
    pub(crate) fn new(processes: &OwnedFd, reader: PipeReader) -> io::Result<Self> {
        let queue = processes.as_raw_fd();
        let control = crate::usize_from_u32(reader.as_raw_fd().cast_unsigned());
        // Level readiness survives a poll during a fallback scan. Only the
        // sampler reads the request byte, after the follower yields the queue.
        let change = Kevent::new(control, EVFILT_READ, EV_ADD, 0, 0);
        // SAFETY: one initialized change, no output buffer and no timeout.
        let result = unsafe {
            kevent(
                queue,
                &raw const change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        let wait = Self {
            queue,
            control,
            request: Mutex::new(reader),
            consumer: Mutex::new(()),
        };
        // The first lock on macOS allocates the native mutex.
        drop(wait.consume()?);
        drop(wait.request.lock().map_err(|_| io::ErrorKind::Other)?);
        Ok(wait)
    }

    /// Take the queue before the tracker, so the follower can finish its batch.
    pub(crate) fn sample(&self, mut writer: &PipeWriter) -> io::Result<MutexGuard<'_, ()>> {
        let mut reader = self.request.lock().map_err(|_| io::ErrorKind::Other)?;
        sample_byte(|| writer.write(&[1]))?;
        let consumer = self.consume()?;
        let mut byte = [0];
        sample_byte(|| reader.read(&mut byte))?;
        assert_eq!(byte, [1]);
        Ok(consumer)
    }

    pub(crate) fn consume(&self) -> io::Result<MutexGuard<'_, ()>> {
        self.consumer
            .lock()
            .map_err(|_| io::ErrorKind::Other.into())
    }

    /// Release the queue before waiting for the sampler to take it. Even an
    /// immediately scheduled follower cannot retake it ahead of the sampler.
    pub(crate) fn yield_to_sampler(
        &self,
        consumer: MutexGuard<'_, ()>,
    ) -> io::Result<MutexGuard<'_, ()>> {
        drop(consumer);
        drop(self.request.lock().map_err(|_| io::ErrorKind::Other)?);
        self.consume()
    }

    /// Waits for notices up to `limit`, whose end leaves the batch empty.
    pub(crate) fn take(&self, batch: &mut Batch, limit: Option<&Timespec>) -> io::Result<Next> {
        for _attempt in 0..INTERRUPTS_PER_WAIT_MAX {
            let count = match take_events(self.queue, &[], &mut batch.notices, limit) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if count == 0 && limit.is_none() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            batch.count = count;
            return batch.control(self.control);
        }
        Err(io::Error::other("signals repeatedly interrupted discovery"))
    }
}

fn sample_byte(mut transfer: impl FnMut() -> io::Result<usize>) -> io::Result<()> {
    for _attempt in 0..INTERRUPTS_PER_WAIT_MAX {
        match transfer() {
            Ok(1) => return Ok(()),
            Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other(
        "signals repeatedly interrupted the queue handoff",
    ))
}

impl Batch {
    pub(crate) fn new() -> Self {
        Self {
            notices: [Kevent::new(0, 0, 0, 0, 0); EVENTS_PER_WAIT_MAX],
            count: 0,
        }
    }

    // A transfer or shutdown never discards notices in the same return.
    fn control(&mut self, control: usize) -> io::Result<Next> {
        let Some(index) = self.notices[..self.count]
            .iter()
            .position(|event| event.filter == EVFILT_READ && event.ident == control)
        else {
            return Ok(Next::Follow);
        };
        let event = self.notices[index];
        if event.flags & EV_ERROR != 0 {
            return Err(super::wake_failure(io::Error::from_raw_os_error(errno_of(
                event.data,
            )?)));
        }
        self.notices.copy_within(index + 1..self.count, index);
        self.count -= 1;
        if event.flags & EV_EOF != 0 {
            Ok(Next::Stop)
        } else {
            Ok(Next::Sample)
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub(super) fn put(&self, into: &mut [Kevent]) -> usize {
        assert!(self.count > 0);
        into[..self.count].copy_from_slice(&self.notices[..self.count]);
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::{EV_ONESHOT, event_queue};

    const NOW: Timespec = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };

    fn watch_pipe(queue: &OwnedFd) -> (PipeReader, PipeWriter) {
        let (reader, writer) = io::pipe().unwrap();
        let descriptor = usize::try_from(reader.as_raw_fd()).unwrap();
        let change = Kevent::new(descriptor, EVFILT_READ, EV_ADD | EV_ONESHOT, 0, 0);
        let count = take_events(queue.as_raw_fd(), &[change], &mut [change], Some(&NOW)).unwrap();
        assert_eq!(count, 0);
        (reader, writer)
    }

    #[test]
    fn the_wait_itself_takes_the_notice_before_the_sampler_can_poll() {
        // Queue one notice and check both the returned batch and the kernel queue.
        let queue = event_queue().unwrap();
        let (stop, _running) = io::pipe().unwrap();
        let wait = DiscoveryWait::new(&queue, stop).unwrap();
        let (reader, mut writer) = watch_pipe(&queue);
        writer.write_all(b"a").unwrap();
        let mut batch = Batch::new();

        assert_eq!(wait.take(&mut batch, Some(&NOW)).unwrap(), Next::Follow);

        assert_eq!(batch.count, 1);
        assert_eq!(
            batch.notices[0].ident,
            usize::try_from(reader.as_raw_fd()).unwrap()
        );
        assert_eq!(wait.take(&mut batch, Some(&NOW)).unwrap(), Next::Follow);
        assert!(batch.is_empty());
    }

    #[test]
    fn a_full_batch_leaves_the_rest_for_the_next_wait_even_at_shutdown() {
        // Fill a batch, then queue one more notice and close the writer.
        let queue = event_queue().unwrap();
        let (stop, running) = io::pipe().unwrap();
        let mut stopped = stop.try_clone().unwrap();
        let wait = DiscoveryWait::new(&queue, stop).unwrap();
        let mut batch = Batch::new();
        let mut readers: Vec<_> = (0..=EVENTS_PER_WAIT_MAX)
            .map(|_| watch_pipe(&queue))
            .collect();
        for (_, writer) in &mut readers {
            writer.write_all(b"a").unwrap();
        }

        assert_eq!(wait.take(&mut batch, Some(&NOW)).unwrap(), Next::Follow);
        let mut taken: Vec<_> = batch.notices[..batch.count]
            .iter()
            .map(|event| event.ident)
            .collect();
        assert_eq!(taken.len(), EVENTS_PER_WAIT_MAX);
        drop(running);
        // A child another test is starting holds the writer until it runs its program.
        assert_eq!(stopped.read(&mut [0]).unwrap(), 0);
        assert_eq!(wait.take(&mut batch, Some(&NOW)).unwrap(), Next::Stop);
        assert_eq!(batch.count, 1);
        taken.push(batch.notices[0].ident);

        taken.sort_unstable();
        let mut expected: Vec<_> = readers
            .iter()
            .map(|(reader, _)| usize::try_from(reader.as_raw_fd()).unwrap())
            .collect();
        expected.sort_unstable();
        assert_eq!(taken, expected);
    }

    #[test]
    fn a_sampler_request_remains_visible_until_the_queue_changes_hands() {
        // Poll while the follower owns the queue, then yield and check that
        // the sampler cleared the request before returning the queue.
        let mut tracker = crate::tracker::tests::tracker_with_event_capacity(1);
        let (stop, running) = io::pipe().unwrap();
        let wait = DiscoveryWait::new(tracker.queue(), stop).unwrap();
        let mut batch = Batch::new();
        let consumer = wait.consume().unwrap();
        std::thread::scope(|scope| {
            let sampler = scope.spawn(|| drop(wait.sample(&running).unwrap()));
            let limit = Timespec {
                tv_sec: 2,
                tv_nsec: 0,
            };
            assert_eq!(wait.take(&mut batch, Some(&limit)).unwrap(), Next::Sample);
            assert!(batch.is_empty());
            assert_eq!(tracker.poll_from(1).unwrap(), 0);
            assert_eq!(wait.take(&mut batch, Some(&NOW)).unwrap(), Next::Sample);
            let _again = wait.yield_to_sampler(consumer).unwrap();
            sampler.join().unwrap();
        });

        assert_eq!(wait.take(&mut batch, Some(&NOW)).unwrap(), Next::Follow);
        assert!(batch.is_empty());
    }

    #[test]
    fn repeated_signals_end_a_handoff_with_a_failure() {
        // Interrupt every attempt and distinguish exhaustion from a resumable signal.
        let mut attempts = 0;

        let result = sample_byte(|| {
            attempts += 1;
            Err(io::ErrorKind::Interrupted.into())
        });

        assert_eq!(attempts, INTERRUPTS_PER_WAIT_MAX);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Other);
    }

    #[test]
    fn a_failed_control_notice_is_neither_a_transfer_nor_a_stop() {
        // Feed an error receipt alongside a regular notice.
        let mut batch = Batch::new();
        batch.notices[1] = Kevent::new(1, EVFILT_READ, EV_ERROR, 0, 9);
        batch.count = 2;

        let error = batch.control(1).unwrap_err();
        batch.notices[1].data = isize::try_from(crate::kernel::EINTR).unwrap();
        let interrupted = batch.control(1).unwrap_err();

        assert_eq!(error.raw_os_error(), Some(9));
        assert_eq!(interrupted.kind(), io::ErrorKind::Other);
    }
}
