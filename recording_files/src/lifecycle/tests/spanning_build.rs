//! A build that runs on over several passes, as one that rests to add little to any minute does.
use std::path::Path;

use super::{
    MORNING, Mac, Process, Scratch, day_places, extension, hour_places, minute_files, mode_set,
    names, no_steps, period_set, recording_path, run, seconds,
};
use crate::lifecycle::harness::column_damaged;
use crate::lifecycle::held_build::{Builds, HeldBuild, Hold};
use crate::period::Period;

/// A recording process whose builds run on while `hold` holds them.
struct Spanning {
    process: Process<HeldBuild>,
    hold: Hold,
    mac: Mac,
    /// The tick the next second is of.
    tick: u64,
}

impl Spanning {
    /// Starts the process at 10:00, with no build held.
    fn started(path: &Path) -> Self {
        let mac = Mac::booted_at(MORNING);
        let hold = Hold::default();
        let builder = HeldBuild::new(&hold);
        Self {
            process: Process::start_with_builder(path, &mac, run(1), builder, &mut no_steps)
                .unwrap(),
            hold,
            mac,
            tick: 0,
        }
    }

    /// Appends a second and lets 30 s pass, `count` times.
    fn record(&mut self, count: u64) {
        seconds(&mut self.process, &mut self.mac, self.tick, count, 30);
        self.tick += count;
    }

    /// Records two seconds from `wall` on the wall clock, set back for them, then two at its right
    /// time, which close the minute the first two are in.
    fn record_at(&mut self, wall: u64) {
        let back_s = i64::try_from(self.mac.wall_ns / 1_000_000_000 - wall).unwrap();
        self.mac.step_wall(-back_s);
        self.record(2);
        self.mac.step_wall(back_s);
        self.record(2);
    }

    /// Records two seconds each of 10:00 and 11:00, and of the next day, early enough that no
    /// minute is a day old and let go of.
    fn day_ended(&mut self) {
        self.record(2);
        self.mac.wait(3_600);
        self.record(2);
        self.mac.wait(16 * 3_600);
        self.record(2);
    }

    fn pass(&mut self) {
        self.process
            .sealer
            .pass(&self.mac.reading(), &mut no_steps)
            .unwrap();
    }

    fn pass_last(&mut self) {
        self.process.appender.end();
        self.process
            .sealer
            .pass_last(&self.mac.reading(), &mut no_steps)
            .unwrap();
    }

    /// Records the minute 10:01 and two seconds of 11:01, and starts the build of 10:00's file,
    /// which `hold` then holds.
    fn hour_under_way(&mut self) {
        self.record(2);
        self.mac.wait(3_600);
        self.record(2);
        self.hold.set(Builds::RunOn(Period::Hour));
        self.pass();
        assert!(self.process.sealer.building());
    }
}

/// How many files of `kind` the recording's first day has.
fn day_files(path: &Path, kind: &str) -> usize {
    let mut files = names(&path.join("2026-12-01"));
    files.retain(|name| extension(name) == kind);
    files.len()
}

/// The names in `open/` of the files a build has not finished.
fn temporaries(path: &Path) -> Vec<String> {
    let mut temporaries = names(&path.join("open"));
    temporaries.retain(|name| extension(name) == "tmp");
    temporaries
}

#[test]
fn passes_go_on_sealing_minutes_while_an_hour_is_built() {
    // Goal: a build that takes many minutes keeps no minute from its file and no file from a
    // reader, and its hour's file comes once it ends (docs/recording-format.md, Building one).
    // Method: hold the build of 10:00 while three minutes of 11:00 are recorded, two of which
    // close, pass, and then let it end.
    let scratch = Scratch::new("spanning-seals");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    spanning.hour_under_way();
    spanning.record(4);

    spanning.pass();
    let meanwhile = (minute_files(&path).len(), hour_places(&path));
    spanning.hold.set(Builds::End);
    spanning.pass();

    assert_eq!(meanwhile, (3, None));
    assert_eq!(hour_places(&path), Some(1 << 1));
    assert!(!spanning.process.sealer.building());
}

