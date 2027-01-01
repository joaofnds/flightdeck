mod after_scan;
pub(super) mod child;
mod confirmed;
mod early;
mod overflow;
mod quiet;
mod quiet_child;
mod rows;
mod saved;
mod selection;
mod workload;

use super::*;
use after_scan::after_scan;
use recording_files::second::{Attribution, PROCESS_READINGS, SecondProcess, Usage};
use std::os::unix::ffi::OsStrExt;
use workload::Workload;

const BOTH: Choices = Choices {
    files: true,
    network: true,
};

#[test]
fn erasing_a_snapshot_preserves_its_neighbours() {
    // Cover an empty slice, unaligned ends and wipes spanning a page.
    for length in (0..=64).chain([16_383, 16_384, 16_385]) {
        let mut bytes = vec![1_u8; length + 2];

        erase(&mut bytes[1..=length]);

        assert_eq!(bytes[0], 1);
        assert!(bytes[1..=length].iter().all(|byte| *byte == 0));
        assert!(bytes[1 + length..].iter().all(|byte| *byte == 1));
    }
}

fn sample(history: &History, tick: u64) -> (AppendPosition, Second) {
    sample_enrolled(history.enrollment(), tick)
}

fn sample_enrolled(
    enrollment: &[Result<ProcessIdentity, Failure>],
    tick: u64,
) -> (AppendPosition, Second) {
    let now = crate::recording::retention_reading(Timebase::read().unwrap()).unwrap();
    let mut second = Second::new();
    second.tick.tick = tick;
    second.tick.wall_ns = now.wall_ns;
    second.tick.continuous_ns = now.continuous_ns;
    for &identity in enrollment.iter().flatten() {
        second.processes.push(SecondProcess {
            identity,
            program: 0,
            attribution: Attribution::App,
            usage: Usage::read([0; PROCESS_READINGS]),
        });
    }
    (
        AppendPosition {
            boot: now.boot,
            run: [3; 16],
            part: Some(0),
            tick,
        },
        second,
    )
}

/// A sweep's reading of `pid` that found it had made this many Unix system calls.
#[cfg(feature = "process-history")]
fn counted(pid: i32, unix_syscalls: i32) -> crate::processes::Process {
    let timebase = Timebase::read().unwrap();
    let own = crate::processes::own_pid().unwrap();
    let mut reading = crate::processes::read(timebase, own).unwrap().unwrap();
    reading.pid = pid;
    reading.task.unix_syscalls = unix_syscalls;
    reading
}

/// Has the scanner read an appended sample as it leaves the recorder's socket.
#[cfg(feature = "process-history")]
fn handoff<const N: usize>(
    scans: &mut PendingScans<N>,
    position: AppendPosition,
    sample: &Second,
    readings: &[crate::processes::Process],
) {
    use stream::{Encoder, Samples};
    let mut bytes = Encoder::buffer();
    Encoder::new(position.boot, None)
        .encode(position, sample, readings, &mut bytes)
        .unwrap();
    let mut samples = Samples::empty();
    let (tick, part) = samples.read(&mut bytes.as_slice()).unwrap().unwrap();
    scans.scan_appended(&tick, part, &samples).unwrap();
}

#[test]
fn a_live_sibling_in_the_same_tick_cannot_inherit_a_childs_grant() {
    // Both children pass the OS ownership check. Only one was enrolled.
    let mut enrolled = Workload::new();
    let mut sibling = Workload::new();
    let mut history = History::new(BOTH, &mut [enrolled.child()]).unwrap();
    let allowed = history.enrollment()[0].unwrap();
    let other = target(history.timebase, sibling.child()).unwrap();
    let (position, second) = sample_enrolled(&[Ok(other), Ok(allowed)], 1);
    let place = place_of(position, &second).unwrap();

    history.record(position, &second);

    for source in [Source::Files, Source::Network] {
        assert!(history.report(place, allowed, source).unwrap().count > 0);
        assert_eq!(history.report(place, other, source), Err(Gap::Missed));
    }
}

