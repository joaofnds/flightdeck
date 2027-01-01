//! Only appended identities cross the socket. The scanner, both writers
//! and their transient compression buffers live outside acquisition.
use super::saves::Saves;
use collector::clock::Timebase;
#[cfg(feature = "incident-probe")]
use collector::descriptors::stream::EXIT_SOCKET;
use collector::descriptors::stream::{Samples, Start};
use collector::descriptors::{PendingScans, Source};
use collector::recording::retention_reading;
use recording_files::directory::Directory;
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::descriptors::{Checked, Store};
use recording_files::names::Name;
use recording_files::retention::{ClockReading, RetentionPeriod};
use recording_files::second::Tick;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
#[cfg(feature = "incident-probe")]
use std::os::unix::net::UnixStream;
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) enum Mode {
    History,
    #[cfg(feature = "incident-probe")]
    Trial,
    #[cfg(feature = "incident-probe")]
    ExitTrial,
}

impl Mode {
    pub(super) fn parse(mode: &str) -> Option<Self> {
        match mode {
            "--process-history-worker" => Some(Self::History),
            #[cfg(feature = "incident-probe")]
            "--descriptor-worker" => Some(Self::Trial),
            #[cfg(feature = "incident-probe")]
            "--history-exit-trial" => Some(Self::ExitTrial),
            _ => None,
        }
    }
}

pub(super) fn run(mode: Mode) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let start = Start::read(&mut input)?;
    let parent = Directory::open(Path::new("."))?;
    let timebase = Timebase::read()?;
    let now = retention_reading(timebase)?;
    if now.boot != start.boot {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut worker = match mode {
        #[cfg(feature = "incident-probe")]
        Mode::Trial => Worker::Trial(trial(&parent, &start, &now)?),
        _ => {
            let mut history = History::new(&parent, &start)?;
            history.refresh(timebase)?;
            Worker::History(history)
        }
    };
    #[cfg(feature = "incident-probe")]
    let exit = if matches!(mode, Mode::ExitTrial) {
        let stream = UnixStream::connect(EXIT_SOCKET)?;
        stream.set_nonblocking(true)?;
        Some(stream)
    } else {
        None
    };
    let result = worker.record(
        &mut input,
        timebase,
        #[cfg(feature = "incident-probe")]
        exit,
    );
    worker.streams().finish(&retention_reading(timebase)?)?;
    result
}