#[test]
fn a_minute_sealed_into_the_hour_under_build_is_in_its_file() {
    // Goal: a build whose hour gains a minute starts again, since the file it was writing would
    // lack that minute for good (docs/recording-format.md, Which hours get a file).
    // Method: hold the build of 10:00, record a minute of 10:20 with the wall clock set back,
    // and pass twice, letting the builds end at the second.
    let scratch = Scratch::new("spanning-late-minute");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    spanning.hour_under_way();
    spanning.record_at(MORNING + 1_200);

    spanning.pass();
    spanning.hold.set(Builds::End);
    spanning.pass();

    assert_eq!(hour_places(&path), Some(1 << 1 | 1 << 20));
}

#[test]
fn a_day_under_build_whose_hour_gains_a_minute_starts_again() {
    // Goal: no day file stands for an hour without one of its minutes, which a reader of the day
    // would miss (docs/recording-format.md, Which hours get a file).
    // Method: build 10:00 and 11:00, let the day end and hold its build, record a minute of 11:20
    // with the wall clock set back, and hold the build of that hour in place of the day's for a
    // pass before letting both end.
    let scratch = Scratch::new("spanning-late-hour");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    period_set(&path, 7 * 86_400);
    spanning.day_ended();
    spanning.hold.set(Builds::RunOn(Period::Day));
    spanning.pass();
    spanning.pass();
    assert!(spanning.process.sealer.building());
    spanning.record_at(MORNING + 4_800);

    spanning.hold.set(Builds::RunOn(Period::Hour));
    spanning.pass();
    let meanwhile = day_places(&path);
    spanning.hold.set(Builds::End);
    spanning.pass();

    assert_eq!(meanwhile, None);
    assert_eq!(day_places(&path), Some(1 << 10 | 1 << 11));
}

/// A process in `path`, under a period of two days, whose day of 10:00 and 11:00 has ended and has
/// its file on its way, held where `builds` holds it. The next pass finds 10:00 expired.
fn first_hour_expired(path: &Path, builds: Builds) -> Spanning {
    let mut spanning = Spanning::started(path);
    period_set(path, 2 * 86_400);
    spanning.day_ended();
    spanning.hold.set(builds);
    spanning.pass();
    spanning.pass();
    let half_past_ten = (MORNING + 2 * 86_400 + 1_800) * 1_000_000_000;
    spanning
        .mac
        .wait((half_past_ten - spanning.mac.wall_ns) / 1_000_000_000);
    spanning
}

#[test]
fn a_day_under_build_whose_hour_expires_starts_again_without_it() {
    // Goal: no day file keeps an hour that the period deleted, which a longer period would bring
    // back (docs/recording-format.md, Retention).
    // Method: hold a day's build until its first hour expires, and let the builds end in the pass
    // that deletes the hour.
    let scratch = Scratch::new("spanning-hour-expired");
    let path = recording_path(&scratch.0);
    let mut spanning = first_hour_expired(&path, Builds::RunOn(Period::Day));
    assert!(spanning.process.sealer.building());

    spanning.hold.set(Builds::End);
    spanning.pass();

    assert_eq!(day_places(&path), Some(1 << 11));
}

#[test]
fn a_days_file_goes_with_the_first_of_its_hours() {
    // Goal: as for a build, a day's file keeps no hour that the period deleted.
    // Method: build a day's file, and pass once the day's first hour has expired.
    let scratch = Scratch::new("spanning-day-goes");
    let path = recording_path(&scratch.0);
    let mut spanning = first_hour_expired(&path, Builds::End);
    let before = (day_places(&path), day_files(&path, "hour"));

    spanning.pass();

    assert_eq!(before, (Some(1 << 10 | 1 << 11), 2));
    assert_eq!((day_places(&path), day_files(&path, "hour")), (None, 1));
}

#[test]
fn an_hour_stays_while_its_days_file_cannot_be_deleted() {
    // Goal: a pass that cannot delete a day's file tries again at the next, which an hour deleted
    // without it would never have it do, since the hour's file is what tells it to.
    // Method: put a directory where a day's file was, which no unlink deletes, and pass once the
    // day's first hour has expired. Take the directory away and pass again.
    let scratch = Scratch::new("spanning-day-stays");
    let path = recording_path(&scratch.0);
    let mut spanning = first_hour_expired(&path, Builds::End);
    let day = path.join("2026-12-01");
    let file = names(&day)
        .into_iter()
        .find(|name| extension(name) == "day");
    let file = day.join(file.unwrap());
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();

    spanning.pass();
    let refused = day_files(&path, "hour");
    std::fs::remove_dir(&file).unwrap();
    spanning.pass();

    assert_eq!((refused, day_files(&path, "hour")), (2, 1));
}

