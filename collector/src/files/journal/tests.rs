use super::*;
use recording_files::facts::{Facts, facts_encode};
use recording_files::open_file::{DecodedFile, OpenFileReader};
use recording_files::second::{EventKind, PROGRAM_UNREAD, ProcessIdentity, SecondEvent};
use std::fs;

fn recording(name: &str) -> Recording {
    let root = scratch::directory().join(name);
    fs::create_dir(&root).unwrap();
    Recording::create_trial(&root.join("files")).unwrap()
}

fn start(recording: &Recording) -> io::Result<Journal> {
    let mut facts = [0; 64];
    let length = facts_encode(&Facts::default(), &mut facts).unwrap();
    Journal::new(
        recording,
        &AppenderStart {
            retention_offset_ns: 0,
            facts: &facts[..length],
        },
    )
}

fn position(tick: u64) -> AppendPosition {
    AppendPosition {
        run: [3; 16],
        boot: 1,
        tick,
        part: Some(0),
    }
}

fn page() -> Second {
    let mut page = Second::new();
    page.tick.tick = 1;
    page.events.push(SecondEvent {
        number: 1,
        kind: EventKind::Exec,
        identity: ProcessIdentity {
            pid: 24,
            unique_id: 50,
            pid_version: 1,
            start_awake_ns: 0,
        },
        program: PROGRAM_UNREAD,
        exit: None,
    });
    page
}

#[test]
fn a_quiet_tick_and_the_next_event_publish_without_allocating() {
    // Alternate quiet and active ticks on the same writer. Read back the event's only page.
    let recording = recording("journal-reuse");
    let mut journal = start(&recording).unwrap();
    let mut page = page();
    let root = recording.path().join("trial-events");

    let calls = crate::allocator_count::allocator_calls_in(|| {
        journal.publish(position(1), &page.tick, 0, 0).unwrap();
        page.tick.tick = 2;
        journal
            .append(position(2), &page, &|_| unreachable!())
            .unwrap();
        journal.publish(position(2), &page.tick, 1, 1).unwrap();
    });

    assert_eq!(calls, 0);
    let name = open_name(0, [3; 16], 0);
    let quiet = root.join(format!("{}.1.0", name.as_str()));
    assert_eq!(fs::read_dir(quiet).unwrap().count(), 0);
    let path = root.join(format!("{}.2.1/0", name.as_str()));
    let mut decoded = DecodedFile::new();
    let recovered =
        OpenFileReader::new().read_journal(&fs::File::open(path).unwrap(), &mut decoded);
    assert!(!recovered.stopped_early);
    assert_eq!(decoded.tables.ticks, [page.tick]);
    assert_eq!(decoded.events.len(), 1);
    assert_eq!(decoded.events[0].number, 1);
    assert!(!root.join("pending").try_exists().unwrap());
}

#[test]
fn a_short_tail_cannot_hide_missing_events_or_take_another_page() {
    // Give the writer one event then try to publish two or extend the short page.
    let recording = recording("journal-short");
    let mut journal = start(&recording).unwrap();
    let mut page = page();
    journal
        .append(position(1), &page, &|_| unreachable!())
        .unwrap();

    let missing = journal.publish(position(1), &page.tick, 2, 0);
    page.events[0].number = 2;
    let extra = journal.append(position(1), &page, &|_| unreachable!());

    assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(extra.unwrap_err().kind(), io::ErrorKind::InvalidData);
    let root = recording.path().join("trial-events");
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    assert!(root.join("pending/0").exists());
}

#[test]
fn cleanup_never_follows_a_page_link() {
    // Replace a pending page with a symlink before the next writer opens the journal.
    let recording = recording("journal-link");
    let mut journal = start(&recording).unwrap();
    journal
        .append(position(1), &page(), &|_| unreachable!())
        .unwrap();
    drop(journal);
    let path = recording.path().join("trial-events/pending/0");
    let target = recording.path().join("original");
    fs::rename(&path, &target).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();

    let result = start(&recording);

    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::InvalidData));
    assert!(path.is_symlink());
    assert!(target.exists());
}

#[test]
fn a_second_writer_cannot_remove_an_active_page() {
    // Open a second writer using the same recording lock while a page awaits publication.
    let recording = recording("journal-busy");
    let mut journal = start(&recording).unwrap();
    journal
        .append(position(1), &page(), &|_| unreachable!())
        .unwrap();

    let result = start(&recording);

    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::WouldBlock));
    journal.publish(position(1), &page().tick, 1, 0).unwrap();
    drop(journal);
    assert!(start(&recording).is_ok());
}

