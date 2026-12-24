//! One private directory per sweep. Only its final rename exposes the pages,
//! even when the last write succeeds and the process dies before publication.
use recording_files::bounds::FACTS_BYTES_MAX;
use recording_files::directory::{Directory, Listing, Synced};
use recording_files::lifecycle::{AppendPosition, AppenderStart, Recording};
use recording_files::names::{Name, WRITTEN_NAME_BYTES_MAX, open_name};
use recording_files::open_file::{Appended, OpenFileWriter, OpenHeader, Programs};
use recording_files::read::incident::TRIAL_PAGE_EVENTS;
use recording_files::second::{Second, Tick};
use std::io::{self, Write};

#[cfg(test)]
mod tests;

// The trial incident reader will inspect at most this many parts.
pub(super) const PAGES_MAX: usize = recording_files::read::incident::TRIAL_PARTS_MAX;
const _: () = assert!(TRIAL_PAGE_EVENTS == crate::tracker::stream::BLOCK_EVENTS);
const _: () = assert!(PAGES_MAX * TRIAL_PAGE_EVENTS <= 1 << 24);

pub(crate) struct Journal {
    root: Directory,
    writer: OpenFileWriter,
    facts: Box<[u8]>,
    retention_offset_ns: i64,
    pending: Option<Pending>,
}

struct Pending {
    pages: Directory,
    position: AppendPosition,
    tick: Tick,
    events: usize,
    last: Option<u64>,
}

impl Journal {
    pub(crate) fn new(recording: &Recording, start: &AppenderStart<'_>) -> io::Result<Self> {
        if start.facts.len() > FACTS_BYTES_MAX
            || recording_files::facts::facts_decode(start.facts).is_err()
            || recording.path().file_name() != Some(std::ffi::OsStr::new("files"))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let directory = recording.trial_directory();
        if recording.removed()? {
            return Err(io::ErrorKind::NotFound.into());
        }
        let name = Name::text("trial-events");
        match directory.make_directory(&name) {
            Ok(()) => {
                require_full(directory)?;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        let root = directory.open_real_directory(&name)?;
        // A second handle on this same recording must not mistake an
        // active writer's pages for the remains of a crash.
        root.file().try_lock()?;
        discard_unpublished(&root)?;
        Ok(Self {
            root,
            writer: OpenFileWriter::new(),
            facts: start.facts.into(),
            retention_offset_ns: start.retention_offset_ns,
            pending: None,
        })
    }

    pub(crate) fn append(
        &mut self,
        position: AppendPosition,
        page: &Second,
        programs: &impl Programs,
    ) -> io::Result<()> {
        let part = position.part.ok_or(io::ErrorKind::InvalidData)?;
        let pending = Pending::begin(&mut self.pending, &self.root, position, &page.tick)?;
        let last = pending.check_page(page)?;
        let index = crate::u64_from_usize(pending.events / TRIAL_PAGE_EVENTS);
        let mut file = pending.pages.create_file(&Name::decimal(index))?;
        let header = OpenHeader {
            run: position.run,
            part,
            wall_minute: page.tick.wall_ns / 60_000_000_000,
            boot: position.boot,
            retention_offset_ns: self.retention_offset_ns,
            facts: &self.facts,
        };
        self.writer.begin(&header, &mut file)?;
        let result = self.writer.append_from(page, programs, &mut file)?;
        if !matches!(result, Appended::Written) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Flush each file to the device. The directory sync before rename
        // requests the hardware flush once for the whole sweep.
        file.sync_all()?;
        pending.events += page.events.len();
        pending.last = Some(last);
        Ok(())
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
            if current.position != position || current.tick != *tick {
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
        }))
    }

    fn check_page(&self, page: &Second) -> io::Result<u64> {
        if !self.events.is_multiple_of(TRIAL_PAGE_EVENTS)
            || self.events >= PAGES_MAX * TRIAL_PAGE_EVENTS
            || !(1..=TRIAL_PAGE_EVENTS).contains(&page.events.len())
            || !page.machine.is_empty()
            || !page.labels.is_empty()
            || !page.label_text.is_empty()
            || !page.processes.is_empty()
            || !page.network.is_empty()
            || !page.coalitions.is_empty()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut last = self.last;
        for event in &page.events {
            if event.number == 0
                || last.is_some_and(|number| number.checked_add(1) != Some(event.number))
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            last = Some(event.number);
        }
        last.ok_or_else(|| io::ErrorKind::InvalidData.into())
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
