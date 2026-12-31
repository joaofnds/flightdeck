//! How much of the disk the recording takes, which Settings gives beside how long it keeps its
//! readings, since the one sets the other.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use gpui::{Context, Task};
use num_traits::ToPrimitive as _;

use crate::live_board_format::decimal_bytes;
use crate::live_dashboard::{LONG_READ, LiveDashboard};

/// The bytes of a block, which `stat` counts a file's room in whatever the disk's own blocks are.
const BLOCK_BYTES: u64 = 512;
/// The most entries a recording's folder, or the folder of one of its days, is read for. A day
/// has 1,440 minutes and a period keeps at most 3,660 days, so this leaves room for the files of
/// several runs in one minute.
const ENTRIES_MAX: usize = 16_384;

/// What the page knows of the room the recording takes.
#[derive(Default)]
pub(crate) enum SpaceUsed {
    #[default]
    Unread,
    Reading {
        /// Whether it has gone on for `LONG_READ`.
        long: bool,
        _wait: Task<()>,
        _worker: Task<()>,
    },
    Bytes(u64),
    Failed,
}

impl SpaceUsed {
    /// The room as the page gives it, none until it is read.
    pub(crate) fn stated(&self) -> Option<String> {
        match self {
            Self::Unread | Self::Reading { .. } => None,
            Self::Bytes(bytes) => Some(settings_space_text(*bytes)),
            Self::Failed => Some("No reading".into()),
        }
    }

    /// What stands beside the room's name. A read takes a few frames, over which a word that says
    /// so would flash past, so only a long one is told of.
    pub(crate) fn said(&self) -> String {
        let long = matches!(self, Self::Reading { long: true, .. });
        let said = self.stated().or_else(|| long.then(|| "Reading…".into()));
        said.unwrap_or_default()
    }
}

impl LiveDashboard {
    /// Reads the room the recording takes away from the window's thread, since a day of it is
    /// more than a thousand files.
    pub(crate) fn open_settings_space(&mut self, cx: &mut Context<Self>) {
        let Some(recording) = self.files_shown_recording() else {
            return;
        };
        let recording = recording.to_owned();
        let executor = cx.background_executor();
        let worker = executor.spawn(async move { settings_space_bytes(&recording) });
        self.settings_space_await(worker, cx);
    }

    /// Awaits `worker`, which reads the room.
    pub(crate) fn settings_space_await(
        &mut self,
        worker: Task<io::Result<u64>>,
        cx: &mut Context<Self>,
    ) {
        let wait = cx.background_executor().timer(LONG_READ);
        self.settings.space = SpaceUsed::Reading {
            long: false,
            _wait: cx.spawn(async move |view, cx| {
                wait.await;
                if let Some(view) = view.upgrade() {
                    view.update(cx, |page, cx| {
                        if let SpaceUsed::Reading { long, .. } = &mut page.settings.space {
                            *long = true;
                            cx.notify();
                        }
                    });
                }
            }),
            _worker: cx.spawn(async move |view, cx| {
                let read = worker.await;
                if let Some(view) = view.upgrade() {
                    view.update(cx, |page, cx| {
                        page.settings.space = settings_space_read(read);
                        cx.notify();
                    });
                }
            }),
        };
    }
}

fn settings_space_read(read: io::Result<u64>) -> SpaceUsed {
    match read {
        Ok(bytes) => SpaceUsed::Bytes(bytes),
        Err(error) => {
            eprintln!("Room the recording takes: {error}");
            SpaceUsed::Failed
        }
    }
}

pub(crate) fn settings_space_text(bytes: u64) -> String {
    let Some(bytes) = bytes.to_f32() else {
        unreachable!("every count of bytes fits in a float");
    };

    decimal_bytes(bytes / 1_000_000.0)
}

/// The room the files of the recording at `recording` take on the disk: those of its folder and
/// those of each day's folder in it. A recording not started yet takes none.
pub(crate) fn settings_space_bytes(recording: &Path) -> io::Result<u64> {
    let mut bytes = 0;
    let mut days = Vec::new();
    match settings_space_folder(recording, &mut days) {
        Ok(files) => bytes += files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    }

    assert!(days.len() <= ENTRIES_MAX);
    let mut deeper = Vec::new();
    for day in days {
        match settings_space_folder(&day, &mut deeper) {
            Ok(files) => bytes += files,
            // The recorder deletes a day's folder once the period no longer keeps any of it.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(bytes)
}

/// The room the files right in `folder` take, with the folders in it put in `folders`.
fn settings_space_folder(folder: &Path, folders: &mut Vec<std::path::PathBuf>) -> io::Result<u64> {
    let mut bytes = 0;
    for (index, entry) in std::fs::read_dir(folder)?.enumerate() {
        if index >= ENTRIES_MAX {
            return Err(io::Error::other(format!(
                "{} holds more than {ENTRIES_MAX} files",
                folder.display()
            )));
        }

        let entry = entry?;
        match entry.metadata() {
            Ok(file) if file.is_dir() => folders.push(entry.path()),
            Ok(file) => bytes += file.blocks() * BLOCK_BYTES,
            // The recorder renames and deletes files while this lists them.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "live_settings_space_tests.rs"]
mod tests;