fn verify(directory: &Directory, start: &Start) -> io::Result<()> {
    let metadata = directory.file().metadata()?;
    if metadata.dev() != start.device || metadata.ino() != start.inode {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[cfg(feature = "incident-probe")]
fn trial(parent: &Directory, start: &Start, now: &ClockReading) -> io::Result<Streams> {
    if start.model_holder.is_some() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    verify(parent, start)?;
    let open = |source, grant| {
        Store::resume_trial(parent, source, grant, now).map_err(|_| io::ErrorKind::PermissionDenied)
    };
    match (start.files, start.network) {
        (0, 0) => Err(io::ErrorKind::PermissionDenied.into()),
        (files, 0) => Streams::one(start, open(Source::Files, files)?),
        (0, network) => Streams::one(start, open(Source::Network, network)?),
        (files, network) => Streams::both(
            start,
            open(Source::Files, files)?,
            open(Source::Network, network)?,
        ),
    }
}

enum Worker<'a> {
    #[cfg(feature = "incident-probe")]
    Trial(Streams),
    History(History<'a>),
}

impl Worker<'_> {
    fn streams(&mut self) -> &mut Streams {
        match self {
            #[cfg(feature = "incident-probe")]
            Self::Trial(streams) => streams,
            Self::History(history) => &mut history.streams,
        }
    }

    fn refresh(&mut self, timebase: Timebase) -> io::Result<()> {
        match self {
            #[cfg(feature = "incident-probe")]
            Self::Trial(streams) => {
                streams.maintain();
                Ok(())
            }
            Self::History(history) => history.refresh(timebase),
        }
    }

    fn record(
        &mut self,
        input: &mut impl Read,
        timebase: Timebase,
        #[cfg(feature = "incident-probe")] mut exit: Option<UnixStream>,
    ) -> io::Result<()> {
        let limit = match self {
            #[cfg(feature = "incident-probe")]
            Self::Trial(_) => 600,
            Self::History(_) => u64::MAX,
        };
        let mut samples = Samples::empty();
        io::stdout().write_all(b"R")?;
        io::stdout().flush()?;
        for _ in 0..limit {
            let Some((tick, part)) = samples.read(&mut Waiting {
                input,
                idle: &mut || self.refresh(timebase),
                limit,
            })?
            else {
                return Ok(());
            };
            match self {
                #[cfg(feature = "incident-probe")]
                Self::Trial(_) => {}
                Self::History(history) => {
                    history.verify()?;
                    #[cfg(feature = "incident-probe")]
                    if let Some(holder) = history.start.model_holder {
                        samples.model(holder)?;
                    }
                }
            }
            #[cfg(feature = "incident-probe")]
            if let Some(stream) = &mut exit
                && record_exit(stream, &tick, &samples)?
            {
                exit = None;
            }
            self.streams()
                .scan(&retention_reading(timebase)?, &tick, part, &samples)?;
            // Each scan checks its original grants before touching any descriptors.
            // Start fresh grants between samples so no older tick acquires today's lists.
            match self {
                #[cfg(feature = "incident-probe")]
                Self::Trial(_) => {}
                Self::History(history) => history.refresh(timebase)?,
            }
        }
        Err(io::ErrorKind::InvalidData.into())
    }
}

// One controlled tick only. The desktop returns the child's kernel ID
// after reaping it. Never add a process the ordinary selector omitted.
#[cfg(feature = "incident-probe")]
fn record_exit(stream: &mut UnixStream, tick: &Tick, samples: &Samples) -> io::Result<bool> {
    let mut command = [0];
    match stream.read(&mut command) {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
        Ok(1) if command == *b"?" => {}
        Err(error) => return Err(error),
        Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
    }
    let timeout = Some(std::time::Duration::from_secs(1));
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    stream.write_all(&tick.wall_ns.to_le_bytes())?;
    let mut reaped = [0; 8];
    stream.read_exact(&mut reaped)?;
    if !samples
        .rows()
        .iter()
        .any(|row| row.unique_id == u64::from_le_bytes(reaped))
    {
        return Err(io::Error::other(
            "departed child missing from the scan request",
        ));
    }
    stream.write_all(b"R")?;
    Ok(true)
}

// One scanner serves both writers, including when a second grant is added.
enum Streams {
    Off,
    One(Box<Session<1>>),
    Both(Box<Session<2>>),
}

impl Streams {
    fn one(start: &Start, store: Store) -> io::Result<Self> {
        Ok(Self::One(Session::new(start, [store])?))
    }

    fn both(start: &Start, files: Store, network: Store) -> io::Result<Self> {
        Ok(Self::Both(Session::new(start, [files, network])?))
    }

    fn maintain(&mut self) {
        match self {
            Self::Off => {}
            Self::One(session) => session.scans.maintain(),
            Self::Both(session) => session.scans.maintain(),
        }
    }

    fn scan(
        &mut self,
        now: &ClockReading,
        tick: &Tick,
        part: u32,
        samples: &Samples,
    ) -> io::Result<()> {
        match self {
            Self::Off => Ok(()),
            Self::One(session) => session.scan(now, tick, part, samples),
            Self::Both(session) => session.scan(now, tick, part, samples),
        }
    }

    fn finish(&mut self, now: &ClockReading) -> io::Result<()> {
        // A withdrawal can arrive after the final tick, before the end marker.
        self.maintain();
        match std::mem::replace(self, Self::Off) {
            Self::Off => Ok(()),
            Self::One(session) => session.saves.finish(session.scans, now),
            Self::Both(session) => session.saves.finish(session.scans, now),
        }
    }
}

struct Session<const N: usize> {
    saves: Saves<N>,
    scans: PendingScans<N>,
}

impl<const N: usize> Session<N> {
    fn new(start: &Start, stores: [Store; N]) -> io::Result<Box<Self>> {
        let position = AppendPosition {
            run: start.run,
            boot: start.boot,
            tick: 0,
            part: None,
        };
        let saves = Saves::new(
            stores.each_ref().map(Store::source),
            usize::from(start.flush_ticks),
        );
        let mut scans = PendingScans::eligible(stores, position, 1)?;
        if let Some(id) = start.only {
            scans = scans.only(id);
        }
        // Where a trial saves every few ticks, no second between two saves is free to rest in.
        if start.flush_ticks == 60 {
            scans = scans.spread_saves();
        }
        Ok(Box::new(Self { saves, scans }))
    }

    fn scan(
        &mut self,
        now: &ClockReading,
        tick: &Tick,
        part: u32,
        samples: &Samples,
    ) -> io::Result<()> {
        self.saves.before(&mut self.scans, now, tick);
        self.scans.scan_appended(tick, part, samples)
    }
}

struct History<'a> {
    parent: &'a Directory,
    start: &'a Start,
    period: Option<RetentionPeriod>,
    enabled: [bool; 2],
    renew_at: u64,
    retry_at: [Option<u64>; 2],
    /// A session ends every nine minutes, and the next would read a whole history again.
    checked: [Checked; 2],
    streams: Streams,
}

