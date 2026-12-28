//! Two controlled children outlive the first recording process. The
//! restarted app sees the same recording and no inherited desktop state.
use super::{
    DirBuilder, DirBuilderExt, Opened, PathBuf, Recorded, Worker, controlled,
    create_recording_child, recorded_identity, recorded_live_published, recorded_points,
};
use std::io::Write;

pub(crate) struct Session<'a> {
    pub children: [Recorded; 2],
    pub parent: u64,
    workers: [&'a mut Worker; 2],
}

pub(crate) fn settings<T, U>(
    inspect: impl FnOnce(&mut Session<'_>) -> Result<T, String>,
    after_exit: impl FnOnce(&[Recorded; 2], T) -> Result<U, String>,
) -> Result<U, String> {
    settings_in("descriptors", inspect, after_exit)
}

pub(crate) fn journal_settings<T, U>(
    inspect: impl FnOnce(&mut Session<'_>) -> Result<T, String>,
    after_exit: impl FnOnce(&[Recorded; 2], T) -> Result<U, String>,
) -> Result<U, String> {
    settings_in("history-trial", inspect, after_exit)
}

fn settings_in<T, U>(
    directory: &str,
    inspect: impl FnOnce(&mut Session<'_>) -> Result<T, String>,
    after_exit: impl FnOnce(&[Recorded; 2], T) -> Result<U, String>,
) -> Result<U, String> {
    let root = scratch::directory().join(directory);
    DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .map_err(|error| error.to_string())?;
    let result = controlled(|first| {
        create_recording_child(|second| {
            for _ in 0..4 {
                second.add_pair()?;
            }
            let mut children = [
                recorded_identity(first.process.id())?,
                recorded_identity(second.process.id())?,
            ];
            for child in &mut children {
                child.path = root.join("recording");
            }
            let parent = recorded_identity(std::process::id())?.id;
            let mut session = Session {
                children,
                parent,
                workers: [first, second],
            };
            let observed = inspect(&mut session);
            Ok((session.children, observed))
        })
    });
    let answer = result.and_then(|(children, observed)| after_exit(&children, observed?));
    std::fs::remove_dir_all(&root)
        .map_err(|error| format!("trial cleanup failed: {}", error.kind()))?;
    answer
}

impl Session<'_> {
    pub fn with_holder<T>(
        inspect: impl FnOnce(&Recorded) -> Result<T, String>,
    ) -> Result<T, String> {
        create_recording_child(|worker| {
            worker.control.write_all(b"M")?;
            worker.ready()?;
            let child = recorded_identity(worker.process.id())?;
            Ok(inspect(&child))
        })
        .map_err(|error| error.to_string())?
    }

    pub fn short_lived<T>(
        &self,
        while_alive: impl FnOnce() -> Result<T, String>,
    ) -> Result<(Recorded, T), String> {
        create_recording_child(|worker| {
            worker.add_pair()?;
            worker.add_pair()?;
            let mut child = recorded_identity(worker.process.id())?;
            child.path.clone_from(&self.children[0].path);
            if cfg!(debug_assertions) {
                child.opened = Some(Opened::request(&mut worker.control)?);
            }

            let observed = while_alive().map_err(std::io::Error::other)?;

            Ok((child, observed))
        })
        .map_err(|error| error.to_string())
    }

    pub fn add_first_pair(&mut self) -> Result<(), String> {
        self.workers[0]
            .add_pair()
            .map_err(|error| error.to_string())
    }

    pub fn change_first(&mut self) -> Result<(), String> {
        self.add_first_pair()?;
        self.finish_changes(0)?;
        self.finish_changes(1)
    }

    pub fn replace_first_pair(&mut self) -> Result<Recorded, String> {
        let child = &mut self.children[0];
        let control = &mut self.workers[0].control;
        control.write_all(b"=").map_err(|error| error.to_string())?;
        let before = Opened::read(control).map_err(|error| error.to_string())?;
        let after = Opened::read(control).map_err(|error| error.to_string())?;
        child.opened = cfg!(debug_assertions).then_some(after);
        Ok(Recorded {
            path: child.path.clone(),
            pid: child.pid,
            id: child.id,
            key: child.key.clone(),
            opened: cfg!(debug_assertions).then_some(before),
        })
    }

    // Asking for the exact handles ends this child's command loop.
    pub fn finish_changes(&mut self, index: usize) -> Result<(), String> {
        if cfg!(debug_assertions) && self.children[index].opened.is_none() {
            self.children[index].opened = Some(
                Opened::request(&mut self.workers[index].control)
                    .map_err(|error| error.to_string())?,
            );
        }
        Ok(())
    }

    pub fn published(&self) -> Result<[usize; 2], String> {
        Ok(self.batches()?.each_ref().map(Vec::len))
    }

    pub fn batches(&self) -> Result<[Vec<PathBuf>; 2], String> {
        let parent = self.children[0]
            .path
            .parent()
            .ok_or("missing history folder")?;
        let list =
            |name| recorded_live_published(&parent.join(name)).map_err(|error| error.to_string());
        Ok([list("trial-paths")?, list("trial-peers")?])
    }

    pub fn latest(&self) -> Result<u64, String> {
        self.second_from_end(1)
    }

    // Leave one ordinary tick for the asynchronous scan to finish.
    pub fn completed(&self) -> Result<u64, String> {
        self.second_from_end(2)
    }

    // A skipped tick or a restart cannot prove an absence between sweeps.
    pub fn following(&self, second: u64) -> Result<u64, String> {
        let points = recorded_points(&self.children[0]).map_err(|error| error.to_string())?;
        for index in 1..points.count() {
            let before = points.place(index - 1);
            let after = points.place(index);
            if points.wall_second(index - 1) == second
                && after.run == before.run
                && before.tick.checked_add(1) == Some(after.tick)
            {
                return Ok(points.wall_second(index));
            }
        }
        Err("missing consecutive sweeps around the child".into())
    }

    fn second_from_end(&self, distance: usize) -> Result<u64, String> {
        let points = recorded_points(&self.children[0]).map_err(|error| error.to_string())?;
        let index = points
            .count()
            .checked_sub(distance)
            .ok_or("too few recorded seconds")?;
        Ok(points.wall_second(index))
    }
}
