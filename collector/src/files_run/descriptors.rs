//! An explicit, finite trial in a fresh recording. Only confirmed ordinary
//! appends reach the private writers. Each source can finish independently.
use collector::descriptors::{Gap, PendingScans, SaveError, Source};
use collector::diagnostics;
use recording_files::directory::{Directory, Listing};
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::descriptors::Store;
use recording_files::retention::ClockReading;
use recording_files::second::Second;
use std::io;
use std::num::NonZeroU64;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Request {
    single: Option<Source>,
    only: Option<NonZeroU64>,
}

impl Request {
    pub(super) fn parse(sources: &str, scope: &str) -> Option<Self> {
        let single = match sources {
            "files" => Some(Source::Files),
            "network" => Some(Source::Network),
            "both" => None,
            _ => return None,
        };
        let only = match scope {
            "all" => None,
            id => Some(id.parse().ok()?),
        };
        Some(Self { single, only })
    }

    /// The grants and archives are siblings of files. Owning just a fresh
    /// files directory would allow startup to replace another run's grants.
    pub(super) fn run(
        self,
        path: &Path,
        record: impl FnOnce(&Directory) -> io::Result<()>,
    ) -> io::Result<()> {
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
        let result = record(&directory);
        if result.is_err() {
            // The recording and both writers have dropped, even on a partial start.
            let mut failed = false;
            for source in [Source::Files, Source::Network] {
                if self.single.is_none_or(|only| only == source) {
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
        parent: &Directory,
        run: AppendPosition,
        now: &ClockReading,
    ) -> io::Result<Box<dyn Capture>> {
        let allow = |source| {
            Store::allow_minutes_in(parent, source, now)
                .map_err(|error| io::Error::other(format!("descriptor grant: {error:?}")))
        };
        match self.single {
            Some(source) => CaptureRun::start([allow(source)?], run, self.only),
            None => CaptureRun::start(
                [allow(Source::Files)?, allow(Source::Network)?],
                run,
                self.only,
            ),
        }
    }
}

pub(super) trait Capture: Send {
    fn observe(&mut self, second: &Second) -> io::Result<()>;
    fn confirm(&mut self, position: AppendPosition, second: &Second) -> io::Result<()>;
    fn finish(self: Box<Self>, now: &ClockReading) -> io::Result<()>;
}

struct CaptureRun<const N: usize> {
    scans: PendingScans<N>,
    sources: [Source; N],
}

impl<const N: usize> CaptureRun<N> {
    fn start(
        stores: [Store; N],
        run: AppendPosition,
        only: Option<NonZeroU64>,
    ) -> io::Result<Box<dyn Capture>> {
        let sources = stores.each_ref().map(Store::source);
        let mut scans = PendingScans::eligible(stores, run, 1)?;
        if let Some(id) = only {
            scans = scans.only(id);
        }
        Ok(Box::new(Self { scans, sources }))
    }
}

impl<const N: usize> Capture for CaptureRun<N> {
    fn observe(&mut self, second: &Second) -> io::Result<()> {
        self.scans.observe(second)
    }

    fn confirm(&mut self, position: AppendPosition, second: &Second) -> io::Result<()> {
        self.scans.confirm(position, second)
    }

    // Collect at most one minute. Encode only at shutdown,
    // outside acquisition, and always stop both stores even if a save fails.
    fn finish(self: Box<Self>, now: &ClockReading) -> io::Result<()> {
        let mut trial = self.scans.finish();
        let mut incomplete = false;
        for source in self.sources {
            if let Err(error) = trial.save(now, source) {
                incomplete |= failed(source, &error);
            }
        }
        trial
            .stop(now)
            .map_err(|error| io::Error::other(format!("descriptor stop: {error:?}")))?;
        if incomplete {
            return Err(io::Error::other("descriptor recording incomplete"));
        }
        Ok(())
    }
}

// A per-process refusal can accompany a successful save of the other processes.
// Report it without discarding either stream or logging private details.
fn failed(source: Source, error: &SaveError) -> bool {
    diagnostics::error(format_args!(
        "collector: {source:?} descriptor save: {error:?}"
    ));
    !matches!(
        error,
        SaveError::Gap(Gap::Failed(_) | Gap::Missed | Gap::Off)
    )
}