impl<'a> History<'a> {
    fn new(parent: &'a Directory, start: &'a Start) -> io::Result<Self> {
        if start.files != 0 || start.network != 0 || start.only.is_some() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Self {
            parent,
            start,
            period: None,
            enabled: [false; 2],
            renew_at: 0,
            retry_at: [None; 2],
            checked: Default::default(),
            streams: Streams::Off,
        })
    }

    fn verify(&self) -> io::Result<Directory> {
        let root = self.parent.open_real_directory(&Name::text("recording"))?;
        verify(&root, self.start)?;
        Ok(root)
    }

    fn refresh(&mut self, timebase: Timebase) -> io::Result<()> {
        let now = retention_reading(timebase)?;
        self.streams.maintain();
        let period = match RetentionPeriod::read(&self.verify()?) {
            Ok(period) => period,
            Err(error) => {
                if self.period.is_some() {
                    eprintln!("recording_build: pausing process history: {error}");
                }
                self.close(&now);
                return Ok(());
            }
        };
        let mut opened = [None, None];
        if self.period == Some(period) && now.continuous_ns < self.renew_at {
            let grants =
                Self::SOURCES.map(|source| Store::enabled_in(self.parent, source) == Ok(true));
            let withdrawn = (0..2).any(|i| self.enabled[i] && !grants[i]);
            if !withdrawn {
                // Leave healthy writers alone until another archive really opens.
                for (i, store) in opened.iter_mut().enumerate() {
                    let due = self.retry_at[i].map_or(grants[i], |at| now.continuous_ns >= at);
                    if !self.enabled[i] && due {
                        *store = self.resume(i, &now, period);
                    }
                }
                if opened.iter().all(Option::is_none) {
                    return Ok(());
                }
            }
        }
        self.close(&now);
        // Stopping stamps each archive on its own thread. Reusing the earlier
        // clock would look like a clock rollback and invalidate the grant.
        self.verify()?;
        let now = retention_reading(timebase)?;
        for (i, store) in opened.iter_mut().enumerate() {
            if store.is_none() {
                *store = self.resume(i, &now, period);
            }
        }
        self.enroll(opened, period, &now);
        Ok(())
    }

    const SOURCES: [Source; 2] = [Source::Files, Source::Network];

    fn resume(&mut self, i: usize, now: &ClockReading, period: RetentionPeriod) -> Option<Store> {
        use recording_files::lifecycle::sensitive::Error;
        let source = Self::SOURCES[i];
        // Resume also finishes interrupted deletion, including on startup
        // with both permissions off. Never grant a failed archive access.
        match Store::reopen_in(self.parent, source, now, period, &self.checked[i]) {
            Ok(store) => {
                self.retry_at[i] = None;
                store
            }
            Err(error) => {
                eprintln!("recording_build: {source:?} history unavailable: {error:?}");
                let delay = if error == Error::Busy { 1 } else { 30 };
                self.retry_at[i] = Some(now.continuous_ns.saturating_add(delay * 1_000_000_000));
                None
            }
        }
    }

    fn close(&mut self, now: &ClockReading) {
        self.period = None;
        self.enabled = [false; 2];
        if let Err(error) = self.streams.finish(now) {
            eprintln!("recording_build: closing process history: {error}");
        }
    }

    fn enroll(&mut self, stores: [Option<Store>; 2], period: RetentionPeriod, now: &ClockReading) {
        // Rotate the in-memory batches regularly. Sleep may delay this renewal.
        const RENEW_NS: u64 = 540_000_000_000;
        let enabled = stores.each_ref().map(Option::is_some);
        let streams = match stores {
            [None, None] => Ok(Streams::Off),
            [Some(store), None] | [None, Some(store)] => Streams::one(self.start, store),
            [Some(files), Some(network)] => Streams::both(self.start, files, network),
        };
        match streams {
            Ok(streams) => {
                self.streams = streams;
                self.period = Some(period);
                self.enabled = enabled;
                self.renew_at = now.continuous_ns.saturating_add(RENEW_NS);
            }
            // Withdrawal can race enrollment. A closed session will attempt
            // fresh enrollment on the next sample or socket timeout.
            Err(error) => eprintln!("recording_build: enrolling process history: {error}"),
        }
    }
}

