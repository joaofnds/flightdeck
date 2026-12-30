//! Wake the page on an append, a change to the recording's open files or a replacement
//! in a directory of sealed minutes the page reads.
use std::ffi::{CString, c_int};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, ptr};

use recording_files::lifecycle::OPEN_ENTRIES_MAX;
use recording_files::names::{FileName, WALL_DAY_END, date_name, name_parse};
use recording_files::period::Period;

#[cfg(test)]
#[path = "live_files_watch_tests.rs"]
pub(crate) mod tests;

/// The open files a watch follows at most. A run appends to one file at a time, and the file a
/// run left unsealed waits for the next run's recovery, so a recording holds more only after
/// many runs in a row ended without one.
const WATCHED_FILES_MAX: usize = 16;
/// The most days a chart reads. Over its longest range it reads thirty hours past each end, by
/// `reach_margin`, and what it reads can start and end mid-day.
const CHART_DAYS_MAX: usize = super::HISTORY_DAYS_MAX + 4;
/// The held reading and its predecessor can straddle a midnight.
const CHOSEN_DAYS_MAX: usize = 2;
const WATCHED_DAYS_MAX: usize = CHART_DAYS_MAX + CHOSEN_DAYS_MAX;
/// One event per watched file and day, plus the root, the open directory and the stop.
const EVENTS_MAX: usize = WATCHED_FILES_MAX + WATCHED_DAYS_MAX + 3;
/// The identity of the event that stops the watch's thread.
const STOP: usize = 0;
/// The interruptions one wait goes on through, since a signal to the app interrupts a wait
/// without any event.
const INTERRUPTIONS_MAX: u32 = 8;

/// What a watch calls on its own thread each time the files change.
pub(super) type Signal = Arc<dyn Fn() + Send + Sync>;

/// The watch on a recording's open files, whose thread runs until the watch is let go of or
/// fails.
pub(super) struct FilesWatch {
    queue: Arc<OwnedFd>,
    days: Vec<(u64, OwnedFd)>,
    directories_changed: Arc<AtomicBool>,
    /// The first failure to watch a day or to follow the files on the thread.
    failure: Arc<OnceLock<io::Error>>,
    /// When the thread last saw the files change, in nanoseconds since the epoch, set before it
    /// signals, and zero before it has.
    changed_ns: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
    pub(super) join_on: Option<gpui::BackgroundExecutor>,
}

impl FilesWatch {
    /// Watches the open files of `recording`, calling `signal` on a thread of its own each time
    /// one grows or the recording opens or removes one, and once more where the watch fails.
    pub(super) fn start(recording: &Path, signal: Signal) -> io::Result<Self> {
        let open_path = recording.join("open");
        let open = event_only_open(&open_path)?;
        let root = event_only_open(recording)?;
        let queue = Arc::new(queue_new()?);
        queue_change(&queue, &[stop_add()])?;
        queue_change(&queue, &[vnode_event(&open)?, vnode_event(&root)?])?;
        let root = checked_directory(root, recording)?;
        let open = checked_directory(open, &open_path)?;
        let files = files_watch(&queue, &open_path)?;

        let failure = Arc::new(OnceLock::new());
        let changed_ns = Arc::new(AtomicU64::new(0));
        let directories_changed = Arc::new(AtomicBool::new(false));
        let thread_directories_changed = Arc::clone(&directories_changed);
        let thread_queue = Arc::clone(&queue);
        let thread_failure = Arc::clone(&failure);
        let thread_changed_ns = Arc::clone(&changed_ns);
        let thread = thread::Builder::new()
            .name("files watch".into())
            .spawn(move || {
                let watch = Watch {
                    queue: &thread_queue,
                    root: &root,
                    open: &open,
                    open_path,
                    changed_ns: &thread_changed_ns,
                    directories_changed: &thread_directories_changed,
                };
                if let Err(error) = watch.run(files, &*signal) {
                    thread_failure.get_or_init(|| error);
                    signal();
                }
            })?;
        Ok(Self {
            queue,
            days: Vec::with_capacity(WATCHED_DAYS_MAX),
            directories_changed,
            failure,
            changed_ns,
            thread: Some(thread),
            join_on: None,
        })
    }

