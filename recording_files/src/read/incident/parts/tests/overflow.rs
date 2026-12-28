use super::{Outcome, PathBuf, ReadError, SECOND_NS, Second, Trial, fs, no_steps, second_at};
use crate::apps::KeyKind;
use crate::bounds::SECOND_EVENTS_MAX;
use crate::lifecycle::harness::programs;
use crate::open_file::{JournalPageWriter, OpenHeader};
use crate::read::ReadingName;
use crate::read::incident::search::search;
use crate::read::incident::{Incident, Record, Selection};
use crate::second::{EventKind, ExitNoticed, ProcessIdentity, SecondEvent, USER_NS};

const BEFORE: u64 = 4_294_967_296;
const TOTAL: usize = SECOND_EVENTS_MAX + 1;

#[test]
fn an_unpublished_overflow_cannot_pass_as_a_complete_search() {
    // Crash between appending a full prefix and renaming its pages.
    let (mut trial, group) = publish(0);
    fs::rename(group, trial.path.join("events/pending")).unwrap();
    assert_eq!(exits(&trial), Err(ReadError::Refused));
    seal(&mut trial);
    assert!(matches!(
        search(
            &trial.path,
            trial.seconds.clone(),
            Some(held(&trial)),
            None,
            "99",
            || false
        ),
        Err(ReadError::Refused)
    ));
}

#[test]
fn a_whole_group_cannot_claim_fewer_events_than_the_sample_reported() {
    // The sample saw two more exits, but the complete page set adds only one.
    let (trial, _) = publish_with(0, 1, |second, _| second.machine[0].value = 2);
    assert_eq!(exits(&trial), Err(ReadError::Refused));
}

#[test]
fn a_hold_gets_the_inline_exit_and_the_overflow_exit_once_each() {
    // Both exits share the page that crosses the inline boundary.
    let (trial, _) = publish(0);

    let exits = exits(&trial).unwrap();

    assert_eq!(exits, [BEFORE + 20_736, BEFORE + 20_737]);
}

#[test]
fn a_watch_only_in_the_overflow_ends_the_selected_lifetime_after_sealing() {
    // Goal: a reaped child's exit survives even when it falls beyond the inline prefix.
    // Method: name the child in the first event and put the watch in the last journal page.
    use crate::read::incident::watched_tests::{focused, tool, unidentified_exit};
    let start = event(1, 99, EventKind::Start { coalition: 0 });
    let (mut trial, _) = publish_with(0, 1, |second, last| {
        second.events[0] = start;
        *last = SecondEvent {
            number: last.number,
            ..unidentified_exit(99, 99)
        };
    });
    seal(&mut trial);

    let page = focused(&trial.path, tool(trial.seconds.clone()), &start.identity);

    let work = page.lifetime.unwrap();
    assert!(work.exited);
    assert!(!work.conflict);
    assert_eq!(work.exit_awake_ns, None);
    assert_eq!(work.user.lifetime_ns, None);
    assert_eq!(work.system.lifetime_ns, None);
}

#[test]
fn a_sealed_sample_still_names_a_job_seen_only_in_the_overflow() {
    // Seal the ordinary part, then find the creation named only by the last event.
    let (mut trial, _) = publish(0);
    seal(&mut trial);

    let found = search(
        &trial.path,
        trial.seconds.clone(),
        Some(held(&trial)),
        None,
        "99",
        || false,
    )
    .unwrap()
    .unwrap();

    assert_eq!(found.members.len(), 1);
    assert_eq!(found.members[0].identity.pid, 99);
}

#[test]
fn an_overflow_exit_precedes_the_next_ticks_inline_exit() {
    // An overflow closes the current part before the next tick.
    let (mut trial, _) = publish(0);
    let _sample = trial.run.appender.event_sample(2).unwrap();
    append_next_exit(&mut trial);

    let exits = selected_exits(&trial, None).unwrap();

    assert_eq!(exits, [BEFORE + 20_736, BEFORE + 20_737, BEFORE + 20_738]);
}

#[test]
fn journal_pages_cannot_retire_a_live_process_between_two_samples() {
    // At 9 ns the last process ranks 129th. Its next 2 ns put it in first place.
    let (mut trial, _) = publish_with(0, 129, |second, _| {
        for row in &mut second.processes {
            row.usage.values[USER_NS] = if row.identity.pid == 129 { 9 } else { 10 };
        }
    });
    let _sample = trial.run.appender.event_sample(2).unwrap();
    trial.mac.wait(1);
    let mut next = Second::new();
    second_at(&mut next, &trial.mac, 3, 129);
    for row in &mut next.processes {
        row.usage.values[USER_NS] = if row.identity.pid == 129 { 2 } else { 0 };
    }
    assert_eq!(trial.run.append(&next), Outcome::Written);
    let seconds = trial.seconds.start + 1..trial.seconds.end + 1;

    let found = search(&trial.path, seconds, None, None, "tool", || false)
        .unwrap()
        .unwrap();

    assert!(found.truncated);
    assert_eq!(found.members[0].identity.pid, 129);
    assert_eq!(found.members[0].cpu_ns, Some(11));
}