#[test]
fn a_day_under_build_whose_hour_file_is_damaged_starts_again() {
    // Goal: no day file is made of an hour file that lost a column while the hour's minutes, which
    // have its readings, are still there.
    // Method: build 10:00 and 11:00, let the day end and hold its build until their minutes are a
    // day old, damage the file of 11:00, which the pass that lets go of its minutes finds, and hold
    // that hour's build in place of the day's for that pass.
    let scratch = Scratch::new("spanning-damaged-hour");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    period_set(&path, 7 * 86_400);
    spanning.day_ended();
    spanning.hold.set(Builds::RunOn(Period::Day));
    spanning.pass();
    spanning.pass();
    assert!(spanning.process.sealer.building());
    let day = path.join("2026-12-01");
    let newest = names(&day)
        .into_iter()
        .rfind(|name| extension(name) == "hour");
    column_damaged(&day.join(newest.unwrap()));
    spanning.mac.wait(86_400);

    spanning.hold.set(Builds::RunOn(Period::Hour));
    spanning.pass();
    let meanwhile = day_places(&path);
    spanning.hold.set(Builds::End);
    spanning.pass();

    assert_eq!(meanwhile, None);
    assert_eq!(day_places(&path), Some(1 << 10 | 1 << 11));
}

#[test]
fn a_build_dropped_after_its_tries_leaves_no_file_behind() {
    // Goal: a build that fails after it wrote some of its file takes no room of the disk.
    // Method: hold the build of 10:00, then have it and each try after it fail, and pass until
    // its three tries are spent.
    let scratch = Scratch::new("spanning-failed");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    spanning.hour_under_way();
    spanning.hold.set(Builds::Fail);

    for _try in 0..3 {
        spanning.pass();
    }

    assert!(!spanning.process.sealer.building());
    assert!(temporaries(&path).is_empty());
}

#[test]
fn a_day_is_built_without_an_hour_whose_new_build_is_dropped() {
    // Goal: a day whose file went as one of its hours was to be written again gets one, though
    // that hour gets none (docs/recording-format.md, Which days get a file).
    // Method: build 10:00, 11:00 and their day, record a minute of 11:20 with the wall clock set
    // back, have every build of the hour fail, and let the day's end.
    let scratch = Scratch::new("spanning-dropped-hour");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    period_set(&path, 7 * 86_400);
    spanning.day_ended();
    for _build in 0..3 {
        spanning.pass();
    }
    let before = day_places(&path);
    spanning.record_at(MORNING + 4_800);
    spanning.hold.set(Builds::Fail);

    for _try in 0..4 {
        spanning.pass();
    }
    let dropped = day_places(&path);
    spanning.hold.set(Builds::End);
    spanning.pass();

    assert_eq!(before, Some(1 << 10 | 1 << 11));
    assert_eq!(dropped, None);
    assert_eq!(day_places(&path), Some(1 << 10));
}

#[test]
fn a_build_whose_hour_expired_leaves_no_file() {
    // Goal: a build never brings back an hour the period no longer keeps.
    // Method: with a period of two hours, hold the build of 10:00 for three hours, and pass.
    let scratch = Scratch::new("spanning-expired");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    period_set(&path, 7_200);
    spanning.hour_under_way();
    spanning.mac.wait(3 * 3_600);

    spanning.pass();

    assert!(!spanning.process.sealer.building());
    assert_eq!(hour_places(&path), None);
    assert!(temporaries(&path).is_empty());
}

#[test]
fn an_expired_hour_whose_minutes_stay_is_not_built_again() {
    // Goal: an hour whose expired minutes cannot be deleted holds up no other hour's build, as one
    // started at each pass and ended at the next would.
    // Method: with a period of two hours, hold the build of 10:00 for three hours, refuse
    // deletions in its day, and pass.
    let scratch = Scratch::new("spanning-expired-kept");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    period_set(&path, 7_200);
    spanning.hour_under_way();
    spanning.mac.wait(3 * 3_600);
    let day = path.join("2026-12-01");
    mode_set(&day, 0o500);

    spanning.pass();
    mode_set(&day, 0o700);

    assert!(!spanning.process.sealer.building());
    assert!(!minute_files(&path).is_empty());
}