// A paused ordinary writer may send nothing for an entire minute. Recheck
// permission on socket timeouts, including half way through a frame.
struct Waiting<'a> {
    input: &'a mut dyn Read,
    idle: &'a mut dyn FnMut() -> io::Result<()>,
    limit: u64,
}

impl Read for Waiting<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        for _ in 0..self.limit {
            match self.input.read(bytes) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    (self.idle)()?;
                }
                result => return result,
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recording_files::lifecycle::sensitive::Error;

    #[test]
    fn process_history_worker_accepts_the_recorder_command() {
        // Check the mode selected before the helper reads any private requests.
        assert!(matches!(
            Mode::parse("--process-history-worker"),
            Some(Mode::History)
        ));
    }

    #[test]
    fn descriptor_worker_requires_the_probe() {
        // Check the separate command for one-shot grants in both builds.
        assert_eq!(
            Mode::parse("--descriptor-worker").is_some(),
            cfg!(feature = "incident-probe")
        );
    }

    #[test]
    fn exit_trial_worker_requires_the_probe() {
        // Check the command for a controlled child exit in both builds.
        assert_eq!(
            Mode::parse("--history-exit-trial").is_some(),
            cfg!(feature = "incident-probe")
        );
    }

    fn setup(test: &str) -> (Directory, Directory, Timebase, Start) {
        let root = Directory::open(scratch::directory()).unwrap();
        root.make_directory(&Name::text(test)).unwrap();
        let parent = root.open_real_directory(&Name::text(test)).unwrap();
        let name = Name::text("recording");
        parent.make_directory(&name).unwrap();
        let recording = parent.open_real_directory(&name).unwrap();
        let metadata = recording.file().metadata().unwrap();
        let clock = Timebase::read().unwrap();
        let now = || retention_reading(clock).unwrap();
        let start = Start {
            device: metadata.dev(),
            inode: metadata.ino(),
            boot: now().boot,
            run: [3; 16],
            files: 0,
            network: 0,
            only: None,
            model_holder: None,
            flush_ticks: 1,
        };
        (parent, recording, clock, start)
    }

    #[test]
    fn process_history_rejects_a_grant_from_the_recorder() {
        // Try to substitute a one-shot file grant for the durable permission.
        let (parent, _, _, mut start) = setup("unexpected-grant");
        start.files = 1;

        let worker = History::new(&parent, &start);

        assert!(matches!(worker, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
    }

    #[test]
    fn process_history_follows_permission_changes_and_the_recordings_retention() {
        // Start off, enable files and then network, cut retention and withdraw files.
        // No process identities are sent to any scanner.
        let (parent, recording, clock, start) = setup("choices");
        let now = || retention_reading(clock).unwrap();
        let mut history = History::new(&parent, &start).unwrap();
        history.refresh(clock).unwrap();
        assert!(matches!(history.streams, Streams::Off));
        for source in [Source::Files, Source::Network] {
            assert_eq!(Store::enabled_in(&parent, source), Ok(false));
            Store::enable_in(&parent, source, &now(), RetentionPeriod::DEFAULT).unwrap();
            history.refresh(clock).unwrap();
            assert!(matches!(
                Store::resume_in(&parent, source, &now(), RetentionPeriod::DEFAULT),
                Err(Error::Busy)
            ));
        }
        assert!(matches!(history.streams, Streams::Both(_)));
        let period = RetentionPeriod::from_seconds(60).unwrap();
        period.write(&recording).unwrap();
        history.refresh(clock).unwrap();
        assert_eq!(history.period, Some(period));
        assert_eq!(
            Store::disable_in(&parent, Source::Files),
            Err(Error::PendingDeletion)
        );
        history.refresh(clock).unwrap();
        assert!(matches!(history.streams, Streams::One(_)));
        history.renew_at = 0;
        history.refresh(clock).unwrap();
        assert!(history.renew_at > now().continuous_ns);
        assert!(matches!(history.streams, Streams::One(_)));
        history.streams.finish(&now()).unwrap();
        assert_eq!(Store::enabled_in(&parent, Source::Files), Ok(false));
        assert_eq!(Store::enabled_in(&parent, Source::Network), Ok(true));
    }

    #[test]
    fn a_choice_made_before_the_mac_restarted_records_again() {
        // Goal: the worker takes up a choice from before a restart with nobody asked again.
        // Method: turn files on by the clock of another boot and start the worker on this one's.
        let (parent, _, clock, start) = setup("restarted");
        let now = retention_reading(clock).unwrap();
        let before = ClockReading {
            boot: now.boot ^ 1,
            ..now
        };
        Store::enable_in(&parent, Source::Files, &before, RetentionPeriod::DEFAULT).unwrap();

        let mut history = History::new(&parent, &start).unwrap();
        history.refresh(clock).unwrap();

        assert_eq!(history.enabled, [true, false]);
        assert!(matches!(history.streams, Streams::One(_)));
        history
            .streams
            .finish(&retention_reading(clock).unwrap())
            .unwrap();
    }

    #[test]
    fn a_blocked_file_archive_keeps_the_network_writer_open() {
        // Leave an unrecognized entry behind while both choices are on.
        let (parent, _, clock, start) = setup("blocked");
        let now = retention_reading(clock).unwrap();
        for source in [Source::Files, Source::Network] {
            Store::enable_in(&parent, source, &now, RetentionPeriod::DEFAULT).unwrap();
        }
        let files = parent
            .open_real_directory(&Name::text("trial-paths"))
            .unwrap();
        drop(files.create_file(&Name::text("foreign")).unwrap());
        let mut history = History::new(&parent, &start).unwrap();
        history.refresh(clock).unwrap();
        assert_eq!(history.enabled, [false, true]);
        let renewal = history.renew_at;
        history.refresh(clock).unwrap();
        assert_eq!(history.renew_at, renewal);
        history.retry_at[0] = Some(0);
        history.refresh(clock).unwrap();
        assert_eq!(history.renew_at, renewal);
        files.remove(&Name::text("foreign")).unwrap();
        history.retry_at[0] = Some(0);
        history.refresh(clock).unwrap();
        assert!(matches!(history.streams, Streams::Both(_)));
        history
            .streams
            .finish(&retention_reading(clock).unwrap())
            .unwrap();
    }

    #[test]
    fn replacing_the_recording_cannot_move_a_scanner_to_another_directory() {
        // Keep the worker's original directory open so its inode cannot be reused.
        let (parent, _recording, clock, start) = setup("replacement");
        let mut history = History::new(&parent, &start).unwrap();
        history.refresh(clock).unwrap();
        let name = Name::text("recording");
        parent.rename(&name, &parent, &Name::text("old")).unwrap();
        parent.make_directory(&name).unwrap();

        assert_eq!(
            history.refresh(clock).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(matches!(history.streams, Streams::Off));
    }

    #[test]
    fn withdrawal_between_resume_and_enrollment_keeps_the_other_permission() {
        // Make the first grant stale before handing both stores to the scanner.
        let (parent, _, clock, start) = setup("late-withdrawal");
        let now = retention_reading(clock).unwrap();
        let period = RetentionPeriod::DEFAULT;
        let mut history = History::new(&parent, &start).unwrap();
        let stores = History::SOURCES.map(|source| {
            Store::enable_in(&parent, source, &now, period).unwrap();
            Store::resume_in(&parent, source, &now, period).unwrap()
        });
        assert!(stores.iter().all(Option::is_some));
        assert_eq!(
            Store::disable_in(&parent, Source::Files),
            Err(Error::PendingDeletion)
        );
        history.enroll(stores, period, &now);
        history.refresh(clock).unwrap();
        assert_eq!(history.enabled, [false, true]);
        assert_eq!(Store::enabled_in(&parent, Source::Files), Ok(false));
        history
            .streams
            .finish(&retention_reading(clock).unwrap())
            .unwrap();
    }

    #[test]
    fn an_unreadable_period_pauses_capture_until_a_valid_period_returns() {
        // Drop the reader temporarily, keeping the original grant and identity.
        let (parent, recording, clock, start) = setup("period");
        let now = retention_reading(clock).unwrap();
        Store::enable_in(&parent, Source::Files, &now, RetentionPeriod::DEFAULT).unwrap();
        let mut history = History::new(&parent, &start).unwrap();
        history.refresh(clock).unwrap();
        assert!(matches!(history.streams, Streams::One(_)));
        drop(recording.create_file(&Name::text("period")).unwrap());
        history.refresh(clock).unwrap();
        assert!(matches!(history.streams, Streams::Off));
        RetentionPeriod::DEFAULT.write(&recording).unwrap();
        history.refresh(clock).unwrap();
        assert!(matches!(history.streams, Streams::One(_)));
        history
            .streams
            .finish(&retention_reading(clock).unwrap())
            .unwrap();
    }
}

#[cfg(test)]
#[path = "descriptors/scanned_tests.rs"]
mod scanned_tests;
