//! One private directory per sweep. Only its final rename exposes the pages,
//! even when the last write succeeds and the process dies before publication.
use recording_files::bounds::{EVENT_PAGE_EVENTS, EVENT_PAGES_MAX, FACTS_BYTES_MAX};
use recording_files::directory::{Directory, Listing, Synced};
use recording_files::lifecycle::{AppendPosition, AppenderStart, Recording, RecordingLock};
use recording_files::names::{Name, WRITTEN_NAME_BYTES_MAX, open_name};
use recording_files::open_file::{JournalPageWriter, OpenHeader, Programs};
use recording_files::second::{Second, Tick};
use std::io::{self, Write};

#[cfg(test)]
mod tests;

// Bound each publication independently of how long the recorder runs.
pub(super) const PAGES_MAX: usize = EVENT_PAGES_MAX;
const _: () = assert!(EVENT_PAGE_EVENTS == crate::tracker::stream::BLOCK_EVENTS);
const _: () = assert!(PAGES_MAX * EVENT_PAGE_EVENTS <= 1 << 24);

pub(crate) struct Journal {
    root: Directory,
    writer: JournalPageWriter,
    facts: Box<[u8]>,
    retention_offset_ns: i64,
    pending: Option<Pending>,
    /// The lock of `root`, freed last.
    _lock: RecordingLock,
}

struct Pending {
    pages: Directory,
    position: AppendPosition,
    tick: Tick,
    events: usize,
    last: Option<u64>,
    /// A page of it could not be written, so it is never published.
    failed: bool,
}

/// Whether `error` is a disk or a quota with no room left.
pub(super) fn disk_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    )
}

impl Journal {
    pub(crate) fn new(recording: &Recording, start: &AppenderStart<'_>) -> io::Result<Self> {
        if !recording.path().ends_with("files") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Self::open(recording, start, "trial-events")
    }

    pub(super) fn overflow(recording: &Recording, start: &AppenderStart<'_>) -> io::Result<Self> {
        Self::open(recording, start, "events")
    }

    pub(super) fn directory(&self) -> &Directory {
        &self.root
    }