#[test]
fn the_journal_preserves_exit_order_across_sealing() {
    // PID 7 exits before PID 2, whose first exec precedes PID 7. A minute
    // stores the events grouped by process, losing this interleaving.
    let (mut trial, _) = publish_with(0, 1, |second, _| {
        second.events[1] = event(2, 7, EventKind::Exit(ExitNoticed::OnExit));
    });
    let before = exits(&trial).unwrap();

    seal(&mut trial);

    assert_eq!(before, [BEFORE + 2, BEFORE + 20_736, BEFORE + 20_737]);
    assert_eq!(exits(&trial).unwrap(), before);
}

#[test]
fn an_overflow_before_the_last_tick_of_a_part_is_refused() {
    // A group on an interior tick would reorder exits within the parent.
    let (mut trial, _) = publish(0);
    append_next_exit(&mut trial);

    assert_eq!(selected_exits(&trial, None), Err(ReadError::Refused));
}

fn seal(trial: &mut Trial) {
    trial.mac.wait(60);
    let mut next = Second::new();
    second_at(&mut next, &trial.mac, 3, 1);
    assert_eq!(trial.run.append(&next), Outcome::Written);
    trial
        .run
        .sealer
        .pass(&trial.mac.reading(), &mut no_steps)
        .unwrap();
    assert!(!trial.open.exists());
}

fn append_next_exit(trial: &mut Trial) {
    trial.mac.wait(1);
    trial.seconds.end += 1;
    let mut next = Second::new();
    second_at(&mut next, &trial.mac, 3, 1);
    next.events
        .push(event(20_738, 3, EventKind::Exit(ExitNoticed::OnExit)));
    assert_eq!(trial.run.append(&next), Outcome::Written);
}

#[test]
fn declaring_a_full_budget_of_pages_does_not_replace_the_missing_pages() {
    // The sample fits alongside the maximum group. Every page must still exist.
    let trial = Trial::one_tick();
    let group = trial
        .path
        .join("events")
        .join(trial.open.file_name().unwrap())
        .join("1.0.16777216");
    fs::create_dir_all(group).unwrap();

    let listed = super::Parts::read(&trial.path, &trial.seconds, None);

    assert_eq!(listed, Err(ReadError::Refused));
}

#[test]
fn an_oversized_page_is_refused_when_listing() {
    // Grow only the logical length, preserving the valid header.
    let (trial, group) = publish(0);
    let page = fs::OpenOptions::new()
        .write(true)
        .open(group.join("5"))
        .unwrap();
    page.set_len(64 * 1024 * 1024).unwrap();

    let listed = super::Parts::read(&trial.path, &trial.seconds, None);

    assert_eq!(listed, Err(ReadError::Refused));
}

#[test]
fn an_empty_journal_keeps_a_full_hours_sample_parts() {
    // Compare the same ordinary recording before and after creating events/.
    let scratch = super::Scratch::new("incident-sparse-events");
    let path = super::recording_path(&scratch.0);
    let seconds = super::MORNING..super::MORNING + 3_600;
    fs::create_dir_all(path.join("open")).unwrap();
    for index in 0..60_u32 {
        let name = super::open_name(seconds.start / 60 + u64::from(index), [3; 16], index);
        fs::write(path.join("open").join(name.as_str()), []).unwrap();
    }
    let before = super::Parts::read(&path, &seconds, None).unwrap();
    fs::create_dir(path.join("events")).unwrap();

    let after = super::Parts::read(&path, &seconds, None).unwrap();

    assert_eq!(before.len(), 60);
    assert_eq!(before, after);
}

#[test]
fn a_missing_prefix_page_refuses_the_tail() {
    // Even a page wholly covered by the inline copy must validate.
    let (trial, group) = publish(0);
    fs::remove_file(group.join("0")).unwrap();

    assert_eq!(exits(&trial), Err(ReadError::Refused));
}

#[test]
fn a_repeated_prefix_page_refuses_the_tail() {
    // Every page is valid by itself, but the second repeats the first numbers.
    let (trial, group) = publish(0);
    fs::copy(group.join("0"), group.join("1")).unwrap();

    assert_eq!(exits(&trial), Err(ReadError::Refused));
}