    /// A rename in a day directory can replace a minute without touching the root
    /// or any open file. Arm the watch before reading, even while the chart is held.
    pub(super) fn follow_days(
        &mut self,
        recording: &Path,
        chart: std::ops::Range<u64>,
        chosen: Option<std::ops::Range<u64>>,
    ) {
        let ranges = std::iter::once(chart).chain(chosen).map(|seconds| {
            let first = seconds.start / Period::Day.seconds();
            let end = seconds
                .end
                .div_ceil(Period::Day.seconds())
                .min(WALL_DAY_END);
            first..end
        });
        if ranges.clone().enumerate().any(|(index, days)| {
            let limit = if index == 0 {
                CHART_DAYS_MAX
            } else {
                CHOSEN_DAYS_MAX
            };
            let count = usize::try_from(days.end.saturating_sub(days.start));
            !count.is_ok_and(|count| count <= limit)
        }) {
            self.failure
                .get_or_init(|| io::Error::other("the chart exceeds the day watch limit"));
            return;
        }
        self.days
            .retain(|(day, _)| ranges.clone().any(|days| days.contains(day)));
        for day in ranges.flatten() {
            if self.days.iter().any(|(watched, _)| *watched == day) {
                continue;
            }
            if let Err(error) = self.follow_day(recording, day) {
                // A failed watch leaves the page reading at its ticks.
                self.failure.get_or_init(|| error);
                break;
            }
        }
    }

    fn follow_day(&mut self, recording: &Path, day: u64) -> io::Result<()> {
        assert!(self.days.len() < WATCHED_DAYS_MAX);
        match event_only_open(&recording.join(date_name(day).as_str())) {
            Ok(directory) => {
                queue_change(&self.queue, &[vnode_event(&directory)?])?;
                self.days.push((day, directory));
            }
            // The root watch reports a new directory.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Reopen the directories by name on the next read in case a day itself moved.
    pub(super) fn take_directories_changed(&mut self) -> bool {
        let changed = self.directories_changed.swap(false, Ordering::AcqRel);
        if changed {
            self.days.clear();
        }
        changed
    }

    /// Reports a changed directory as the thread does.
    #[cfg(test)]
    pub(super) fn directories_change(&self) {
        self.directories_changed.store(true, Ordering::Release);
    }

    /// When the watch last saw the files change, in nanoseconds since the epoch, none before it
    /// has.
    pub(super) fn changed_ns(&self) -> Option<u64> {
        let changed_ns = self.changed_ns.load(Ordering::Acquire);
        (changed_ns > 0).then_some(changed_ns)
    }

    /// Why the watch stopped following the files, none while it follows them.
    pub(super) fn failure(&self) -> Option<&io::Error> {
        self.failure.get()
    }
}

impl Drop for FilesWatch {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            unreachable!("only a drop takes the watch's thread");
        };
        if let Err(error) = queue_change(&self.queue, &[stop_trigger()]) {
            // A thread never told to stop waits on its queue for good, so joining it would never
            // return, and it is left waiting.
            eprintln!("The watch on the recording's files could not stop: {error}");
            return;
        }
        if let Some(executor) = &self.join_on {
            let queue = executor.clone();
            executor
                .spawn(async move {
                    assert!(!queue.is_main_thread());
                    join_watch(thread);
                })
                .detach();
        } else {
            join_watch(thread);
        }
    }
}

#[cfg(feature = "automation")]
static JOINS: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "automation")]
pub(super) fn joins() -> u64 {
    JOINS.load(Ordering::Relaxed)
}

fn join_watch(thread: JoinHandle<()>) {
    #[cfg(feature = "automation")]
    JOINS.fetch_add(1, Ordering::Relaxed);
    if let Err(panic) = thread.join() {
        if thread::panicking() {
            // A second panic while one unwinds aborts the process, so the thread's goes
            // unraised behind the one already under way.
            eprintln!("The watch on the recording's files panicked as another panic unwound");
        } else {
            std::panic::resume_unwind(panic);
        }
    }
}