#[test]
fn two_live_identities_at_one_pid_leave_a_gap_even_for_an_enrolled_child() {
    // A conflicting row must rule out the first match before any scan.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let (position, mut second) = sample(&history, 1);
    let place = place_of(position, &second).unwrap();
    let identity = history.enrollment()[0].unwrap();
    let mut other = second.processes[0];
    other.identity.unique_id += 1;
    second.processes.push(other);

    history.record(position, &second);

    assert_eq!(
        history.report(place, identity, Source::Files),
        Err(Gap::Missed)
    );
}

#[test]
fn an_unwritten_tick_never_borrows_a_neighbouring_snapshot() {
    // Goal: a dropped second is a gap even when the file stayed open.
    // Method: leave out the part that only a successful append can supply.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let (mut position, second) = sample(&history, 1);
    let place = place_of(position, &second).unwrap();
    position.part = None;
    history.record(position, &second);
    assert_eq!(
        history.report(place, history.enrollment()[0].unwrap(), Source::Files),
        Err(Gap::Missed)
    );
}

fn record(history: &mut History, tick: u64) -> Place {
    let (position, second) = sample(history, tick);
    let calls = crate::allocator_count::allocator_calls_in(|| history.record(position, &second));
    assert_eq!(calls, 0);
    place_of(position, &second).unwrap()
}

fn check_files(
    history: &History,
    child: &Workload,
    place: Place,
    expected: &std::path::Path,
) -> u64 {
    let identity = history
        .enrollment()
        .iter()
        .flatten()
        .find(|row| row.pid == child.pid())
        .unwrap();
    check_file_rows(child, expected, |take| {
        history
            .reveal(place, *identity, Source::Files, take)
            .unwrap()
    })
}

