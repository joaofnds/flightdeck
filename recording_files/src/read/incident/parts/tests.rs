use std::fs;
use std::ops::Range;
use std::path::PathBuf;

use super::Parts;
use crate::ReadError;
use crate::directory::tests::Scratch;
use crate::lifecycle::harness::{Mac, Process, SECOND_NS, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::names::{FileName, date_name, minute_name, name_parse, open_name};
use crate::open_file::DecodedFile;
use crate::read::apps_tests::MORNING;
use crate::second::Second;

mod overflow;

#[test]
fn an_append_leaves_the_parts_listed_before_it_whole() {
    // Goal: what was read of a part stands while the collector writes to it.
    // Method: append a second tick in place, then read the part as it was listed before.
    let mut trial = Trial::one_tick();
    let before = trial.parts();

    trial.append_after(1);
    let after = trial.parts();

    assert_ne!(before, after);
    assert_eq!(after, trial.parts());
    assert!(before.held_by(&after));
    assert!(!after.held_by(&before));
    assert_eq!(trial.decode(&before), Ok(1));
    assert_eq!(trial.decode(&after), Ok(2));
}

#[test]
fn a_part_in_both_listings_is_its_minute_alone() {
    // Goal: what was read as a seal verified the minute stands once the open file is gone.
    // Method: put the open file back beside its minute, as the seal leaves both after its rename.
    let mut trial = Trial::one_tick();
    let saved = fs::read(&trial.open).unwrap();
    trial.seal();

    fs::write(&trial.open, saved).unwrap();
    let both = trial.parts();
    fs::remove_file(&trial.open).unwrap();

    assert_eq!(trial.decode(&both), Ok(1));
    assert_eq!(both, trial.parts());
}

#[test]
fn two_minutes_of_one_part_refuse_the_page() {
    // Copy a sealed minute under the stamp of a later second, as no seal does.
    let mut trial = Trial::one_tick();
    trial.seal();
    let date = date_name(trial.seconds.start / 86_400);
    let day = trial.path.join(date.as_str());
    let minute = fs::read_dir(&day).unwrap().next().unwrap().unwrap();
    let Ok(FileName::Minute {
        wall_minute,
        run,
        part,
        stamp,
    }) = name_parse(date.as_str(), minute.file_name().to_str().unwrap())
    else {
        panic!("the day holds one minute");
    };
    let copy = minute_name(wall_minute, run, part, stamp + 1);
    fs::copy(minute.path(), day.join(copy.as_str())).unwrap();

    let parts = Parts::read(&trial.path, &trial.seconds, None);

    assert_eq!(parts, Err(ReadError::Refused));
}

#[test]
fn replacing_a_file_with_the_same_bytes_invalidates_the_page() {
    // Change the inode after listing while preserving the name, length and every reading.
    let trial = Trial::one_tick();
    let before = trial.parts();
    let copy = trial.path.join("copy");
    fs::copy(&trial.open, &copy).unwrap();

    fs::rename(copy, &trial.open).unwrap();

    assert_eq!(trial.decode(&before), Err(ReadError::Refused));
}

#[test]
fn a_torn_tick_refuses_the_page_until_recovery() {
    // Remove the last byte before listing so the generation stays the same during decode.
    let trial = Trial::one_tick();
    let file = fs::OpenOptions::new()
        .write(true)
        .open(&trial.open)
        .unwrap();
    file.set_len(file.metadata().unwrap().len() - 1).unwrap();

    let read = trial.decode(&trial.parts());

    assert_eq!(read, Err(ReadError::Refused));
}

#[test]
fn a_tick_cut_between_whole_pieces_refuses_the_page() {
    // Keep an intact first tick and only the first whole piece of a large second tick.
    let mut trial = Trial::one_tick();
    let before = usize::try_from(fs::metadata(&trial.open).unwrap().len()).unwrap();
    trial.mac.wait(1);
    let mut second = Second::new();
    second_at(&mut second, &trial.mac, 2, 9_000);
    assert_eq!(trial.run.append(&second), Outcome::Written);
    let bytes = fs::read(&trial.open).unwrap();
    let length = u32::from_le_bytes(bytes[before..before + 4].try_into().unwrap());
    let cut = before + crate::bounds::RECORD_HEAD_BYTES + usize::try_from(length).unwrap();
    assert!(cut < bytes.len());
    fs::write(&trial.open, &bytes[..cut]).unwrap();

    let read = trial.decode(&trial.parts());

    assert_eq!(read, Err(ReadError::Refused));
}

#[test]
fn replacing_an_empty_recording_also_changes_the_generation() {
    // Change the root alone, without changing any file or the retention cutoff.
    let scratch = Scratch::new("incident-empty-root");
    let path = recording_path(&scratch.0);
    fs::create_dir_all(path.join("open")).unwrap();
    let before = Parts::read(&path, &(MORNING..MORNING + 3_600), None).unwrap();

    fs::rename(&path, scratch.0.join("old")).unwrap();
    fs::create_dir_all(path.join("open")).unwrap();
    let after = Parts::read(&path, &(MORNING..MORNING + 3_600), None).unwrap();

    assert_ne!(before, after);
}

#[test]
fn an_hour_is_the_largest_range() {
    // Start late in the day so the largest accepted range crosses a day boundary.
    let scratch = Scratch::new("incident-hour");
    let path = recording_path(&scratch.0);
    fs::create_dir_all(path.join("open")).unwrap();
    let first = MORNING + 13 * 3_600 + 1;

    let allowed = Parts::read(&path, &(first..first + 3_600), None);
    let refused = Parts::read(&path, &(first..first + 3_601), None);

    assert_eq!(allowed.unwrap().len(), 0);
    assert_eq!(refused, Err(ReadError::Refused));
}

struct Trial {
    path: PathBuf,
    open: PathBuf,
    seconds: Range<u64>,
    mac: Mac,
    run: Process,
    _scratch: Scratch,
}

impl Trial {
    fn one_tick() -> Self {
        let scratch = Scratch::new("incident-generation");
        let path = recording_path(&scratch.0);
        let mac = Mac::booted_at(MORNING);
        let first = mac.wall_ns / SECOND_NS;
        let mut run = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        assert_eq!(run.append(&second), Outcome::Written);

        Self {
            open: path
                .join("open")
                .join(open_name(first / 60, run.run, 0).as_str()),
            path,
            seconds: first..first + 2,
            mac,
            run,
            _scratch: scratch,
        }
    }

    fn append_after(&mut self, seconds: u64) {
        self.mac.wait(seconds);
        let mut second = Second::new();
        second_at(&mut second, &self.mac, 2, 1);
        assert_eq!(self.run.append(&second), Outcome::Written);
    }

    /// Ends the minute of the first tick and seals it.
    fn seal(&mut self) {
        self.append_after(60);
        let sealed = self.run.sealer.pass(&self.mac.reading(), &mut no_steps);
        sealed.unwrap();
        assert!(!self.open.exists());
    }

    fn parts(&self) -> Parts {
        Parts::read(&self.path, &self.seconds, None).unwrap()
    }

    /// Decodes the first of `parts` and counts its seconds.
    fn decode(&self, parts: &Parts) -> Result<usize, ReadError> {
        let mut file = DecodedFile::new();
        parts.decode(&self.path, 0, &mut super::Decoder::new(), &mut file)?;
        Ok(file.seconds.len())
    }
}
