use super::*;
use crate::tracker::staging::tests::full_width_exit;
use std::path::PathBuf;

/// An ordinary recording with the writer of its event journal.
pub(super) struct Recorder {
    pub(super) writer: Writer,
    capture: stream::Capture,
    sent: usize,
    tick: u64,
    recording: Arc<Recording>,
}

impl Recorder {
    pub(super) fn start(path: &Path) -> Self {
        Self::start_with(path, 12_000)
    }

    /// Starts one on a Mac that runs at most `processes` at once.
    pub(super) fn start_with(path: &Path, processes: usize) -> Self {
        let recording = Arc::new(Recording::open(path).unwrap());
        File::create(recording.path().join("open/sample")).unwrap();
        let (capture, blocks) = stream::channel(4).unwrap();
        let mut facts = [0; 64];
        let writer = Writer::spawn(
            &recording,
            &appender_start(&mut facts),
            processes,
            |_: u32| -> model::programs::Program<'static> { panic!("unexpected name") },
            blocks,
            Some(Shared::new()),
        )
        .unwrap();
        Self {
            writer,
            capture,
            sent: 0,
            tick: 0,
            recording,
        }
    }

    /// Sends `blocks` whole blocks of events, each taken before the next begins.
    pub(super) fn send(&mut self, blocks: usize) {
        for _ in 0..blocks {
            for _ in 0..BLOCK_EVENTS {
                self.sent += 1;
                send_exec(&mut self.capture, self.sent);
            }
            wait_for_return(&self.capture);
        }
    }

    /// Sends `blocks` whole blocks of the longest events, each taken before the next begins.
    pub(super) fn send_longest(&mut self, blocks: usize) {
        let event = full_width_exit();
        for _ in 0..blocks {
            for _ in 0..BLOCK_EVENTS {
                self.capture.observe(&event).unwrap();
            }
            wait_for_return(&self.capture);
        }
    }

    /// Ends the next tick, whose sample was not saved, and waits until it is passed.
    pub(super) fn end_paused(&mut self) -> io::Result<()> {
        self.queue_unsaved()?;
        wait_for_tick(&self.writer, self.tick)
    }

    /// Ends the next tick, whose sample was saved, and the quiet ones over which its burst is
    /// saved. Gives the first of them.
    pub(super) fn end_saved(&mut self) -> io::Result<u64> {
        let tick = self.queue_saved()?;
        for _ in 0..BURST_TICKS {
            self.queue_unsaved()?;
        }
        wait_for_tick(&self.writer, self.tick)?;
        Ok(tick)
    }

    /// Queues the next tick, whose sample was saved in the part of the same number.
    pub(super) fn queue_saved(&mut self) -> io::Result<u64> {
        let sample = File::open(self.recording.path().join("open/sample")).unwrap();
        self.queue(Some(sample))
    }

    /// Queues the next tick, whose sample was not saved.
    pub(super) fn queue_unsaved(&mut self) -> io::Result<u64> {
        self.queue(None)
    }

    fn queue(&mut self, sample: Option<File>) -> io::Result<u64> {
        self.tick += 1;
        self.sent = 0;
        let interval = self.capture.cut()?;
        let swept = [(i32::MAX, interval.through)];
        let pool = &mut self.writer.pool;
        let mut sweep = pool.capture(&[], &[], &[1], &swept, &interval)?;
        let part = u32::try_from(self.tick).unwrap();
        sweep.boundary = Some(boundary(position(self.tick, part), interval, sample));
        self.writer.send(sweep)?;
        Ok(self.tick)
    }

    /// Checks that `tick` saved its `blocks` whole blocks, which followed `before` others.
    pub(super) fn check(&self, tick: u64, before: usize, blocks: usize) {
        let part = u32::try_from(tick).unwrap();
        let (before, count) = (before * BLOCK_EVENTS, blocks * BLOCK_EVENTS);
        let group = self
            .events()
            .join(open_name(0, [3; 16], part).as_str())
            .join(format!("{tick}.{before}.{count}"));
        check_pages(&group, tick, part, count, before);
    }

    /// What the event journal holds, a group under way included.
    pub(super) fn groups(&self) -> usize {
        std::fs::read_dir(self.events()).unwrap().count()
    }

    /// The pages saved of the group under way.
    pub(super) fn staged(&self) -> usize {
        std::fs::read_dir(self.events().join("pending")).map_or(0, Iterator::count)
    }

    /// Waits until `reached` holds for the pages saved of the group under way.
    pub(super) fn wait_for_staged(&self, reached: impl Fn(usize) -> bool) {
        for _ in 0..5000 {
            if reached(self.staged()) {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("{} pages were saved in the end", self.staged());
    }

    pub(super) fn events(&self) -> PathBuf {
        self.recording.path().join("events")
    }
}
