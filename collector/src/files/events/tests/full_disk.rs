use super::*;
use recording_files::full_disk::{Disk, fill, free};
use std::path::PathBuf;

/// An ordinary recording on a disk of its own, with the writer of its event journal.
struct Recorder {
    writer: Writer,
    capture: stream::Capture,
    sent: usize,
    recording: Arc<Recording>,
    filler: PathBuf,
    // The disk detaches last, once nothing holds a file on it.
    _disk: Disk,
}

impl Recorder {
    fn start(label: &str) -> Self {
        let disk = Disk::attached(label, 8).unwrap();
        let recording = Arc::new(Recording::open(&disk.mount().join("recording")).unwrap());
        File::create(recording.path().join("open/sample")).unwrap();
        let (capture, blocks) = stream::channel(4).unwrap();
        let mut facts = [0; 64];
        let writer = Writer::spawn(
            &recording,
            &appender_start(&mut facts),
            12_000,
            |_: u32| -> model::programs::Program<'static> { panic!("unexpected name") },
            blocks,
            Some(Shared::new()),
        )
        .unwrap();
        Self {
            writer,
            capture,
            sent: 0,
            recording,
            filler: disk.mount().join("filler"),
            _disk: disk,
        }
    }

    /// Sends `blocks` whole blocks of events, each taken before the next begins.
    fn send(&mut self, blocks: usize) {
        for _ in 0..blocks {
            for _ in 0..BLOCK_EVENTS {
                self.sent += 1;
                send_exec(&mut self.capture, self.sent);
            }
            wait_for_return(&self.capture);
        }
    }

    /// Ends tick 1, whose sample had no room either.
    fn end_paused(&mut self) -> io::Result<()> {
        self.end(1, None)
    }

    /// Ends `tick`, whose sample was saved in the part of the same number.
    fn end_saved(&mut self, tick: u64) -> io::Result<()> {
        let sample = File::open(self.recording.path().join("open/sample")).unwrap();
        self.end(tick, Some(sample))
    }

    fn end(&mut self, tick: u64, sample: Option<File>) -> io::Result<()> {
        let interval = self.capture.cut()?;
        let swept = [(i32::MAX, interval.through)];
        let mut sweep = self.writer.pool.capture(&[], &[], &[], &swept, &interval)?;
        let part = u32::try_from(tick).unwrap();
        sweep.boundary = Some(boundary(position(tick, part), interval, sample));
        self.sent = 0;
        self.writer.send(sweep)?;
        wait_for_tick(&self.writer, tick)
    }

    /// Checks that `tick` saved its `blocks` whole blocks, which followed `before` others.
    fn check(&self, tick: u64, before: usize, blocks: usize) {
        let part = u32::try_from(tick).unwrap();
        let (before, count) = (before * BLOCK_EVENTS, blocks * BLOCK_EVENTS);
        let group = self
            .events()
            .join(open_name(0, [3; 16], part).as_str())
            .join(format!("{tick}.{before}.{count}"));
        check_pages(&group, tick, part, count, before);
    }

    /// What the event journal holds, a group under way included.
    fn groups(&self) -> usize {
        std::fs::read_dir(self.events()).unwrap().count()
    }

    fn events(&self) -> PathBuf {
        self.recording.path().join("events")
    }
}

#[test]
fn a_paused_tick_passes_the_events_a_full_disk_refuses() {
    // Goal: a burst while the disk is full never ends the recording, which waits for room.
    // Method: fill the disk for a tick's second and third blocks, free it before the tick ends,
    // so its pages would fit, and read back the next tick, two of whose blocks wait on the disk.
    let mut recorder = Recorder::start("events-paused");
    fill(&recorder.filler).unwrap();
    recorder.send(3);
    free(&recorder.filler).unwrap();
    recorder.end_paused().unwrap();
    let groups = recorder.groups();
    recorder.send(3);

    recorder.end_saved(2).unwrap();

    assert_eq!(groups, 0);
    recorder.check(2, 3, 3);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_saved_tick_loses_its_own_journal_alone_to_a_full_disk() {
    // Goal: a tick whose pages do not fit leaves none behind, and the next tick saves its own.
    // Method: end a tick with its sample on a full disk, look for what it left, then free the
    // disk and read back the next tick.
    let mut recorder = Recorder::start("events-saved");
    recorder.send(1);
    fill(&recorder.filler).unwrap();

    recorder.end_saved(1).unwrap();

    assert_eq!(recorder.groups(), 0);
    free(&recorder.filler).unwrap();
    recorder.send(1);
    recorder.end_saved(2).unwrap();
    recorder.check(2, 1, 1);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_saved_tick_whose_burst_had_no_room_to_wait_keeps_no_part_of_its_journal() {
    // Goal: a journal never shows a tick with a block of its events missing.
    // Method: refuse the second of three blocks, free the disk before the tick ends, so the
    // pages themselves would fit, and look for a group.
    let mut recorder = Recorder::start("events-hole");
    fill(&recorder.filler).unwrap();
    recorder.send(2);
    free(&recorder.filler).unwrap();
    recorder.send(1);

    recorder.end_saved(1).unwrap();

    assert_eq!(recorder.groups(), 0);
    recorder.writer.finish().unwrap();
}

#[test]
fn a_journal_refused_for_another_reason_ends_the_writer() {
    // Goal: a full disk alone is survived, since any other refusal means the journal's folder is
    // not what the writer left there.
    // Method: put a folder under the name the tick's group needs first.
    let mut recorder = Recorder::start("events-refused");
    std::fs::create_dir(recorder.events().join("pending")).unwrap();
    recorder.send(1);

    recorder.end_saved(1).unwrap_err();

    let ended = recorder.writer.finish().unwrap_err();
    assert_eq!(ended.kind(), io::ErrorKind::AlreadyExists);
}

#[test]
fn a_paused_tick_writes_no_journal_though_its_pages_would_fit() {
    // Goal: a tick with no sample leaves no pages, which would belong to nothing.
    // Method: end a tick whose sample was not saved on a disk with room, and look for a group.
    let mut recorder = Recorder::start("events-unsaved");
    recorder.send(1);

    recorder.end_paused().unwrap();

    assert_eq!(recorder.groups(), 0);
    recorder.writer.finish().unwrap();
}
