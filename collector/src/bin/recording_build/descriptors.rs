//! Run only for a bounded, explicitly granted trial. The two archive writers
//! and all their transient compression buffers live outside acquisition.
use super::saves::Saves;
use collector::clock::Timebase;
use collector::descriptors::stream::{Samples, Start};
use collector::descriptors::{PendingScans, Source};
use collector::recording::retention_reading;
use recording_files::directory::Directory;
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::descriptors::Store;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) fn run() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let start = Start::read(&mut input)?;
    let parent = Directory::open(Path::new("."))?;
    let metadata = parent.file().metadata()?;
    let timebase = Timebase::read()?;
    let now = retention_reading(timebase)?;
    if metadata.dev() != start.device || metadata.ino() != start.inode || now.boot != start.boot {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let open = |source, grant| {
        Store::resume_trial(&parent, source, grant, &now)
            .map_err(|_| io::ErrorKind::PermissionDenied)
    };
    match (start.files, start.network) {
        (0, 0) => Err(io::ErrorKind::PermissionDenied.into()),
        (files, 0) => record(&mut input, &start, timebase, [open(Source::Files, files)?]),
        (0, network) => record(
            &mut input,
            &start,
            timebase,
            [open(Source::Network, network)?],
        ),
        (files, network) => record(
            &mut input,
            &start,
            timebase,
            [open(Source::Files, files)?, open(Source::Network, network)?],
        ),
    }
}

fn record<const N: usize>(
    input: &mut impl Read,
    start: &Start,
    timebase: Timebase,
    stores: [Store; N],
) -> io::Result<()> {
    let position = AppendPosition {
        run: start.run,
        boot: start.boot,
        tick: 0,
        part: None,
    };
    let mut saves = Saves::new(
        stores.each_ref().map(Store::source),
        usize::from(start.flush_ticks),
    );
    let mut scans = PendingScans::eligible(stores, position, 1)?;
    if let Some(id) = start.only {
        scans = scans.only(id);
    }
    let mut samples = Samples::empty();
    let result = (|| {
        io::stdout().write_all(b"R")?;
        io::stdout().flush()?;
        for _ in 0..600 {
            let Some((tick, part)) = samples.read(&mut Waiting {
                input,
                scans: &mut scans,
            })?
            else {
                return Ok(());
            };
            saves.before(&mut scans, &retention_reading(timebase)?, &tick);
            scans.scan_appended(&tick, part, &samples)?;
        }
        Err(io::ErrorKind::InvalidData.into())
    })();
    saves.finish(scans, &retention_reading(timebase)?)?;
    result
}

// A paused ordinary writer may send nothing for an entire minute. Recheck
// permission on socket timeouts, including half way through a frame.
struct Waiting<'a, const N: usize> {
    input: &'a mut dyn Read,
    scans: &'a mut PendingScans<N>,
}

impl<const N: usize> Read for Waiting<'_, N> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        for _ in 0..600 {
            match self.input.read(bytes) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    self.scans.maintain();
                }
                result => return result,
            }
        }
        Err(io::ErrorKind::TimedOut.into())
    }
}
