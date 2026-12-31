use super::quiet_child::QuietChild;
use super::saved::{grants, now, reopen};
use super::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Scans one child at the given ticks and reads the file under its number back from the archive.
struct Scans {
    root: PathBuf,
    identity: ProcessIdentity,
    pending: PendingScans<1>,
    seen: Vec<(Place, u64)>,
}

impl Scans {
    fn new(root: PathBuf, store: Store, child: &mut QuietChild) -> Self {
        let identity = target(Timebase::read().unwrap(), child.child()).unwrap();
        let (run, _) = sample_enrolled(&[], 1);
        Self {
            root,
            identity,
            pending: PendingScans::eligible([store], run, 1).unwrap(),
            seen: Vec::new(),
        }
    }

    fn scan(&mut self, count: usize) {
        for _ in 0..count {
            self.wait_out_the_turn();
            let tick = crate::u64_from_usize(self.seen.len()) + 1;
            let (position, sample) = sample_enrolled(&[Ok(self.identity)], tick);
            self.pending.observe(&sample).unwrap();
            self.pending.confirm(position, &sample).unwrap();
            let place = place_of(position, &sample).unwrap();
            self.seen.push((place, sample.tick.continuous_ns));
        }
    }

    /// Sends a tick the recorder has appended, with the count of the child's calls it read.
    #[cfg(feature = "process-history")]
    fn send(&mut self, unix_syscalls: i32) {
        self.wait_out_the_turn();
        let sample = self.sample(1);
        self.send_sample(&sample, unix_syscalls);
    }

    /// Samples the tick this many after the last one sent.
    #[cfg(feature = "process-history")]
    fn sample(&self, later: u64) -> (AppendPosition, Second) {
        let tick = crate::u64_from_usize(self.seen.len()) + later;
        sample_enrolled(&[Ok(self.identity)], tick)
    }

    #[cfg(feature = "process-history")]
    fn send_sample(&mut self, (position, sample): &(AppendPosition, Second), unix_syscalls: i32) {
        let reading = counted(self.identity.pid, unix_syscalls);
        handoff(&mut self.pending, *position, sample, &[reading]);
        let place = place_of(*position, sample).unwrap();
        self.seen.push((place, sample.tick.continuous_ns));
    }

    /// The bounds of the newest scan.
    #[cfg(feature = "process-history")]
    fn interval(&self) -> Interval {
        let (place, _) = *self.seen.last().unwrap();
        let trial = self.pending.confirmed();
        let reading = trial.report(place, self.identity, Source::Files).unwrap();
        reading.interval
    }

