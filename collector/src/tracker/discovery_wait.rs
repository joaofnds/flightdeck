use std::io::{self, PipeReader};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

use super::{
    EV_ADD, EV_ERROR, INTERRUPTS_PER_WAIT_MAX, Kevent, Timespec, errno_of, event_queue, kevent,
    take_events,
};

// <sys/event.h> of the macOS SDK.
const EVFILT_READ: i16 = -1;
const EV_EOF: u16 = 0x8000;

/// Watch the tracker queue without draining it. Only the tracker under its lock
/// can consume process notices. The follower keeps the tracker alive until join.
pub(crate) struct DiscoveryWait {
    queue: OwnedFd,
    processes: RawFd,
    stop: PipeReader,
}

impl DiscoveryWait {
    pub(crate) fn new(processes: &OwnedFd, stop: PipeReader) -> io::Result<Self> {
        let queue = event_queue()?;
        let processes = processes.as_raw_fd();
        // Level readiness keeps a partially drained batch visible on the next wait.
        let changes = [processes, stop.as_raw_fd()].map(|descriptor| {
            let ident = crate::usize_from_u32(descriptor.cast_unsigned());
            Kevent::new(ident, EVFILT_READ, EV_ADD, 0, 0)
        });
        // SAFETY: two initialized changes, no output buffer and no timeout.
        // With no event slots, kevent applies changes without waiting for a notice.
        let result = unsafe {
            kevent(
                queue.as_raw_fd(),
                changes.as_ptr(),
                2,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            queue,
            processes,
            stop,
        })
    }

    /// False means the stop writer closed, even if a process batch is ready too.
    pub(crate) fn ready(&self, limit: Option<&Timespec>) -> io::Result<bool> {
        let mut events = [Kevent::new(0, 0, 0, 0, 0); 2];
        for _attempt in 0..INTERRUPTS_PER_WAIT_MAX {
            let count = match take_events(self.queue.as_raw_fd(), &[], &mut events, limit) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if count == 0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            return self.ready_events(&events[..count]);
        }
        Err(io::Error::other("signals repeatedly interrupted discovery"))
    }

    fn ready_events(&self, events: &[Kevent]) -> io::Result<bool> {
        // Inspect both entries. The kernel can return the process queue first.
        let mut running = true;
        for event in events {
            if event.flags & EV_ERROR != 0 {
                return Err(io::Error::from_raw_os_error(errno_of(event.data)?));
            }
            let descriptor =
                RawFd::try_from(event.ident).map_err(|_| io::ErrorKind::InvalidData)?;
            match (event.filter, descriptor, event.flags & EV_EOF != 0) {
                (EVFILT_READ, pipe, true) if pipe == self.stop.as_raw_fd() => running = false,
                (EVFILT_READ, queue, false) if queue == self.processes => {}
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        Ok(running)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::EV_ONESHOT;
    use std::io::Write;

    const NOW: Timespec = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };

    // Each readable pipe supplies one independent notice on the inner queue.
    fn watch_pipe(queue: &OwnedFd) -> (PipeReader, io::PipeWriter) {
        let (reader, writer) = io::pipe().unwrap();
        let descriptor = usize::try_from(reader.as_raw_fd()).unwrap();
        let change = Kevent::new(descriptor, EVFILT_READ, EV_ADD | EV_ONESHOT, 0, 0);
        let count = take_events(queue.as_raw_fd(), &[change], &mut [change], Some(&NOW)).unwrap();
        assert_eq!(count, 0);
        (reader, writer)
    }

    fn take_one(queue: &OwnedFd) -> usize {
        let mut notice = [Kevent::new(0, 0, 0, 0, 0)];
        let count = take_events(queue.as_raw_fd(), &[], &mut notice, Some(&NOW)).unwrap();
        assert_eq!(count, 1);
        notice[0].ident
    }

    #[test]
    fn a_partial_drain_stays_ready_and_a_full_drain_waits_for_new_activity() {
        // Leave one notice for a second batch, then check for stale readiness
        // before sending a fresh notice through the same registration.
        let queue = event_queue().unwrap();
        let (stop, running) = io::pipe().unwrap();
        let wait = DiscoveryWait::new(&queue, stop).unwrap();
        let (_first, mut send_first) = watch_pipe(&queue);
        let (_second, mut send_second) = watch_pipe(&queue);
        send_first.write_all(b"a").unwrap();
        send_second.write_all(b"b").unwrap();

        assert!(wait.ready(Some(&NOW)).unwrap());
        let taken = take_one(&queue);
        assert!(wait.ready(Some(&NOW)).unwrap());
        assert_ne!(taken, take_one(&queue));
        assert_eq!(
            wait.ready(Some(&NOW)).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );

        let (third, mut send_third) = watch_pipe(&queue);
        send_third.write_all(b"c").unwrap();
        assert!(wait.ready(Some(&NOW)).unwrap());
        assert_eq!(
            take_one(&queue),
            usize::try_from(third.as_raw_fd()).unwrap()
        );

        drop(running);
        assert!(!wait.ready(Some(&NOW)).unwrap());
    }

    #[test]
    fn stopping_leaves_a_pending_batch_on_the_tracker_queue() {
        // Close the stop writer with a notice already waiting. Check both the
        // decision to stop and the notice left available to the sampler.
        let queue = event_queue().unwrap();
        let (stop, running) = io::pipe().unwrap();
        let wait = DiscoveryWait::new(&queue, stop).unwrap();
        let (reader, mut writer) = watch_pipe(&queue);
        writer.write_all(b"a").unwrap();
        assert!(wait.ready(Some(&NOW)).unwrap());

        drop(running);

        assert!(!wait.ready(Some(&NOW)).unwrap());
        drop(wait);
        assert_eq!(
            take_one(&queue),
            usize::try_from(reader.as_raw_fd()).unwrap()
        );
    }

    #[test]
    fn a_failed_wait_is_neither_a_process_notice_nor_a_stop() {
        // Feed an error receipt and an unexpected pipe write to the same decoder.
        let queue = event_queue().unwrap();
        let (stop, mut running) = io::pipe().unwrap();
        let wait = DiscoveryWait::new(&queue, stop).unwrap();
        let error = Kevent::new(0, EVFILT_READ, EV_ERROR, 0, 9);

        assert_eq!(
            wait.ready_events(&[error]).unwrap_err().raw_os_error(),
            Some(9)
        );
        running.write_all(b"a").unwrap();
        assert_eq!(
            wait.ready(Some(&NOW)).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
