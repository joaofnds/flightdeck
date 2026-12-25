//! Exercise the same recording and both writers across an ordinary card read.
use super::{
    Appender, History, Samples, Source, Timebase, Worker, capture_appender, capture_start,
    capture_writers, controlled, current_time, descriptors, io,
};
use std::path::PathBuf;

pub(crate) struct Ongoing<'a> {
    pub recording: PathBuf,
    pub process: String,
    worker: &'a mut Worker,
    writers: descriptors::Trial<2>,
    samples: Samples,
    appender: Appender,
    history: History,
}

pub(crate) fn during<T>(
    inspect: impl FnOnce(&mut Ongoing<'_>) -> Result<T, String>,
) -> Result<T, String> {
    controlled(|worker| {
        let (root, ordinary) = capture_start()?;
        let start = current_time()?;
        let writers = capture_writers(worker, [Source::Files, Source::Network], &root, &start)?;
        let [Ok(identity)] = writers.enrollment() else {
            return Err(io::Error::other("could not enroll the controlled child"));
        };
        let mut active = Ongoing {
            recording: root.join("files"),
            process: format!("{:032x}:{}", start.boot, identity.unique_id),
            worker,
            writers,
            samples: Samples::new(Timebase::read()?)?,
            appender: capture_appender(&ordinary, &start)?,
            history: History::default(),
        };

        let answer = inspect(&mut active);
        active.samples.collector.stop_following()?;
        active.appender.end();
        active
            .writers
            .stop(&current_time()?)
            .map_err(|error| io::Error::other(format!("{error:?}")))?;
        drop(active);
        drop(ordinary);
        std::fs::remove_dir_all(root)?;

        Ok(answer)
    })?
}

impl Ongoing<'_> {
    pub fn sample(&mut self) -> Result<u64, String> {
        let tick = match self.history.seconds.len() {
            0 => 1,
            1 => {
                self.worker.add_pair().map_err(|error| error.to_string())?;
                2
            }
            _ => unreachable!(),
        };

        self.samples
            .take(
                &mut self.appender,
                &mut self.writers,
                &mut self.history,
                tick,
                None,
            )
            .map_err(|error| error.to_string())?;

        self.history
            .seconds
            .last()
            .copied()
            .ok_or_else(|| "missing ordinary tick".to_owned())
    }

    pub fn publish(&mut self, source: Source) -> Result<(), String> {
        let now = current_time().map_err(|error| error.to_string())?;
        self.writers
            .save(&now, source)
            .map_err(|error| format!("saving {source:?} failed: {error:?}"))
    }

    pub fn opened(&mut self) -> Result<super::Opened, String> {
        super::Opened::request(&mut self.worker.control).map_err(|error| error.to_string())
    }

    pub fn withdraw_files(&mut self) -> Result<(), String> {
        self.writers
            .revoke(Source::Files)
            .map_err(|error| format!("withdrawing files failed: {error:?}"))
    }
}
