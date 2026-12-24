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
    let recovered = OpenFileReader::new().read(&fs::File::open(path).unwrap(), &mut decoded);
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