#[test]
fn an_expired_day_whose_files_stay_is_not_built_again() {
    // Goal: as for an hour, a day whose expired files cannot be deleted holds up no other build.
    // Method: with a period of two days, build 10:00 and 11:00, let the day end, hold its build for
    // three days, refuse deletions in its directory, and pass.
    let scratch = Scratch::new("spanning-expired-day");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    period_set(&path, 2 * 86_400);
    spanning.day_ended();
    spanning.hold.set(Builds::RunOn(Period::Day));
    spanning.pass();
    spanning.pass();
    assert!(spanning.process.sealer.building());
    spanning.mac.wait(3 * 86_400);
    let day = path.join("2026-12-01");
    mode_set(&day, 0o500);

    spanning.pass();
    mode_set(&day, 0o700);

    assert!(!spanning.process.sealer.building());
    assert!(hour_places(&path).is_some());
}

#[test]
fn a_build_that_cannot_be_put_in_place_leaves_no_file_behind() {
    // Goal: a file that was built whole and cannot be renamed in takes no room of the disk once
    // its tries are spent.
    // Method: let the held build of 10:00 end, refuse changes to its day, and pass until its
    // three tries are spent.
    let scratch = Scratch::new("spanning-unplaced");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    spanning.hour_under_way();
    spanning.hold.set(Builds::End);
    let day = path.join("2026-12-01");
    mode_set(&day, 0o500);

    for _try in 0..3 {
        spanning.pass();
    }
    mode_set(&day, 0o700);

    assert_eq!(hour_places(&path), None);
    assert!(temporaries(&path).is_empty());
}

#[test]
fn an_hour_is_built_from_the_minutes_its_pass_keeps() {
    // Goal: a builder opens its inputs once it runs, so the pass that starts it deletes none of
    // them after, which would fail the build (docs/recording-format.md, Which thread seals).
    // Method: with a period of an hour, record 10:01 and 10:02, and pass once 10:01 has expired
    // and 10:02 has not.
    let scratch = Scratch::new("spanning-deletions");
    let path = recording_path(&scratch.0);
    let mut spanning = Spanning::started(&path);
    period_set(&path, 3_600);
    spanning.record(4);
    spanning.mac.wait(3_540);
    spanning.record(1);

    spanning.pass();

    assert_eq!(minute_files(&path).len(), 1);
    assert_eq!(hour_places(&path), Some(1 << 2));
}

mod at_a_stop {
    use super::*;

    #[test]
    fn a_build_that_has_ended_gets_its_file_in_place() {
        // Goal: a stop throws away no build that is done (docs/recording-format.md, Which thread
        // seals, The stop's pass).
        // Method: hold the build of 10:00 for a pass, let it end, and take the stop's pass.
        let scratch = Scratch::new("spanning-stop-ended");
        let path = recording_path(&scratch.0);
        let mut spanning = Spanning::started(&path);
        spanning.hour_under_way();
        spanning.hold.set(Builds::End);

        spanning.pass_last();

        assert_eq!(hour_places(&path), Some(1 << 1));
    }

    #[test]
    fn a_build_under_way_ends_and_the_next_start_writes_its_file() {
        // Goal: a stop waits for no build and leaves nothing of one, and its hour still gets its
        // file.
        // Method: take the stop's pass while the build of 10:00 is held, and start again.
        let scratch = Scratch::new("spanning-stop-running");
        let path = recording_path(&scratch.0);
        let mut spanning = Spanning::started(&path);
        spanning.hour_under_way();

        spanning.pass_last();
        let stopped = (
            spanning.process.sealer.building(),
            hour_places(&path),
            temporaries(&path),
        );
        let mac = spanning.mac;
        drop(spanning);
        let next = Process::start(&path, &mac, run(2), &mut no_steps);

        next.unwrap();
        assert_eq!(stopped, (false, None, Vec::new()));
        assert_eq!(hour_places(&path), Some(1 << 1));
    }
}