/// The queue and the two directories the watch follows for its lifetime.
struct Watch<'watch> {
    queue: &'watch OwnedFd,
    root: &'watch OwnedFd,
    open: &'watch OwnedFd,
    open_path: PathBuf,
    changed_ns: &'watch AtomicU64,
    directories_changed: &'watch AtomicBool,
}

impl Watch<'_> {
    /// Waits on the queue, watching `files`, and signals after each wake that carries a change,
    /// until the stop. A change to the directory watches its open files again, since the
    /// recording opened or removed one.
    fn run(&self, mut files: Vec<OwnedFd>, signal: &(dyn Fn() + Send + Sync)) -> io::Result<()> {
        let root = descriptor_ident(self.root)?;
        let open = descriptor_ident(self.open)?;
        let mut events = [event_empty(); EVENTS_MAX];
        // The loop ends only at the stop or a failure, as the watch lives until let go of.
        loop {
            let taken = queue_wait(self.queue, &mut events)?;
            if taken.iter().any(|event| event.filter == libc::EVFILT_USER) {
                return Ok(());
            }
            // A replacement may already exist at the same path. Listing it leaves the
            // queue watching the old directory, so let the page start a fresh watch.
            if taken.iter().any(|event| {
                (event.ident == open || event.ident == root)
                    && event.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME) != 0
            }) {
                return Err(io::ErrorKind::NotFound.into());
            }
            // A replacement may first signal on the old file or on its directory.
            // Only growth of an existing open file leaves held coverage unchanged.
            for event in taken {
                let descriptor = c_int::try_from(event.ident).map_err(io::Error::other)?;
                if event.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME) != 0
                    || !files.iter().any(|file| file.as_raw_fd() == descriptor)
                {
                    self.directories_changed.store(true, Ordering::Release);
                    break;
                }
            }
            if taken.iter().any(|event| event.ident == open) {
                // Closing a file's descriptor removes its event from the queue, and the files
                // watched never pass their bound.
                drop(files);
                files = files_watch(self.queue, &self.open_path)?;
            }
            self.changed_ns.store(wall_ns_now()?, Ordering::Release);
            signal();
        }
    }
}

/// The wall clock now, in nanoseconds since the epoch.
fn wall_ns_now() -> io::Result<u64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    u64::try_from(now.as_nanos()).map_err(io::Error::other)
}

/// Opens every open file of the directory at `open_path` for events alone, and adds each to
/// `queue`. A file the recording removed between the listing and the opening is left out, since
/// its removal changed the directory, which the queue reports, and so is a link, which a reader
/// refuses, so its changes draw nothing.
fn files_watch(queue: &OwnedFd, open_path: &Path) -> io::Result<Vec<OwnedFd>> {
    let mut files = Vec::with_capacity(WATCHED_FILES_MAX);
    for (index, entry) in fs::read_dir(open_path)?.enumerate() {
        if index == OPEN_ENTRIES_MAX {
            return Err(io::Error::other(
                "the recording's open directory holds more entries than a recording keeps",
            ));
        }
        let entry = entry?;
        let name = entry.file_name();
        // A name that is not UTF-8 names no open file.
        let Some(name) = name.to_str() else {
            continue;
        };
        if !matches!(name_parse("open", name), Ok(FileName::Open { .. })) {
            continue;
        }
        if files.len() == WATCHED_FILES_MAX {
            return Err(io::Error::other(format!(
                "the recording holds more than {WATCHED_FILES_MAX} open files"
            )));
        }

        match event_only_open(&entry.path()) {
            Ok(file) => {
                queue_change(queue, &[vnode_event(&file)?])?;
                files.push(file);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.raw_os_error() == Some(libc::ELOOP) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(files)
}

/// A replacement between opening a directory and registering its events leaves no
/// event to catch. Check both names after registration so later moves wake the watch.
fn checked_directory(directory: OwnedFd, path: &Path) -> io::Result<OwnedFd> {
    let file = fs::File::from(directory);
    let watched = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if watched.dev() != named.dev() || watched.ino() != named.ino() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(file.into())
}

/// The file or directory at `path`, opened only to watch its events, so the watch keeps no
/// volume from unmounting, and without waiting, since opening a FIFO no writer holds open
/// waits for one. A link fails with `ELOOP`, so the watch opens nothing outside the recording.
fn event_only_open(path: &Path) -> io::Result<OwnedFd> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: `path` is a NUL-terminated string that lives through the call.
    let descriptor = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_EVTONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `open` returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(descriptor) })
}