    fn open(recording: &Recording, start: &AppenderStart<'_>, folder: &str) -> io::Result<Self> {
        if start.facts.len() > FACTS_BYTES_MAX
            || recording_files::facts::facts_decode(start.facts).is_err()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let directory = recording.event_directory();
        if recording.removed()? {
            return Err(io::ErrorKind::NotFound.into());
        }
        let name = Name::text(folder);
        match directory.make_directory(&name) {
            Ok(()) => require_full(directory)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        let root = directory.open_real_directory(&name)?;
        require_private(&root)?;
        // A second handle on this same recording must not mistake an
        // active writer's pages for the remains of a crash.
        let lock = RecordingLock::directory(&root)?;
        discard_unpublished(&root)?;
        Ok(Self {
            root,
            writer: JournalPageWriter::new(),
            facts: start.facts.into(),
            retention_offset_ns: start.retention_offset_ns,
            pending: None,
            _lock: lock,
        })
    }

    pub(crate) fn append(
        &mut self,
        position: AppendPosition,
        page: &Second,
        programs: &impl Programs,
    ) -> io::Result<()> {
        let part = position.part.ok_or(io::ErrorKind::InvalidData)?;
        self.discard_failed()?;
        let pending = Pending::begin(&mut self.pending, &self.root, position, &page.tick)?;
        let last = pending.check_page(page)?;
        let index = crate::u64_from_usize(pending.events / EVENT_PAGE_EVENTS);
        let mut file = pending.pages.create_file(&Name::decimal(index))?;
        let header = OpenHeader {
            run: position.run,
            part,
            wall_minute: page.tick.wall_ns / 60_000_000_000,
            boot: position.boot,
            retention_offset_ns: self.retention_offset_ns,
            facts: &self.facts,
        };
        // Flush each file to the device. The directory sync before rename
        // requests the hardware flush once for the whole sweep.
        if let Err(error) = self
            .writer
            .write(&header, page, programs, &mut file)
            .and_then(|()| file.sync_all())
        {
            // The named page may be incomplete.
            pending.failed = true;
            return Err(error);
        }
        pending.events += page.events.len();
        pending.last = Some(last);
        Ok(())
    }

    /// Gives up the group under way and frees what its pages took. Where a full disk refuses even
    /// that, the next group does it first.
    pub(super) fn abandon(&mut self) -> io::Result<()> {
        if let Some(pending) = &mut self.pending {
            pending.failed = true;
        }
        match self.discard_failed() {
            Err(error) if !disk_full(&error) => Err(error),
            Err(_) | Ok(()) => Ok(()),
        }
    }

    fn discard_failed(&mut self) -> io::Result<()> {
        let Some(pending) = self.pending.as_ref().filter(|pending| pending.failed) else {
            return Ok(());
        };

        // The page after the whole ones can have been cut short.
        for index in 0..=pending.events.div_ceil(EVENT_PAGE_EVENTS) {
            match pending
                .pages
                .remove(&Name::decimal(crate::u64_from_usize(index)))
            {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                Err(_) | Ok(()) => {}
            }
        }
        self.root.remove_directory(&Name::text("pending"))?;
        self.pending = None;
        Ok(())
    }

    /// One rename exposes all pages. The ordinary sample already holds
    /// the prefix, so a crash before this point still leaves usable data.
    pub(super) fn publish_overflow(
        &mut self,
        before: u64,
        total: u32,
        sample: &std::fs::File,
        open: &Directory,
    ) -> io::Result<()> {
        let pending = self.pending.as_ref().ok_or(io::ErrorKind::InvalidData)?;
        if pending.failed
            || pending.events != crate::usize_from_u32(total)
            || pending.last != before.checked_add(u64::from(total))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let part = pending.position.part.ok_or(io::ErrorKind::InvalidData)?;
        let name = open_name(
            pending.tick.wall_ns / 60_000_000_000,
            pending.position.run,
            part,
        );
        let group = recording_files::names::event_group(pending.tick.tick, before, total);
        if recording_files::directory::file_sync(sample)? != Synced::Full {
            return Err(io::ErrorKind::Unsupported.into());
        }
        require_full(open)?;
        self.root.make_directory(&name)?;
        require_full(&self.root)?;
        let target = self.root.open_real_directory(&name)?;
        require_full(&pending.pages)?;
        self.root
            .rename_exclusive_into(&Name::text("pending"), &target, &group)?;
        self.pending = None;
        require_full(&target)?;
        require_full(&self.root)
    }

    pub(crate) fn publish(
        &mut self,
        position: AppendPosition,
        tick: &Tick,
        total: u32,
        previous: u64,
    ) -> io::Result<()> {
        let part = position.part.ok_or(io::ErrorKind::InvalidData)?;
        let pending = Pending::begin(&mut self.pending, &self.root, position, tick)?;
        if pending.events != crate::usize_from_u32(total) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let name = open_name(tick.wall_ns / 60_000_000_000, position.run, part);
        let mut bytes = [0; WRITTEN_NAME_BYTES_MAX];
        let mut output = &mut bytes[..];
        write!(output, "{}.", name.as_str())?;
        // A skipped schedule slot is not a missing publication. Link to the
        // actual previous sweep when the clock advanced more than one tick.
        if tick.tick <= previous {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if tick.tick - previous > 1 {
            u32::try_from(tick.tick - previous - 1).map_err(|_| io::ErrorKind::InvalidData)?;
            write!(output, "{previous}+")?;
        }
        write!(output, "{}.{total}", tick.tick)?;
        let length = WRITTEN_NAME_BYTES_MAX - output.len();
        let text = std::str::from_utf8(&bytes[..length]).map_err(|_| io::ErrorKind::InvalidData)?;
        require_full(&pending.pages)?;
        self.root
            .rename_exclusive(&Name::text("pending"), &Name::text(text))?;
        self.pending = None;
        require_full(&self.root)?;
        Ok(())
    }
}

fn require_private(directory: &Directory) -> io::Result<()> {
    if !recording_files::lifecycle::owned_private(directory.file())? {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

fn require_full(directory: &Directory) -> io::Result<()> {
    match directory.sync()? {
        Synced::Full => Ok(()),
        Synced::Plain => Err(io::ErrorKind::Unsupported.into()),
    }
}

impl Pending {
    fn begin<'a>(
        pending: &'a mut Option<Self>,
        root: &Directory,
        position: AppendPosition,
        tick: &Tick,
    ) -> io::Result<&'a mut Self> {
        if tick.tick == 0 || tick.tick != position.tick {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if let Some(current) = pending {
            if current.failed || current.position != position || current.tick != *tick {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(current);
        }
        let name = Name::text("pending");
        root.make_directory(&name)?;
        Ok(pending.insert(Self {
            pages: root.open_real_directory(&name)?,
            position,
            tick: *tick,
            events: 0,
            last: None,
            failed: false,
        }))
    }

    fn check_page(&self, page: &Second) -> io::Result<u64> {
        if !self.events.is_multiple_of(EVENT_PAGE_EVENTS)
            || self.events >= PAGES_MAX * EVENT_PAGE_EVENTS
            || !(1..=EVENT_PAGE_EVENTS).contains(&page.events.len())
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let first = page.events[0].number;
        if self
            .last
            .is_some_and(|number| number.checked_add(1) != Some(first))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }

        Ok(page.events[page.events.len() - 1].number)
    }
}

// A restart can interrupt cleanup too. Inspect only canonical page numbers,
// and refuse links, subdirectories and unknown files without following them.
fn discard_unpublished(root: &Directory) -> io::Result<()> {
    let name = Name::text("pending");
    let pages = match root.open_real_directory(&name) {
        Ok(pages) => pages,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    require_private(&pages)?;
    let mut present = [false; PAGES_MAX];
    let mut invalid = false;
    let listed = Listing::new().list(&pages, PAGES_MAX, |entry| {
        if let Ok(index) = entry.parse::<usize>()
            && index < PAGES_MAX
            && Name::decimal(crate::u64_from_usize(index)).as_str() == entry
        {
            present[index] = true;
        } else {
            invalid = true;
        }
    })?;
    if invalid || listed.past_bound || listed.not_text != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for (index, found) in present.into_iter().enumerate() {
        if found {
            let page = Name::decimal(crate::u64_from_usize(index));
            pages.open_regular(&page)?;
            pages.remove(&page)?;
        }
    }
    root.remove_directory(&name)
}