fn check_file_rows(
    child: &Workload,
    expected: &std::path::Path,
    read: impl FnOnce(&mut dyn FnMut(i32, Detail<'_>)) -> Reading,
) -> u64 {
    let mut found = None;
    let mut local_socket = false;
    let report = read(&mut |number, detail| match detail {
        Detail::File { path, inode, .. } => {
            assert!(!path.eq(child.transient_path().as_os_str().as_bytes()));
            if number == child.descriptor() {
                assert!(path.eq(expected.as_os_str().as_bytes()));
                assert!(found.replace(inode).is_none());
            }
        }
        Detail::Local { bound, peer } => {
            local_socket |= peer.is_empty() && bound == child.local_path().as_os_str().as_bytes();
        }
        Detail::Internet { .. } => panic!("a network endpoint reached file history"),
    });
    assert!(local_socket);
    assert!(report.count >= 2);
    found.unwrap()
}

fn check_network(history: &History, child: &Workload, place: Place, other: &Workload) {
    let identity = history
        .enrollment()
        .iter()
        .flatten()
        .find(|row| row.pid == child.pid())
        .unwrap();
    check_network_rows(child, Some(other), |take| {
        history
            .reveal(place, *identity, Source::Network, take)
            .unwrap()
    });
}

fn check_network_rows(
    child: &Workload,
    other: Option<&Workload>,
    read: impl FnOnce(&mut dyn FnMut(i32, Detail<'_>)) -> Reading,
) {
    check_endpoints(child.listener(), child.peer(), other, read);
}

fn check_endpoints(
    address: std::net::SocketAddr,
    connected_peer: std::net::SocketAddr,
    other: Option<&Workload>,
    read: impl FnOnce(&mut dyn FnMut(i32, Detail<'_>)) -> Reading,
) {
    let mut listener = false;
    let mut connected = false;
    let mut client = false;
    let report = read(&mut |_, detail| {
        let Detail::Internet {
            local,
            peer,
            transport,
            state,
        } = detail
        else {
            panic!("a path reached network history")
        };
        if let Some(other) = other {
            assert!(!local.eq(&other.listener()));
        }
        assert_eq!(transport, 6);
        if local == address {
            listener |= peer.is_none() && state == Some(1);
            connected |= peer == Some(connected_peer) && state == Some(4);
        } else {
            client |= local == connected_peer && peer == Some(address) && state == Some(4);
        }
    });
    assert!(listener);
    assert!(connected);
    assert!(client);
    assert_eq!(report.count, 3);
}

#[test]
fn unchanged_lists_share_storage_but_each_observed_tick_has_its_own_report() {
    // Scan on either side of an unwritten tick and check the space used for the held rows.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let identity = history.enrollment()[0].unwrap();
    let first = record(&mut history, 1);
    let (position, second) = sample(&history, 2);
    let missed = place_of(position, &second).unwrap();
    let used = history.files.len() + history.network.len();

    let last = record(&mut history, 3);

    assert_eq!(history.files.len() + history.network.len(), used);
    let compare = |source| {
        let (before, original) = history.held(first, identity, source).unwrap();
        let (after, repeated) = history.held(last, identity, source).unwrap();
        assert!(after.interval.first_ns > before.interval.last_ns);
        assert!(before.count > 0);
        assert_eq!(after.count, before.count);
        assert!(original.eq(repeated));
        assert_eq!(history.report(missed, identity, source), Err(Gap::Missed));
    };
    compare(Source::Files);
    compare(Source::Network);
}

#[test]
fn opening_and_closing_a_file_updates_coverage_even_for_unchanged_sockets() {
    // Add a final descriptor for one scan and compare both lists before, during and after.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let identity = history.enrollment()[0].unwrap();

    let first = record(&mut history, 1);
    child.open_another_file();
    let second = record(&mut history, 2);
    child.close_another_file();
    let third = record(&mut history, 3);

    let [(before, files), (during, extended), (after, restored)] =
        [first, second, third].map(|place| history.held(place, identity, Source::Files).unwrap());
    assert_eq!(during.count, before.count + 1);
    assert!(extended.starts_with(files));
    assert_eq!(after.count, before.count);
    assert!(restored.eq(files));
    let [(before, original), (during, repeated), (after, last)] =
        [first, second, third].map(|place| history.held(place, identity, Source::Network).unwrap());
    assert!(original.eq(repeated));
    assert!(original.eq(last));
    assert_eq!(during.coverage.listed, before.coverage.listed + 1);
    assert_eq!(after.coverage, before.coverage);
}

#[test]
fn a_failed_final_check_withholds_a_repeat_and_keeps_the_verified_hold() {
    // Refuse the identity check after scanning the same file and socket rows again.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let identity = history.enrollment()[0].unwrap();
    let first = record(&mut history, 1);
    let (position, second) = sample(&history, 2);
    let failed = place_of(position, &second).unwrap();
    let mut checks = [Ok(()), Err(Failure::Denied)].into_iter();

    history.capture(failed, identity, second.tick.continuous_ns, |_| {
        checks.next().unwrap()
    });

    let sources = [Source::Files, Source::Network];
    assert_eq!(
        sources.map(|source| history.report(failed, identity, source)),
        [Err(Gap::Failed(Failure::Denied)); 2]
    );
    check_files(&history, &child, first, child.path());
    check_network_rows(&child, None, |take| {
        history
            .reveal(first, identity, Source::Network, take)
            .unwrap()
    });
}

#[test]
fn holds_keep_the_actual_files_and_sockets_after_both_children_exit() {
    // Goal: neither a reused number nor a simultaneous transfer changes an earlier hold.
    // Method: rename without closing, then reuse twice between snapshots. Reap both before looking.
    let mut child = Workload::new();
    let mut copy = Workload::copy();
    let mut history = History::new(BOTH, &mut [child.child(), copy.child()]).unwrap();
    let original = child.path().to_owned();
    let first = record(&mut history, 1);
    child.rename();
    let renamed = child.path().to_owned();
    let second = record(&mut history, 2);
    child.replace();
    let third = record(&mut history, 3);
    child.finish();
    copy.finish();

    let inode = check_files(&history, &child, first, &original);
    assert_eq!(check_files(&history, &child, second, &renamed), inode);
    assert_ne!(check_files(&history, &child, third, child.path()), inode);
    for place in [first, second, third] {
        check_files(&history, &copy, place, copy.path());
        check_network(&history, &child, place, &copy);
        check_network(&history, &copy, place, &child);
    }
}

#[test]
fn an_incident_row_selects_the_same_snapshot_after_the_worker_exits() {
    // Goal: a held process can still show the file it opened even after the process is gone.
    // Method: read the actual place and identity back through the desktop's incident reader.
    use model::programs::Program;
    use recording_files::apps::KeyKind;
    use recording_files::facts::{Facts, facts_encode};
    use recording_files::lifecycle::{Appender, AppenderStart, Outcome, Run, Shared};
    use recording_files::read::incident::{Incident, Selection};
    let mut child = Workload::new();
    let (root, recording, stores) = saved::with_recording("descriptor-history");
    let mut trial = Trial::new(stores, &mut [child.child()]).unwrap();
    let identity = trial.enrollment()[0].unwrap();
    let path = root.join("files");
    let run = Run {
        boot: saved::now().boot,
        identity: [7; 16],
        shared: Shared::new(),
    };
    let mut facts = [0; 64];
    let length = facts_encode(&Facts::default(), &mut facts).unwrap();
    let start = AppenderStart {
        retention_offset_ns: 0,
        facts: &facts[..length],
    };
    let mut appender = Appender::new(&recording, run, &start).unwrap();
    let (_, second) = sample_enrolled(trial.enrollment(), 1);
    let name = b"controlled";
    let outcome = appender.append(&second, |_| Program {
        executable_name: name,
        app_path: None,
    });
    assert_eq!(outcome, Outcome::Written);
    let position = appender.position(1);
    trial.record(position, &second);
    child.finish();
    appender.end();
    trial.save(&saved::now(), Source::Files).unwrap();
    trial.save(&saved::now(), Source::Network).unwrap();
    trial.stop(&saved::now()).unwrap();
    drop(trial);

    let place = place_of(position, &second).unwrap();
    let wall = place.name().wall_second;
    let selection = Selection {
        kind: KeyKind::Executable,
        app: name,
        executable: name,
        seconds: wall..wall + 1,
        held: Some(place.name()),
    };
    let page = Incident::for_process(&path, selection, place.boot, &identity)
        .unwrap()
        .page()
        .unwrap();
    assert!(page.continuation.is_none());
    assert_eq!(page.rows.len(), 1);
    let row = &page.rows[0];
    assert_eq!(row.identity, identity);
    saved::check_held(&root, &child, row);
    check_ordinary_recording(&path, &child);
}

// A positive control proves that the bytes inspected belong to the
// tick we just held. The ordinary row must carry none of its resources.
fn check_ordinary_recording(path: &std::path::Path, child: &Workload) {
    use std::io::Read;
    let mut entries = std::fs::read_dir(path.join("open")).unwrap();
    let file = entries.next().unwrap().unwrap().path();
    assert!(entries.next().is_none());
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .unwrap()
        .take(65_537)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(bytes.len() <= 65_536);
    let contains = |value: &[u8]| bytes.windows(value.len()).any(|part| part == value);
    assert!(contains(b"controlled"));
    assert!(!contains(child.path().as_os_str().as_bytes()));
    assert!(!contains(child.local_path().as_os_str().as_bytes()));
    assert!(!contains(child.listener().to_string().as_bytes()));
    assert!(!contains(child.peer().to_string().as_bytes()));
}

#[test]
fn an_identity_change_or_refusal_discards_both_lists() {
    // Goal: no unverified detail survives, even if permission is lost during the scan.
    // Method: refuse the first check, then only the second check, then replace the identity.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let identity = history.enrollment()[0].unwrap();
    for (tick, failure) in [
        (1, Failure::Denied),
        (2, Failure::Denied),
        (3, Failure::Changed),
    ] {
        let (position, second) = sample(&history, tick);
        let place = place_of(position, &second).unwrap();
        let mut checks = 0;
        history.capture(place, identity, second.tick.continuous_ns, |observed| {
            checks += 1;
            if tick > 1 && checks == 1 {
                verify(observed)
            } else {
                Err(failure)
            }
        });
        assert_eq!(checks, if tick == 1 { 1 } else { 2 });
        assert!(history.files.is_empty());
        assert!(history.network.is_empty());
        for source in [Source::Files, Source::Network] {
            let result = history.reveal(place, identity, source, |_, _| panic!("unverified"));
            assert_eq!(result, Err(Gap::Failed(failure)));
        }
    }
}

#[test]
fn the_two_choices_admit_only_their_own_rows() {
    // Goal: even a known child cannot reveal a source that was off at capture.
    // Method: ask for each source at a held tick for all four grant combinations.
    let mut child = Workload::new();
    let both = History::new(BOTH, &mut [child.child()]).unwrap();
    for (files, network) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut history = History::new(Choices { files, network }, &mut [child.child()]).unwrap();
        let place = record(&mut history, 1);
        for (source, enabled) in [(Source::Files, files), (Source::Network, network)] {
            let report = history.report(place, both.enrollment()[0].unwrap(), source);
            if enabled {
                assert!(report.unwrap().count > 0);
            } else {
                assert_eq!(report, Err(Gap::Off));
            }
        }
        assert_eq!(!history.files.is_empty(), files);
        assert_eq!(!history.network.is_empty(), network);
    }
}

#[test]
fn revoking_endpoints_ends_the_current_reveal_and_leaves_files_readable() {
    // Revoke on the first of three endpoints, then revisit the same hold for each source.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let place = record(&mut history, 1);
    let identity = history.enrollment()[0].unwrap();
    let control = history.control();
    let mut delivered = 0;

    let result = history.reveal(place, identity, Source::Network, |_, _| {
        delivered += 1;
        control.revoke(Source::Network);
    });

    assert_eq!(delivered, 1);
    assert_eq!(result, Err(Gap::Off));
    assert_eq!(
        history.report(place, identity, Source::Network),
        Err(Gap::Off)
    );
    let calls = crate::allocator_count::allocator_calls_in(|| history.maintain());
    assert_eq!(calls, 0);
    assert!(history.network.is_empty());
    check_files(&history, &child, place, child.path());
}

#[test]
fn revoking_files_during_a_scan_suppresses_remaining_paths_only() {
    // Withdraw access at the first path from a child with files and a local socket.
    let child = Workload::new();
    let control = Control::new(BOTH);
    let mut scanner = native::Scanner::new();
    let mut paths = 0;
    let mut endpoints = 0;

    scanner
        .scan(child.pid(), &control, &[], |_, detail| match detail {
            Detail::Internet { .. } => endpoints += 1,
            Detail::File { .. } | Detail::Local { .. } => {
                paths += 1;
                control.revoke(Source::Files);
            }
        })
        .unwrap();

    assert_eq!(paths, 1);
    assert_eq!(endpoints, 3);
}

#[test]
fn revocation_at_the_last_identity_check_erases_pending_and_held_files() {
    // Withdraw access after scanning the second tick and keep the endpoints at all three.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let first = record(&mut history, 1);
    let identity = history.enrollment()[0].unwrap();

    let pending = after_scan(&mut history, 2, |control| control.revoke(Source::Files));
    assert!(history.files.is_empty());
    let next = record(&mut history, 3);

    assert!(history.files.is_empty());
    let places = [first, pending, next];
    let files = places.map(|place| history.report(place, identity, Source::Files));
    let network = places.map(|place| {
        history
            .report(place, identity, Source::Network)
            .unwrap()
            .count
    });
    assert_eq!(files, [Err(Gap::Off); 3]);
    assert_eq!(network, [3; 3]);
}

#[test]
fn stopping_discards_the_pending_scan_and_preserves_earlier_holds() {
    // Stop after a scan and ask for the preceding, pending and following ticks.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let first = record(&mut history, 1);
    let identity = history.enrollment()[0].unwrap();

    let pending = after_scan(&mut history, 2, Control::stop);
    let next = record(&mut history, 3);

    check_files(&history, &child, first, child.path());
    assert_eq!(
        history
            .report(first, identity, Source::Network)
            .unwrap()
            .count,
        3
    );
    let sources = [Source::Files, Source::Network];
    assert_eq!(
        sources.map(|source| history.report(pending, identity, source)),
        [Err(Gap::Missed); 2]
    );
    assert_eq!(
        sources.map(|source| history.report(next, identity, source)),
        [Err(Gap::Missed); 2]
    );
}

#[test]
fn maintenance_expires_both_sources_at_ten_minutes_even_after_stop() {
    // Let the stopped trial reach the cutoff without another sample or a request to read.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let place = record(&mut history, 1);
    let identity = history.enrollment()[0].unwrap();
    history.control().stop();
    let cutoff = history.began.unwrap() + 600 * SECOND_NS;
    history.maintain_at(Some(cutoff - 1));
    check_files(&history, &child, place, child.path());

    history.maintain_at(Some(cutoff));

    assert!(history.files.is_empty());
    assert!(history.network.is_empty());
    assert_eq!(
        history.report(place, identity, Source::Files),
        Err(Gap::Expired)
    );
    assert_eq!(
        history.report(place, identity, Source::Network),
        Err(Gap::Expired)
    );
}

#[test]
fn a_fresh_grant_cannot_recover_a_revoked_hold_or_its_pending_sample() {
    // Keep the child alive, re-enroll it and replay the old append under the new grant.
    let mut child = Workload::new();
    let mut original = History::new(BOTH, &mut [child.child()]).unwrap();
    let (position, second) = sample(&original, 1);
    let place = place_of(position, &second).unwrap();
    original.record(position, &second);
    let identity = original.enrollment()[0].unwrap();
    original.control().revoke(Source::Files);
    let mut fresh = History::new(BOTH, &mut [child.child()]).unwrap();

    fresh.record(position, &second);
    let next = record(&mut fresh, 2);

    assert_eq!(
        original.report(place, identity, Source::Files),
        Err(Gap::Off)
    );
    assert_eq!(
        fresh.report(place, identity, Source::Files),
        Err(Gap::Missed)
    );
    check_files(&fresh, &child, next, child.path());
}

#[test]
fn a_missing_process_cannot_be_backfilled_by_replaying_a_tick() {
    // Goal: a new process or image at the same PID cannot claim an old observation.
    // Method: change the creation, replay the tick, then try the right process on the next tick.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let (position, mut second) = sample(&history, 1);
    let place = place_of(position, &second).unwrap();
    let identity = history.enrollment()[0].unwrap();
    second.processes[0].identity.unique_id += 1;
    history.record(position, &second);
    second.processes[0].identity = identity;
    history.record(position, &second);
    assert_eq!(
        history.report(place, identity, Source::Files),
        Err(Gap::Missed)
    );
    let next = record(&mut history, 2);
    assert!(history.report(next, identity, Source::Files).is_ok());
    let other = ProcessIdentity {
        pid_version: identity.pid_version + 1,
        ..identity
    };
    assert_eq!(history.report(next, other, Source::Files), Err(Gap::Missed));
    let other_boot = Place {
        boot: next.boot ^ 1,
        ..next
    };
    assert_eq!(
        history.report(other_boot, identity, Source::Files),
        Err(Gap::Missed)
    );
}

#[test]
fn unchanged_lists_stay_readable_when_neither_source_has_space_left() {
    // Fill both buffers after the first scan, then reveal both observations after exit.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let identity = history.enrollment()[0].unwrap();
    let first = record(&mut history, 1);
    history.files.resize(BYTES, 0);
    history.network.resize(BYTES, 0);

    let second = record(&mut history, 2);
    child.finish();

    let inode = check_files(&history, &child, first, child.path());
    assert_eq!(check_files(&history, &child, second, child.path()), inode);
    check_network_rows(&child, None, |take| {
        history
            .reveal(second, identity, Source::Network, take)
            .unwrap()
    });
}

#[test]
fn a_full_file_snapshot_preserves_the_earlier_hold_and_the_current_endpoints() {
    // Goal: no source lends the other its remaining space or retains a partial result.
    // Method: rename the file and leave enough space for only one small row.
    let mut child = Workload::new();
    let mut history = History::new(BOTH, &mut [child.child()]).unwrap();
    let original = child.path().to_owned();
    let first = record(&mut history, 1);
    child.rename();
    history.files.resize(BYTES - 64, 0);

    let second = record(&mut history, 2);

    let identity = history.enrollment()[0].unwrap();
    assert_eq!(history.files.len(), BYTES - 64);
    assert_eq!(
        history.report(second, identity, Source::Files),
        Err(Gap::Full)
    );
    assert_eq!(
        history
            .report(second, identity, Source::Network)
            .unwrap()
            .count,
        3
    );
    check_files(&history, &child, first, &original);
}

#[test]
fn one_reaped_child_cannot_prevent_a_siblings_history() {
    // Goal: a refused enrollment cannot stop observation of the other children.
    // Method: reap one child before enrollment, then read the other one's descriptors.
    let mut gone = Workload::new();
    let mut live = Workload::new();
    gone.finish();
    let mut history = History::new(BOTH, &mut [gone.child(), live.child()]).unwrap();
    assert_eq!(history.enrollment()[0], Err(Failure::Gone));
    let place = record(&mut history, 1);
    check_files(&history, &live, place, live.path());
}
