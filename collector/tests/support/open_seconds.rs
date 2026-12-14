//! Observe completed seconds without relying on the recorder's status pipe.
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use recording_files::names::{FileName, name_parse};
use recording_files::open_file::{DecodedFile, OpenFileReader};

/// Waits up to 30 s for the open files to hold `count` whole seconds.
pub fn wait_for_seconds(recording: &Path, count: usize) -> bool {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if recording.join("open").exists() {
            let (_, seconds) = open_seconds(recording);
            if seconds.values().sum::<usize>() >= count {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// The open files in `open/`: each name, run and part.
pub fn open_names(recording: &Path) -> Vec<(String, [u8; 16], u32)> {
    std::fs::read_dir(recording.join("open"))
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            match name_parse("open", &name) {
                Ok(FileName::Open { run, part, .. }) => Some((name, run, part)),
                _ => None,
            }
        })
        .collect()
}

/// The run of the open files, and the whole seconds of each of its parts.
pub fn open_seconds(recording: &Path) -> ([u8; 16], BTreeMap<u32, usize>) {
    let mut run = [0; 16];
    let mut seconds = BTreeMap::new();
    for (name, file_run, part) in open_names(recording) {
        let file = std::fs::File::open(recording.join("open").join(name)).unwrap();
        let mut decoded = DecodedFile::new();
        OpenFileReader::new().read(&file, &mut decoded);
        run = file_run;
        seconds.insert(part, decoded.seconds.len());
    }
    (run, seconds)
}