    /// In one second of ten a quiet process has its files read. These tests ask about the others,
    /// so a scan starts only with half a second left before the turn.
    fn wait_out_the_turn(&self) {
        let turn = |at: u64| (at / SECOND_NS + self.identity.unique_id).is_multiple_of(10);
        for _attempt in 0..200 {
            let at = now().continuous_ns;
            if !turn(at) && !turn(at + SECOND_NS / 2) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the turn never ended");
    }

    fn names(self) -> Vec<String> {
        let mut trial = self.pending.finish();
        trial.save(&now(), Source::Files).unwrap();
        trial.stop(&now()).unwrap();
        drop(trial);
        let [mut files, _] = reopen(&self.root);
        let name = |(place, sampled)| {
            let mut found = None;
            files
                .lookup_interval(&now(), place, self.identity, sampled, |number, detail| {
                    if let Detail::File { path, .. } = detail
                        && number == QuietChild::NUMBER
                    {
                        let path = Path::new(std::str::from_utf8(path).unwrap());
                        found = Some(path.file_name().unwrap().to_str().unwrap().to_owned());
                    }
                })
                .unwrap();
            found.unwrap()
        };
        self.seen.into_iter().map(name).collect()
    }
}

#[test]
fn a_quiet_childs_file_stands_from_the_third_scan() {
    // Goal: a process that calls nothing costs no fresh file reads. Method: rename its file from
    // here after the second scan, so only a scan that kept the row can still give the old name.
    let (root, [files, _]) = grants("quiet-stands");
    let mut child = QuietChild::new(&root);
    let mut scans = Scans::new(root, files, &mut child);
    scans.scan(2);
    child.rename_from_outside();

    scans.scan(2);

    assert_eq!(scans.names(), ["first"; 4]);
    child.finish();
}

#[cfg(feature = "process-history")]
#[test]
fn files_stand_on_the_counts_sent_with_the_samples() {
    // Goal: the scanner asks macOS for no count the recorder has read, and a sent count that moved
    // still has the files read. Method: rename the file of a sleeping child after two samples with
    // one count, and send a third with that count and a fourth with another.
    let (root, [files, _]) = grants("quiet-sent");
    let mut child = QuietChild::new(&root);
    let mut scans = Scans::new(root, files, &mut child);
    calls::READS.set(0);
    scans.send(7);
    scans.send(7);
    child.rename_from_outside();

    scans.send(7);
    scans.send(8);

    assert_eq!(calls::READS.get(), 0);
    let expected = ["first", "first", "first", "renamed"];
    assert_eq!(scans.names(), expected);
    child.finish();
}

#[cfg(feature = "process-history")]
#[test]
fn a_reading_of_a_sent_sample_begins_at_its_tick() {
    // Goal: the interval of a reading holds the moment its files were known to stand, which is
    // that of the count. Method: send one sample and ask for the interval of its scan.
    let (root, [files, _]) = grants("quiet-interval");
    let mut child = QuietChild::new(&root);
    let mut scans = Scans::new(root, files, &mut child);

    scans.send(7);

    let (_, sampled) = scans.seen[0];
    assert_eq!(scans.interval().first_ns, sampled);
    assert!(scans.interval().last_ns > sampled);
    child.finish();
}

#[cfg(feature = "process-history")]
#[test]
fn a_tick_sampled_before_the_last_scan_ended_has_the_files_read() {
    // Goal: after a late tick, calls the next count missed keep no file standing, and the archive
    // takes both scans. Method: sample two ticks at once, rename the file of a child whose files
    // stand between their scans, and save.
    let (root, [files, _]) = grants("quiet-overlap");
    let mut child = QuietChild::new(&root);
    let mut scans = Scans::new(root, files, &mut child);
    scans.send(7);
    scans.send(7);
    scans.wait_out_the_turn();
    let [late, next] = [1, 2].map(|later| scans.sample(later));

    scans.send_sample(&late, 7);
    let late = scans.interval();
    child.rename_from_outside();
    scans.send_sample(&next, 7);

    assert!(late.last_ns < scans.interval().first_ns);
    assert_eq!(scans.names(), ["first", "first", "first", "renamed"]);
    child.finish();
}

#[cfg(feature = "process-history")]
#[test]
fn a_tick_sampled_before_a_session_began_is_seen_from_its_own_scan() {
    // Goal: a session that takes over at a renewal cannot reach back into the one before it, whose
    // last scan the archive holds. Method: sample a tick, start a session and send it.
    let (root, [files, _]) = grants("quiet-renewed");
    let mut child = QuietChild::new(&root);
    let identity = target(Timebase::read().unwrap(), child.child()).unwrap();
    let sample = sample_enrolled(&[Ok(identity)], 1);
    let began = now().continuous_ns;
    let mut scans = Scans::new(root, files, &mut child);

    scans.send_sample(&sample, 7);

    assert!(scans.interval().first_ns > began);
    child.finish();
}

#[test]
fn a_recording_of_sockets_alone_counts_no_calls() {
    // Goal: a process costs the count of its calls only where the count can spare a file read.
    // Method: scan one child for its sockets alone.
    let (_root, [files, network]) = grants("quiet-sockets");
    drop(files);
    let mut child = Workload::new();
    let identity = target(Timebase::read().unwrap(), child.child()).unwrap();
    let (run, _) = sample_enrolled(&[], 1);
    let mut scans = PendingScans::eligible([network], run, 1).unwrap();
    let (position, sample) = sample_enrolled(&[Ok(identity)], 1);
    calls::READS.set(0);

    scans.observe(&sample).unwrap();
    scans.confirm(position, &sample).unwrap();

    let place = place_of(position, &sample).unwrap();
    let seen = scans.confirmed().report(place, identity, Source::Network);
    assert!(seen.unwrap().count > 0);
    assert_eq!(calls::READS.get(), 0);
    child.finish();
    scans.finish().stop(&now()).unwrap();
}

#[test]
fn a_file_renamed_before_two_scans_agree_shows_its_new_name() {
    // Goal: nothing stands on one reading of the count. Method: rename the file after one scan.
    let (root, [files, _]) = grants("quiet-second");
    let mut child = QuietChild::new(&root);
    let mut scans = Scans::new(root, files, &mut child);
    scans.scan(1);
    child.rename_from_outside();

    scans.scan(1);

    assert_eq!(scans.names(), ["first", "renamed"]);
    child.finish();
}

#[test]
fn a_file_put_under_the_same_number_shows_at_the_next_scan() {
    // Goal: a kept row never hides a change the process made itself. Method: let the file stand,
    // then have the child open another under its number and scan once.
    let (root, [files, _]) = grants("quiet-replaced");
    let mut child = QuietChild::new(&root);
    let mut scans = Scans::new(root, files, &mut child);
    scans.scan(4);
    child.replace();

    scans.scan(1);

    let expected = ["first", "first", "first", "first", "replacement"];
    assert_eq!(scans.names(), expected);
    child.finish();
}
