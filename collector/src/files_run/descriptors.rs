//! Only confirmed ordinary appends reach the private writers. A finite trial
//! creates grants in a fresh directory. Process history may only resume them.
use collector::descriptors::Source;
use collector::descriptors::stream::{EXIT_SOCKET, Encoder, Start};
use collector::diagnostics;
use collector::identity::IdentityObservation;
use collector::programs::{Parent, sweep::Sweep};
use recording_files::directory::{Directory, Listing};
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::descriptors::Store;
use recording_files::retention::ClockReading;
use recording_files::second::{ProcessIdentity, Second};
use std::io;
use std::io::{Read, Write};
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Request {
    sources: Sources,
    scope: Scope,
    pub(super) flush_ticks: u8,
    pub(super) model_holder: Option<NonZeroU64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sources {
    Trial(Option<Source>),
    Permissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    All,
    One(NonZeroU64),
    Children(NonZeroU64),
}

impl Request {
    pub(super) fn parse(sources: &str, scope: &str) -> Option<Self> {
        let sources = match sources {
            "files" => Sources::Trial(Some(Source::Files)),
            "network" => Sources::Trial(Some(Source::Network)),
            "both" => Sources::Trial(None),
            _ => return None,
        };
        Self::with_scope(sources, scope)
    }

    pub(super) fn history(scope: &str) -> Option<Self> {
        Self::with_scope(Sources::Permissions, scope)
    }

    fn with_scope(sources: Sources, scope: &str) -> Option<Self> {
        let scope = if scope == "all" {
            Scope::All
        } else if let Some(parent) = scope.strip_prefix("children:") {
            Scope::Children(parent.parse().ok()?)
        } else if matches!(sources, Sources::Trial(_)) {
            Scope::One(scope.parse().ok()?)
        } else {
            return None;
        };
        Some(Self {
            sources,
            scope,
            flush_ticks: 60,
            model_holder: None,
        })
    }

    pub(super) fn controlled_history(self) -> bool {
        self.sources == Sources::Permissions && matches!(self.scope, Scope::Children(_))
    }

    pub(super) fn trial(self) -> bool {
        matches!(self.sources, Sources::Trial(_))
    }

    /// The grants and archives are siblings of files. Owning just a fresh
    /// files directory would allow startup to replace another run's grants.
    pub(super) fn run(
        self,
        path: &Path,
        record: impl FnOnce(&Directory, &mut bool) -> io::Result<()>,
    ) -> io::Result<()> {
        let Sources::Trial(single) = self.sources else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        if path.file_name() != Some(std::ffi::OsStr::new("files")) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        std::fs::DirBuilder::new().mode(0o700).create(parent)?;
        let directory = Directory::open(parent)?;
        if Listing::new()
            .list(&directory, 0, |_| unreachable!())?
            .past_bound
        {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        // Roll back only a partial start. Once active, failure of either
        // source must not erase the other source or an earlier publication.
        let mut active = false;
        let result = record(&directory, &mut active);
        if !active && result.is_err() {
            // The recording and both writers have dropped, even on a partial start.
            let mut failed = false;
            for source in [Source::Files, Source::Network] {
                if single.is_none_or(|only| only == source) {
                    failed |= Store::revoke_minutes_in(&directory, source).is_err();
                }
            }
            if failed {
                return Err(io::Error::other(
                    "descriptor trial failed and cleanup is incomplete",
                ));
            }
        }
        result
    }

    pub(super) fn start(
        self,
        directory: &Directory,
        path: &Path,
        run: AppendPosition,
        now: &ClockReading,
    ) -> io::Result<Box<Capture>> {
        if self.model_holder.is_some() && !self.controlled_history() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let grant = |source| {
            let Sources::Trial(single) = self.sources else {
                return Ok(0);
            };
            if single.is_some_and(|only| only != source) {
                return Ok(0);
            }
            Store::grant_trial(directory, source, now)
                .map_err(|error| io::Error::other(format!("descriptor grant: {error:?}")))
        };
        // Bind a trial to its newly created parent. Bind history to the
        // recording whose exclusive lock the ordinary appender holds.
        let metadata = directory.file().metadata()?;
        let start = Start {
            device: metadata.dev(),
            inode: metadata.ino(),
            boot: run.boot,
            run: run.run,
            files: grant(Source::Files)?,
            network: grant(Source::Network)?,
            only: match self.scope {
                Scope::One(id) => Some(id),
                Scope::All | Scope::Children(_) => None,
            },
            flush_ticks: self.flush_ticks,
            model_holder: self.model_holder,
        };
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mode = match self.sources {
            Sources::Trial(_) => "--descriptor-worker",
            Sources::Permissions if self.controlled_history() && exit_trial(parent)? => {
                "--history-exit-trial"
            }
            Sources::Permissions => "--process-history-worker",
        };
        let (worker, socket) = Worker::start(parent, &start, mode)?;
        let family = match self.scope {
            Scope::Children(id) => Some((
                id,
                i32::try_from(std::process::id()).map_err(io::Error::other)?,
            )),
            Scope::All | Scope::One(_) => None,
        };
        Capture::new(
            worker,
            socket,
            Encoder::new(run.boot, start.only),
            family,
            self.sources,
        )
    }
}

fn exit_trial(parent: &Path) -> io::Result<bool> {
    if !parent.ends_with("history-trial") {
        return Ok(false);
    }
    match parent.join(EXIT_SOCKET).symlink_metadata() {
        Ok(metadata) => Ok(metadata.file_type().is_socket()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

const DEADLINE: Duration = Duration::from_secs(10);
// The desktop gives the process group five seconds. Reserve a second each
// for stopping a stuck sender, reaping the worker and ordinary shutdown.
const HISTORY_DRAIN: Duration = Duration::from_secs(2);
const BUFFERS: usize = 4;

struct Worker(Child);

impl Worker {
    fn start(parent: &Path, start: &Start, mode: &str) -> io::Result<(Self, UnixStream)> {
        let (mut socket, peer) = UnixStream::pair()?;
        peer.set_read_timeout(Some(Duration::from_secs(1)))?;
        socket.set_read_timeout(Some(DEADLINE))?;
        socket.set_write_timeout(Some(DEADLINE))?;
        let child = Command::new(collector::helpers::helper("recording_build")?)
            .args([
                "--build",
                &format!("{:016x}", collector::recording::BUILD),
                mode,
            ])
            .current_dir(parent)
            .stdin(Stdio::from(OwnedFd::from(peer.try_clone()?)))
            .stdout(Stdio::from(OwnedFd::from(peer)))
            .spawn()?;
        let worker = Self(child);
        start.send(&mut socket)?;
        let mut reply = [0];
        socket.read_exact(&mut reply)?;
        if reply != *b"R" {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((worker, socket))
    }

    fn terminate(&mut self) {
        if let Err(error) = self.0.kill() {
            diagnostics::error(format_args!(
                "collector: stopping descriptor worker: {error}"
            ));
        }
    }

    fn finish(&mut self, deadline: Instant) -> io::Result<()> {
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                return Err(io::Error::other(format!("descriptor worker: {status}")));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            self.terminate();
            if let Err(error) = self.finish(Instant::now() + Duration::from_secs(1)) {
                diagnostics::error(format_args!(
                    "collector: reaping descriptor worker: {error}"
                ));
            }
        }
    }
}

pub(super) struct Capture {
    worker: Worker,
    sources: Sources,
    encoder: Encoder,
    family: Option<(NonZeroU64, i32)>,
    free: Receiver<Vec<u8>>,
    queue: Option<SyncSender<Vec<u8>>>,
    sender: Option<JoinHandle<io::Result<()>>>,
    missed: u64,
    failed: bool,
}

impl Capture {
    pub(super) fn worker_pid(&self) -> u32 {
        self.worker.0.id()
    }

    fn new(
        worker: Worker,
        socket: UnixStream,
        encoder: Encoder,
        family: Option<(NonZeroU64, i32)>,
        sources: Sources,
    ) -> io::Result<Box<Self>> {
        let (release, free) = mpsc::sync_channel(BUFFERS);
        for _ in 0..BUFFERS {
            release
                .try_send(Encoder::buffer())
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        }
        let (queue, pending) = mpsc::sync_channel(BUFFERS);
        let sender = thread::Builder::new()
            .name("descriptor handoff".into())
            .spawn(move || send(socket, &pending, &release))?;
        Ok(Box::new(Self {
            worker,
            sources,
            encoder,
            family,
            free,
            queue: Some(queue),
            sender: Some(sender),
            missed: 0,
            failed: false,
        }))
    }

    // A private worker failure must never interrupt the ordinary event journal.
    // Report the trial failure only after both writers have drained.
    pub(super) fn confirm(&mut self, position: AppendPosition, second: &Second, sweep: &Sweep) {
        if !self.failed
            && position.part.is_some()
            && let Err(error) = self.offer(position, second, sweep)
        {
            self.failed = true;
            diagnostics::error(format_args!(
                "collector: descriptor handoff failed: {error}"
            ));
        }
    }

    fn offer(
        &mut self,
        position: AppendPosition,
        second: &Second,
        sweep: &Sweep,
    ) -> io::Result<()> {
        let mut bytes = match self.free.try_recv() {
            Ok(bytes) => bytes,
            Err(TryRecvError::Empty) => {
                self.missed += 1;
                diagnostics::error(format_args!(
                    "collector: descriptor queue full at tick {}",
                    position.tick
                ));
                return Ok(());
            }
            Err(TryRecvError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
        };
        if let Some((parent, recorder)) = self.family {
            self.encoder.encode_selected(
                position,
                second,
                &mut bytes,
                children(parent, recorder, sweep.observations(), sweep.parents()),
            )?;
        } else {
            self.encoder.encode(position, second, &mut bytes)?;
        }
        self.queue
            .as_ref()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .try_send(bytes)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        self.sender
            .as_ref()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .thread()
            .unpark();
        Ok(())
    }

    pub(super) fn finish(self: Box<Self>) -> io::Result<()> {
        if matches!(self.sources, Sources::Trial(_)) {
            return self.drain();
        }
        if let Err(error) = self.drain() {
            diagnostics::error(format_args!("collector: process history failed: {error}"));
        }
        Ok(())
    }

    fn drain(mut self: Box<Self>) -> io::Result<()> {
        let deadline = Instant::now()
            + match self.sources {
                Sources::Trial(_) => DEADLINE,
                Sources::Permissions => HISTORY_DRAIN,
            };
        self.queue.take();
        self.sender
            .as_ref()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .thread()
            .unpark();
        self.worker.finish(deadline)?;
        self.join(deadline)?;
        if self.failed {
            return Err(io::Error::other("descriptor handoff failed"));
        }
        if self.missed > 0 {
            diagnostics::error(format_args!(
                "collector: {} descriptor samples missed",
                self.missed
            ));
        }
        Ok(())
    }

    fn join(&mut self, deadline: Instant) -> io::Result<()> {
        if let Some(sender) = self.sender.take() {
            self.queue.take();
            sender.thread().unpark();
            while !sender.is_finished() {
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                thread::sleep(Duration::from_millis(5));
            }
            sender
                .join()
                .map_err(|_| io::Error::other("descriptor sender panicked"))??;
        }
        Ok(())
    }
}

// Both lists are sorted by PID. Match the creation too, since an exit row
// can name a different process than the one the sweep found at that PID.
fn children<'a>(
    parent: NonZeroU64,
    recorder: i32,
    observations: &'a [IdentityObservation],
    parents: &'a [Option<Parent>],
) -> impl FnMut(&ProcessIdentity) -> bool + 'a {
    let mut sweep = observations.iter().zip(parents).peekable();
    move |row| {
        while sweep.next_if(|(seen, _)| seen.pid < row.pid).is_some() {}

        let Some((seen, Some(origin))) = sweep.next_if(|(seen, _)| seen.pid == row.pid) else {
            return false;
        };

        row.pid != recorder
            && origin.unique_id == parent
            && seen.creation().is_some_and(|creation| {
                creation.unique_id == row.unique_id && creation.pid_version == row.pid_version
            })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if self.sender.is_some() {
            self.worker.terminate();
            if let Err(error) = self.join(Instant::now() + Duration::from_secs(1)) {
                diagnostics::error(format_args!(
                    "collector: joining descriptor sender: {error}"
                ));
            }
        }
    }
}

fn send(
    mut socket: UnixStream,
    pending: &Receiver<Vec<u8>>,
    free: &SyncSender<Vec<u8>>,
) -> io::Result<()> {
    for _ in 0..u64::MAX {
        match pending.try_recv() {
            Ok(bytes) => {
                socket.write_all(&bytes)?;
                free.try_send(bytes)
                    .map_err(|_| io::ErrorKind::BrokenPipe)?;
            }
            Err(TryRecvError::Empty) => thread::park(),
            Err(TryRecvError::Disconnected) => return socket.write_all(&0_u64.to_le_bytes()),
        }
    }
    unreachable!("descriptor sender exceeded its wake bound")
}

#[cfg(test)]
#[path = "../allocator_count.rs"]
mod allocator_count;

#[test]
fn process_history_stops_a_stalled_private_worker_before_the_desktop_deadline() {
    // A worker that finishes in four seconds would succeed with the ten-second
    // trial limit. The live supervisor must time it out and reap it instead.
    let child = Command::new("/bin/sleep").arg("4").spawn().unwrap();
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let capture = Capture::new(
        Worker(child),
        socket,
        Encoder::new(1, None),
        None,
        Sources::Permissions,
    )
    .unwrap();

    let result = capture.drain();

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    let mut bytes = Vec::new();
    peer.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, [0; 8]);
}

#[test]
fn descriptor_trials_transfer_and_recycle_buffers_without_allocating() {
    // Fill every slot, drain the socket and check that the sender returns
    // the original allocations in order, followed by one end marker.
    use allocator_count::allocator_calls_in;
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let (release, free) = mpsc::sync_channel(BUFFERS);
    let (queue, pending) = mpsc::sync_channel(BUFFERS);
    let mut pointers = Vec::with_capacity(BUFFERS);
    for value in 1..=BUFFERS {
        let mut bytes = Encoder::buffer();
        bytes.push(u8::try_from(value).unwrap());
        pointers.push(bytes.as_ptr());
        let calls = allocator_calls_in(|| queue.try_send(bytes).unwrap());
        assert_eq!(calls, 0);
    }
    drop(queue);

    let sender =
        thread::spawn(move || allocator_calls_in(|| send(socket, &pending, &release).unwrap()));
    let mut output = Vec::new();
    peer.read_to_end(&mut output).unwrap();
    assert_eq!(sender.join().unwrap(), 0);
    assert_eq!(&output[..BUFFERS], &[1, 2, 3, 4]);
    assert_eq!(&output[BUFFERS..], &[0; 8]);
    for pointer in pointers {
        let returned = free.try_recv().unwrap();
        assert_eq!(returned.as_ptr(), pointer);
    }
}

#[test]
fn descriptor_trials_keep_only_other_children_with_matching_creations() {
    // Check an excluded recorder, a missing parent, another parent, PID reuse and an exec.
    use collector::identity::{IdentityObservation, ProcessCreation, ProcessIdentity as Observed};
    use collector::programs::Parent;
    use recording_files::second::ProcessIdentity;
    let parent = NonZeroU64::new(77).unwrap();
    let related = Some(Parent {
        unique_id: parent,
        original_pid_version: 1,
    });
    let other = Some(Parent {
        unique_id: NonZeroU64::new(78).unwrap(),
        original_pid_version: 1,
    });
    let parents = [related, related, None, other, related, related, related];
    let observations = [1, 2, 3, 4, 5, 6, 8].map(|pid| IdentityObservation {
        pid,
        identity: Observed::Unavailable {
            creation: Some(ProcessCreation {
                unique_id: u64::try_from(pid).unwrap(),
                pid_version: 1,
            }),
            reason: collector::identity::IdentityUnavailable::Refused,
        },
        ..IdentityObservation::EMPTY
    });
    let mut rows = (1..=8)
        .map(|pid| ProcessIdentity {
            pid,
            unique_id: u64::try_from(pid).unwrap(),
            pid_version: 1,
            start_awake_ns: 0,
        })
        .collect::<Vec<_>>();
    rows[4].unique_id = 99;
    rows[5].pid_version = 2;

    rows.retain(children(parent, 2, &observations, &parents));

    assert_eq!(rows.iter().map(|row| row.pid).collect::<Vec<_>>(), [1, 8]);
}
