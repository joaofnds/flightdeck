//! A single controlled child outlives the first recording process. The
//! second process sees the same recording and no inherited desktop state.
use super::{
    DirBuilder, DirBuilderExt, Recorded, Worker, controlled, recorded_identity,
    recorded_live_published, recorded_points,
};

pub(crate) struct Session<'a> {
    pub child: Recorded,
    pub parent: u64,
    worker: &'a mut Worker,
}

pub(crate) fn settings<T, U>(
    inspect: impl FnOnce(&mut Session<'_>) -> Result<T, String>,
    after_exit: impl FnOnce(&Recorded, T) -> Result<U, String>,
) -> Result<U, String> {
    let root = scratch::directory().join("descriptors");
    DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .map_err(|error| error.to_string())?;
    let result = controlled(|worker| {
        let mut child = recorded_identity(worker.process.id())?;
        child.path = root.join("recording");
        let parent = recorded_identity(std::process::id())?.id;
        let mut session = Session {
            child,
            parent,
            worker,
        };
        let observed = inspect(&mut session);
        Ok((session.child, observed))
    });
    let answer = result.and_then(|(child, observed)| after_exit(&child, observed?));
    std::fs::remove_dir_all(&root)
        .map_err(|error| format!("trial cleanup failed: {}", error.kind()))?;
    answer
}

impl Session<'_> {
    pub fn add_pair(&mut self) -> Result<(), String> {
        self.worker.add_pair().map_err(|error| error.to_string())
    }

    pub fn published(&self) -> Result<[usize; 2], String> {
        let parent = self.child.path.parent().ok_or("missing history folder")?;
        let count =
            |name| recorded_live_published(&parent.join(name)).map_err(|error| error.to_string());
        Ok([count("trial-paths")?, count("trial-peers")?])
    }

    // One publication can trail its ordinary second. Inspect the preceding
    // completed second, including when a minute boundary split the recording.
    pub fn completed(&self) -> Result<u64, String> {
        let points = recorded_points(&self.child).map_err(|error| error.to_string())?;
        let index = points
            .count()
            .checked_sub(2)
            .ok_or("too few recorded seconds")?;
        Ok(points.wall_second(index))
    }
}