#[test]
fn renaming_a_group_cannot_hide_a_held_exit() {
    // A held tick selects the parent part before trusting any group name.
    let (trial, group) = publish(0);
    fs::rename(&group, group.with_file_name(format!("3.{BEFORE}.{TOTAL}"))).unwrap();

    assert_eq!(exits(&trial), Err(ReadError::Refused));
}

#[test]
fn a_page_from_a_different_sample_clock_is_refused() {
    // Use a valid page and the right run, part and tick but change the wall time.
    let (trial, _) = publish(1);

    assert_eq!(exits(&trial), Err(ReadError::Refused));
}

#[test]
fn replacing_a_journal_page_invalidates_the_generation() {
    // Replace one page without changing the enclosing sample or the bytes.
    let (trial, group) = publish(0);
    let before = trial.parts();
    let copy = trial.path.join("copy");
    fs::copy(group.join("0"), &copy).unwrap();

    fs::rename(copy, group.join("0")).unwrap();

    assert!(!before.held_by(&trial.parts()));
}

fn held(trial: &Trial) -> ReadingName {
    ReadingName {
        wall_second: trial.seconds.start + 1,
        run: trial.run.run,
        part: 0,
        tick: 2,
    }
}

fn exits(trial: &Trial) -> Result<Vec<u64>, ReadError> {
    selected_exits(trial, Some(held(trial)))
}

fn selected_exits(trial: &Trial, held: Option<ReadingName>) -> Result<Vec<u64>, ReadError> {
    let selection = Selection {
        kind: KeyKind::Bundle,
        app: b"/Applications/Tool.app",
        executable: b"tool",
        seconds: trial.seconds.clone(),
        held,
    };
    let mut incident = Incident::open(&trial.path, selection)?;
    let mut numbers = Vec::new();
    for _ in 0..incident.pages_max() {
        let page = incident.page()?;
        numbers.extend(page.rows.iter().filter_map(|row| match row.record {
            Record::Exit { number, .. } => Some(number),
            Record::Sample { .. } => None,
        }));
        let Some(next) = page.continuation else {
            return Ok(numbers);
        };
        incident = next;
    }
    panic!("incident exceeded its page bound");
}

fn event(number: u64, pid: i32, kind: EventKind) -> SecondEvent {
    SecondEvent {
        number: BEFORE + number,
        identity: ProcessIdentity {
            pid,
            unique_id: u64::try_from(pid).unwrap(),
            pid_version: 1,
            start_awake_ns: 1,
        },
        program: 0,
        kind,
        exit: None,
    }
}

fn publish(skew_ns: u64) -> (Trial, PathBuf) {
    publish_with(skew_ns, 1, |_, _| {})
}

fn publish_with(
    skew_ns: u64,
    processes: i32,
    prepare: impl FnOnce(&mut Second, &mut SecondEvent),
) -> (Trial, PathBuf) {
    let mut trial = Trial::one_tick();
    trial.mac.wait(1);
    let mut second = Second::new();
    second_at(&mut second, &trial.mac, 2, processes);
    second.machine[0].series.reading = crate::machine::code("dropped_exits");
    second.machine[0].value = 1;
    second
        .events
        .extend((1..20_736).map(|number| event(number, 2, EventKind::Exec)));
    let exit = EventKind::Exit(ExitNoticed::OnExit);
    second.events.push(event(20_736, 2, exit));
    let mut last = event(20_737, 99, exit);
    prepare(&mut second, &mut last);
    assert_eq!(trial.run.append(&second), Outcome::Written);

    let group = trial
        .path
        .join("events")
        .join(trial.open.file_name().unwrap())
        .join(format!("2.{BEFORE}.{TOTAL}"));
    fs::create_dir_all(&group).unwrap();
    let header = OpenHeader {
        run: trial.run.run,
        part: 0,
        wall_minute: trial.mac.wall_ns / SECOND_NS / 60,
        boot: trial.mac.boot,
        retention_offset_ns: trial.run.sealer.clock().offset_ns(),
        facts: &[],
    };
    let mut writer = JournalPageWriter::new();
    let mut page = Second::new();
    page.tick = second.tick;
    page.tick.wall_ns += skew_ns;
    second.events.push(last);
    for (index, events) in second.events.chunks(4_096).enumerate() {
        page.events.clear();
        page.events.extend_from_slice(events);
        let mut bytes = Vec::new();
        writer.write(&header, &page, &programs, &mut bytes).unwrap();
        fs::write(group.join(index.to_string()), bytes).unwrap();
    }
    (trial, group)
}