/// A new kernel queue, closed in the processes the app starts.
fn queue_new() -> io::Result<OwnedFd> {
    // SAFETY: `kqueue` takes no arguments.
    let descriptor = unsafe { libc::kqueue() };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `kqueue` returned a new descriptor that nothing else owns.
    let queue = unsafe { OwnedFd::from_raw_fd(descriptor) };
    // SAFETY: `F_SETFD` sets the flags of a descriptor the queue owns.
    if unsafe { libc::fcntl(queue.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(queue)
}

/// Makes `changes` to `queue`, waiting for no event.
fn queue_change(queue: &OwnedFd, changes: &[libc::kevent]) -> io::Result<()> {
    let count = c_int::try_from(changes.len()).map_err(io::Error::other)?;
    // SAFETY: `changes` holds `count` events, and the call writes none.
    let status = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            changes.as_ptr(),
            count,
            ptr::null_mut(),
            0,
            ptr::null(),
        )
    };
    if status < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Waits for `queue`'s next events, which it writes to `events`.
fn queue_wait<'events>(
    queue: &OwnedFd,
    events: &'events mut [libc::kevent; EVENTS_MAX],
) -> io::Result<&'events [libc::kevent]> {
    let capacity = c_int::try_from(events.len()).map_err(io::Error::other)?;
    for _interruption in 0..INTERRUPTIONS_MAX {
        // SAFETY: `events` has room for `capacity` events, which the call writes at most.
        let count = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                ptr::null(),
                0,
                events.as_mut_ptr(),
                capacity,
                ptr::null(),
            )
        };
        if count >= 0 {
            let count = usize::try_from(count).map_err(io::Error::other)?;
            return events
                .get(..count)
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Err(io::Error::from(io::ErrorKind::Interrupted))
}

/// The change that adds the stop's event, which wakes the thread once triggered.
const fn stop_add() -> libc::kevent {
    libc::kevent {
        ident: STOP,
        filter: libc::EVFILT_USER,
        flags: libc::EV_ADD | libc::EV_CLEAR,
        ..event_empty()
    }
}

/// The change that triggers the stop's event.
const fn stop_trigger() -> libc::kevent {
    libc::kevent {
        ident: STOP,
        filter: libc::EVFILT_USER,
        fflags: libc::NOTE_TRIGGER,
        ..event_empty()
    }
}

/// The change that watches `file` for growth, removal and renaming. On a directory, a write is
/// an entry added or removed.
fn vnode_event(file: &OwnedFd) -> io::Result<libc::kevent> {
    Ok(libc::kevent {
        ident: descriptor_ident(file)?,
        filter: libc::EVFILT_VNODE,
        flags: libc::EV_ADD | libc::EV_CLEAR,
        fflags: libc::NOTE_WRITE | libc::NOTE_EXTEND | libc::NOTE_DELETE | libc::NOTE_RENAME,
        ..event_empty()
    })
}

/// The identity a queue gives the events of `file`.
fn descriptor_ident(file: &OwnedFd) -> io::Result<usize> {
    usize::try_from(file.as_raw_fd()).map_err(io::Error::other)
}

const fn event_empty() -> libc::kevent {
    libc::kevent {
        ident: 0,
        filter: 0,
        flags: 0,
        fflags: 0,
        data: 0,
        udata: ptr::null_mut(),
    }
}
