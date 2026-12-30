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