#[test]
fn a_dropped_journal_frees_its_lock_while_a_copy_of_its_descriptor_stays_open() {
    // Goal: a writer that ends frees the journal for the next one, even while a child process
    // forked just before still holds what it inherited. Method: keep a copy of the locked
    // descriptor, drop the writer and start another.
    let recording = recording("journal-lock-copy");
    let journal = start(&recording).unwrap();
    let copy = journal.root.file().try_clone().unwrap();

    drop(journal);
    let reopened = start(&recording);

    assert!(reopened.is_ok(), "{:?}", reopened.err());
    drop(copy);
}

#[test]
fn consecutive_creations_fit_in_one_disk_block_without_losing_identities() {
    // Cross the four-byte event number boundary in a full page of consecutive creations.
    let recording = recording("journal-creations");
    let mut journal = start(&recording).unwrap();
    let mut page = page();
    let first = page.events[0];
    page.events.clear();
    for index in 0..EVENT_PAGE_EVENTS {
        let mut event = first;
        event.kind = EventKind::Start { coalition: 17 };
        event.number = (1 << 21) - 100 + crate::u64_from_usize(index);
        event.identity.pid += i32::try_from(index).unwrap();
        event.identity.unique_id += crate::u64_from_usize(index);
        page.events.push(event);
    }

    let calls = crate::allocator_count::allocator_calls_in(|| {
        journal
            .append(position(1), &page, &|_| unreachable!())
            .unwrap();
    });
    let bytes = fs::read(recording.path().join("trial-events/pending/0")).unwrap();

    assert_eq!(calls, 0);
    assert!(bytes.len() <= 4096, "{} bytes", bytes.len());
    let mut decoded = DecodedFile::new();
    let recovered = OpenFileReader::new().read_journal(&bytes[..], &mut decoded);
    assert!(!recovered.stopped_early);
    assert_eq!(decoded.events.len(), page.events.len());
    for (event, expected) in decoded.events.iter().zip(&page.events) {
        let process = decoded.tables.processes[crate::usize_from_u32(event.process)];
        assert_eq!(event.number, expected.number);
        assert_eq!(event.kind, 1);
        assert_eq!(event.coalition, 17);
        assert_eq!(process.identity, expected.identity);
    }
}

#[test]
fn the_next_group_first_removes_one_a_full_disk_kept() {
    // Goal: pages the disk had no room even to remove never end up in a later group.
    // Method: leave a whole page and one cut short marked as given up, then publish a tick.
    let recording = recording("journal-kept");
    let mut journal = start(&recording).unwrap();
    let mut page = page();
    journal
        .append(position(1), &page, &|_| unreachable!())
        .unwrap();
    let root = recording.path().join("trial-events");
    fs::write(root.join("pending/1"), b"cut short").unwrap();
    journal.pending.as_mut().unwrap().failed = true;

    page.tick.tick = 2;
    journal
        .append(position(2), &page, &|_| unreachable!())
        .unwrap();
    journal.publish(position(2), &page.tick, 1, 1).unwrap();

    let group = root.join(format!("{}.2.1", open_name(0, [3; 16], 0).as_str()));
    assert_eq!(fs::read_dir(group).unwrap().count(), 1);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn a_group_given_up_cannot_be_published() {
    // Goal: a group that lost a page never reaches a reader, however many events it counts.
    // Method: mark a whole group as given up and publish it with the count it holds.
    let recording = recording("journal-given-up");
    let mut journal = start(&recording).unwrap();
    journal
        .append(position(1), &page(), &|_| unreachable!())
        .unwrap();
    journal.pending.as_mut().unwrap().failed = true;
    let sample = fs::File::create(recording.path().join("sample")).unwrap();

    let published = journal.publish_overflow(0, 1, &sample, recording.trial_directory());

    assert_eq!(published.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn a_failed_page_cannot_be_published_as_an_empty_sweep() {
    // Leave a hole in the event numbers after the page file has been created.
    let recording = recording("journal-hole");
    let mut journal = start(&recording).unwrap();
    let mut page = page();
    page.events.push(SecondEvent {
        number: 3,
        ..page.events[0]
    });

    let append = journal.append(position(1), &page, &|_| unreachable!());
    let publish = journal.publish(position(1), &page.tick, 0, 0);

    assert!(append.is_err());
    assert!(publish.is_err());
    assert!(recording.path().join("trial-events/pending/0").exists());
    drop(journal);
    let _next = start(&recording).unwrap();
    assert!(!recording.path().join("trial-events/pending").exists());
}
