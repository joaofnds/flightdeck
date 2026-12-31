//! Find process lifetimes named by samples, starts, execs or exits in the displayed interval.
use std::ops::{Range, RangeInclusive};
use std::path::Path;
use std::rc::Rc;

use super::{
    AppKey, DecodedFile, Decoder, KeyKind, NAME_BYTES_MAX, Parts, ProcessIdentity, ReadError,
    Refusal, program_of, stamp_of, usize_from_u32,
};
use crate::open_file::{DecodedSecond, OpenTables};
use crate::read::ReadingName;
use crate::read::apps::process_key;
use crate::second::Tick;

mod ranking;
pub(super) use ranking::RANKING_BYTES_MAX;
use ranking::{Observed, Ranking};

/// An executable in one App, retaining its original bytes for an exact detail read.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Group {
    pub kind: KeyKind,
    pub app: Vec<u8>,
    pub executable: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub group: Group,
    pub boot: u128,
    pub identity: ProcessIdentity,
    /// The first and the last wall second of the search that name it.
    pub seen: RangeInclusive<u64>,
    /// The CPU time it used in those seconds, none where no reading gave it.
    pub cpu_ns: Option<u64>,
    /// The highest memory footprint read of it in them, none where no reading gave it.
    pub memory_bytes: Option<u64>,
}

impl Member {
    /// The process as an owner of its own readings, by the key a ranking of processes gives it.
    #[must_use]
    pub fn owner(&self) -> (KeyKind, Vec<u8>) {
        process_key(self.boot, &self.identity, &self.group.executable)
    }
}

#[derive(Debug)]
pub struct Matches {
    /// The members that used the most CPU time, the busiest first.
    pub members: Vec<Member>,
    /// More distinct members matched. A narrower search can reach them.
    pub truncated: bool,
    /// Some matching observations lacked the kernel identity needed to select a lifetime.
    pub unidentified: bool,
    /// The oldest second searched, on the recording's clock, none where the search read none. The
    /// result stands until the recording deletes it.
    pub first_stamp: Option<u64>,
}

pub const MEMBERS_MAX: usize = 128;
/// Upper bound for the retained search result, excluding allocator overhead.
pub const MATCHES_BYTES_MAX: usize =
    size_of::<Matches>() + MEMBERS_MAX * (size_of::<Member>() + 2 * NAME_BYTES_MAX);
// Each malformed byte can expand to four characters, such as "\xff".
const SEARCH_BYTES_MAX: usize = NAME_BYTES_MAX * 4;
const _: () = assert!(MATCHES_BYTES_MAX <= 2 * 1_024 * 1_024);
/// A minute is sealed once a minute, and a scan of an hour takes a few seconds.
const SCANS_MAX: usize = 3;

/// Search by exact decimal PID or by part of an executable's name, ignoring case.
/// Digits also match names. Exact PIDs come first even if the list fills, and the rest by the
/// CPU time they used.
/// Empty text includes every name. Cancellation discards the entire result.
/// The result is of the recording as it stood when the search began to read it.
///
/// # Errors
///
/// Refuses a search longer than a displayed executable name, an invalid range,
/// or a recording whose parts cannot be decoded in one stable scan.
pub fn search(
    path: &Path,
    seconds: Range<u64>,
    held: Option<ReadingName>,
    group: Option<&Group>,
    text: &str,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Option<Matches>, ReadError> {
    if text.len() > SEARCH_BYTES_MAX
        || held.is_some_and(|name| !seconds.contains(&name.wall_second))
    {
        return Err(ReadError::Refused);
    }
    if cancelled() {
        return Ok(None);
    }

    search_stable(path, &seconds, held.as_ref(), |parts| {
        search_parts(
            path,
            parts,
            &seconds,
            held.as_ref(),
            group,
            text,
            &mut cancelled,
        )
    })
}

/// Scans the recording as it stood when it was listed, whatever the collector appends meanwhile,
/// and again from a fresh listing where a seal or a retention change took a file away.
fn search_stable(
    path: &Path,
    seconds: &Range<u64>,
    held: Option<&ReadingName>,
    mut scan: impl FnMut(&Parts) -> Result<Option<Matches>, ReadError>,
) -> Result<Option<Matches>, ReadError> {
    let mut parts = Parts::read(path, seconds, held)?;
    for _scan in 0..SCANS_MAX {
        let result = scan(&parts);
        if matches!(result, Ok(None)) {
            return result;
        }
        let now = Parts::read(path, seconds, held)?;
        // A listing made while the collector wrote ends in part of a second, which refuses it.
        let stands = if result.is_ok() {
            parts.held_by(&now)
        } else {
            parts == now
        };
        if stands {
            return result;
        }
        // Never carry members from one listing into another.
        parts = now;
    }
    Err(ReadError::Refused)
}

fn search_parts(
    path: &Path,
    parts: &Parts,
    seconds: &Range<u64>,
    held: Option<&ReadingName>,
    group: Option<&Group>,
    text: &str,
    cancelled: &mut impl FnMut() -> bool,
) -> Result<Option<Matches>, ReadError> {
    let mut reader = Decoder::new();
    let mut file = DecodedFile::for_detail();
    let text = text.trim();
    let name = text.to_lowercase();
    let mut ranking = Ranking::new(text.parse::<i32>().ok());
    let mut first_stamp = None;
    // What a process used adds up over files, which only the order they were recorded in allows.
    for index in parts.recorded_order() {
        if cancelled() {
            return Ok(None);
        }
        // A hold's predecessor can establish a rate but never membership.
        if parts.is_predecessor(index) {
            continue;
        }
        parts.decode(path, index, &mut reader, &mut file)?;
        let tables = &file.tables;
        let mut observed = vec![None; tables.processes.len()];

        for (tick, second) in tables.ticks.iter().zip(&file.seconds) {
            if cancelled() {
                return Ok(None);
            }
            if let Some(stamp) = included(tables, tick, seconds, held, parts.kept_from()) {
                super::check_events(&file, second)?;
                first_stamp = Some(first_stamp.unwrap_or(stamp).min(stamp));
                observe_second(&file, (tick, second), &mut observed)?;
            }
        }
        ranking.file_add(
            tables,
            &search_programs(tables, group, &name),
            &observed,
            parts.is_sample_part(index),
        )?;
    }

    if cancelled() {
        return Ok(None);
    }
    Ok(Some(ranking.finish(first_stamp)))
}

/// The place of `tick` on the recording's clock, none where the search leaves it out.
fn included(
    tables: &OpenTables,
    tick: &Tick,
    seconds: &Range<u64>,
    held: Option<&ReadingName>,
    kept_from: u64,
) -> Option<u64> {
    let reading = super::place_of(tables, tick).name();
    let stamp = stamp_of(tables.retention_offset_ns, tick.continuous_ns);
    let searched = seconds.contains(&reading.wall_second)
        && held.is_none_or(|held| *held == reading)
        && stamp >= kept_from;
    searched.then_some(stamp)
}

/// Adds what `second` says of each process a sample, start, exec or exit names to `observed`,
/// one for each process of the file. The events find a job that exited before any sample.
fn observe_second(
    file: &DecodedFile,
    (tick, second): (&Tick, &DecodedSecond),
    observed: &mut [Option<Observed>],
) -> Result<(), Refusal> {
    let wall_second = super::place_of(&file.tables, tick).name().wall_second;
    let rows = usize_from_u32(second.processes.start)..usize_from_u32(second.processes.end);
    for row in &file.process_rows[rows] {
        let sampled = Observed::sampled(row, tick, wall_second)?;
        sampled.add_to(&mut observed[usize_from_u32(row.process)])?;
    }
    let events = usize_from_u32(second.events.start)..usize_from_u32(second.events.end);
    for event in &file.events[events] {
        // An exit may lack the identity a start or an exec names.
        let image_started = match event.kind {
            1 | 2 => true,
            3 => false,
            _ => continue,
        };
        let named = Observed::named(wall_second, image_started);
        named.add_to(&mut observed[usize_from_u32(event.process)])?;
    }
    Ok(())
}

/// The group each program of a file is in where the search looks in it, and whether the program's
/// name matches. A process of a group whose name does not match may still match by its PID.
struct Candidates {
    programs: Vec<Candidate>,
    /// What stands for the processes whose program was left out.
    unnamed: Candidate,
}

type Candidate = Option<(Rc<Group>, bool)>;

impl Candidates {
    fn of(&self, program: Option<u32>) -> &Candidate {
        program.map_or(&self.unnamed, |index| &self.programs[usize_from_u32(index)])
    }
}

/// Match each dictionary entry once, even when thousands of processes run it
/// every second. Only names in the result outlive this part.
fn search_programs(tables: &OpenTables, group: Option<&Group>, name: &str) -> Candidates {
    let mut displayed = String::new();
    let mut candidate = |(kind, app, executable): GroupKey<'_>| {
        if group.is_some_and(|group| group.key() != (kind, app, executable)) {
            return None;
        }
        displayed.clear();
        model::byte_display::append(&mut displayed, executable);
        let group = Group {
            kind,
            app: app.to_vec(),
            executable: executable.to_vec(),
        };
        Some((Rc::new(group), displayed.to_lowercase().contains(name)))
    };
    let programs = tables.programs.iter().map(|entry| {
        let program = program_of(&tables.program_text, entry);
        let key = program.key();
        let kind = match key {
            AppKey::Bundle(_) => KeyKind::Bundle,
            AppKey::Executable(_) => KeyKind::Executable,
        };
        candidate((kind, key.bytes(), program.executable_name))
    });
    Candidates {
        programs: programs.collect(),
        unnamed: candidate((KeyKind::Ungrouped, &[], &[])),
    }
}

type GroupKey<'a> = (KeyKind, &'a [u8], &'a [u8]);

impl Group {
    fn key(&self) -> GroupKey<'_> {
        (self.kind, &self.app, &self.executable)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::ops::Range;

    use self::Change::{Append, Cancel, Replace};
    use super::{Group, KeyKind, Matches, Member, search};
    use crate::directory::tests::Scratch;
    use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
    use crate::lifecycle::{Outcome, Step, no_steps};
    use crate::second::{EventKind, ExitNoticed, Second, SecondEvent};

    pub(super) const START: u64 = 1_796_119_260;

    #[test]
    fn a_torn_predecessor_cannot_hide_members_of_the_held_part() {
        // Leave the preceding file torn while a second part of the same
        // minute has a readable tick. Finding members needs no baseline.
        let scratch = Scratch::new("search-predecessor");
        let (path, mut mac, mut process) = start(&scratch);
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 2);
        assert_eq!(process.append(&second), Outcome::Written);
        process.appender.close();
        mac.wait(1);
        second_at(&mut second, &mac, 2, 1);
        assert_eq!(process.append(&second), Outcome::Written);
        let name = crate::names::open_name(START / 60, [1; 16], 0);
        std::fs::write(path.join("open").join(name.as_str()), b"torn").unwrap();
        let held = crate::read::ReadingName {
            wall_second: START + 1,
            run: [1; 16],
            part: 1,
            tick: 2,
        };

        let listed = search(&path, START..START + 2, Some(held), None, "", || false)
            .unwrap()
            .unwrap();

        assert_eq!(listed.members.len(), 1);
        assert_eq!(listed.members[0].identity.pid, 1);
    }

    #[test]
    fn a_hold_lists_only_the_processes_seen_at_the_exact_tick() {
        // Step the wall clock back. A second process appears at the same
        // wall second but after the tick the user is holding.
        let scratch = Scratch::new("search-held");
        let (path, mut mac, mut process) = start(&scratch);
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        mac.step_wall(-1);
        second_at(&mut second, &mac, 2, 2);
        assert_eq!(process.append(&second), Outcome::Written);
        let held = crate::read::ReadingName {
            wall_second: START,
            run: [1; 16],
            part: 0,
            tick: 1,
        };

        let listed = search(&path, START..START + 1, Some(held), None, "", || false)
            .unwrap()
            .unwrap();
        let outside = search(&path, START + 1..START + 2, Some(held), None, "", || false);

        assert_eq!(listed.members.len(), 1);
        assert_eq!(listed.members[0].identity.pid, 1);
        assert!(matches!(outside, Err(crate::ReadError::Refused)));
    }

    #[test]
    fn digits_find_executables_and_put_the_exact_pid_first_even_when_the_list_fills() {
        // Fill the list with names containing the last process's PID. That
        // process has a different name, so it only matches by PID.
        let scratch = Scratch::new("search-digits");
        let (path, mac, mut process) = start(&scratch);
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 129);
        second.processes[128].program = 1;
        let written = process
            .appender
            .append(&second, |index| model::programs::Program {
                executable_name: if index == 0 { b"app129" } else { b"other" },
                app_path: None,
            });
        assert_eq!(written, Outcome::Written);

        let found = search(&path, START..START + 1, None, None, "129", || false)
            .unwrap()
            .unwrap();

        assert_eq!(found.members.len(), 128);
        assert!(found.truncated);
        assert_eq!(found.members[0].identity.pid, 129);
        assert_eq!(found.members[0].group.executable, b"other");
        assert_eq!(found.members[1].group.executable, b"app129");
    }

    #[test]
    fn search_uses_the_same_escaped_executable_name_as_the_picker() {
        // Find an invalid UTF-8 byte and a control character as displayed.
        // The focused read still needs the original bytes.
        let scratch = Scratch::new("search-escaped");
        let (path, mac, mut process) = start(&scratch);
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        let bytes = b"task\xff\n";
        let written = process
            .appender
            .append(&second, |_| model::programs::Program {
                executable_name: bytes,
                app_path: None,
            });
        assert_eq!(written, Outcome::Written);

        let found = search(&path, START..START + 1, None, None, r"K\xff\x0a", || false)
            .unwrap()
            .unwrap();

        assert_eq!(found.members.len(), 1);
        assert_eq!(found.members[0].group.executable, bytes);
    }

    #[test]
    fn expiry_inside_a_part_hides_the_old_process_even_if_its_name_matches() {
        // Keep only the second tick of the same file. The earlier process still
        // has an entry in the file dictionary but no observation the user can read.
        let scratch = Scratch::new("search-expired");
        let (path, mut mac, mut process) = start(&scratch);
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 2);
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        second_at(&mut second, &mac, 2, 1);
        assert_eq!(process.append(&second), Outcome::Written);
        crate::read::retention_tests::retention_saved(&path, b"60", START + 61);

        let retained = search(&path, START..START + 2, None, None, "tool", || false)
            .unwrap()
            .unwrap();

        assert_eq!(retained.members.len(), 1);
        assert_eq!(retained.members[0].identity.pid, 1);
    }

    #[test]
    fn cancellation_discards_members_already_read() {
        // Cancel after the first tick in a multi-tick recording. An empty
        // response means the caller cannot mistake a partial search for a full one.
        let scratch = Scratch::new("search-cancel");
        let (path, mut mac, mut process) = start(&scratch);
        let mut second = Second::new();
        for tick in 1..=2 {
            second_at(&mut second, &mac, tick, 1);
            assert_eq!(process.append(&second), Outcome::Written);
            mac.wait(1);
        }
        let mut checks = 0;

        let result = search(&path, START..START + 2, None, None, "tool", || {
            checks += 1;
            checks >= 4
        })
        .unwrap();

        assert!(result.is_none());
    }

    #[test]
    fn a_search_answers_for_the_recording_as_it_stood_when_it_began() {
        // Goal: a Mac that never stops recording cannot make a search give up or change its
        // answer half-way.
        // Method: append a tick inside the interval at each opportunity a one-tick search gives in
        // turn. Only the first comes before the search lists the recording.
        let seconds = START..START + 60;

        for at in 1..=checkpoints(&seconds) {
            let found = search_during(&seconds, at, &[Append]);

            let found = found.unwrap().unwrap();
            let listed_after = usize::from(at == 1);
            assert_eq!(found.members.len(), 1 + listed_after);
            assert_eq!(found.members[0].identity.pid, 1);
        }
    }

    #[test]
    fn a_search_answers_while_a_seal_verifies_the_minute() {
        // Goal: a seal that rests before it deletes the open file refuses no search meanwhile.
        // Method: end the minute and search it as the seal has renamed its file into the day.
        let scratch = Scratch::new("search-sealing");
        let (path, mut mac, mut process) = one_tick(&scratch);
        mac.wait(60);
        let mut second = Second::new();
        second_at(&mut second, &mac, 2, 1);
        assert_eq!(process.append(&second), Outcome::Written);
        let mut found = None;

        let sealed = process.sealer.pass(&mac.reading(), &mut |step| {
            if step == Step::MinuteRenamed {
                found = Some(search(&path, START..START + 1, None, None, "1", || false));
            }
            Ok(())
        });

        sealed.unwrap();
        let found = found.unwrap().unwrap().unwrap();
        assert_eq!(found.members.len(), 1);
        assert_eq!(found.members[0].identity.pid, 1);
    }

    #[test]
    fn a_replaced_file_is_searched_again_from_a_fresh_listing() {
        // Goal: an answer never mixes the members of two files under one name.
        // Method: put a longer copy, which holds a second process, under the name of the file the
        // search just read.
        let seconds = START..START + 2;

        let found = search_during(&seconds, checkpoints(&seconds), &[Replace]);

        let pids = found.unwrap().unwrap().members;
        let pids: Vec<_> = pids.iter().map(|member| member.identity.pid).collect();
        assert_eq!(pids, [1, 2]);
    }

    #[test]
    fn cancelling_the_second_scan_discards_the_first_result() {
        // Replace the file after its only tick was read and cancel at the next opportunity.
        let seconds = START..START + 2;

        let result = search_during(&seconds, checkpoints(&seconds), &[Replace, Cancel]);

        assert!(result.unwrap().is_none());
    }

    #[test]
    fn a_recording_replaced_during_every_scan_refuses_the_search() {
        // Goal: a search ends however its files change.
        // Method: replace the file at each opportunity the search gives.
        let scratch = Scratch::new("search-replaced");
        let (path, _, _writer) = one_tick(&scratch);

        let result = search(&path, START..START + 2, None, None, "tool", || {
            replace(&scratch, &path);
            false
        });

        assert!(matches!(result, Err(crate::ReadError::Refused)));
    }

    enum Change {
        Append,
        Cancel,
        Replace,
    }

    // Use the public cancellation callback to schedule writes. Measure the
    // opportunities on the unchanged input so no test assumes a fixed count.
    fn checkpoints(seconds: &Range<u64>) -> usize {
        let scratch = Scratch::new("search-stable");
        let (path, _, _writer) = one_tick(&scratch);
        let mut checks = 0;
        let found = search(&path, seconds.clone(), None, None, "tool", || {
            checks += 1;
            false
        })
        .unwrap()
        .unwrap();
        assert_eq!(found.members.len(), 1);
        assert!(checks > 0);
        checks
    }

    fn search_during(
        seconds: &Range<u64>,
        at: usize,
        changes: &[Change],
    ) -> Result<Option<Matches>, crate::ReadError> {
        let scratch = Scratch::new("search-live");
        let (path, mut mac, mut process) = one_tick(&scratch);
        let mut changes = changes.iter();
        let mut tick = 1;
        let mut checks = 0;
        let result = search(&path, seconds.clone(), None, None, "tool", || {
            checks += 1;
            if checks < at {
                return false;
            }
            let Some(change) = changes.next() else {
                return false;
            };
            if matches!(change, Cancel) {
                return true;
            }
            mac.wait(1);
            tick += 1;
            let mut second = Second::new();
            second_at(&mut second, &mac, tick, 2);
            assert_eq!(process.append(&second), Outcome::Written);
            if matches!(change, Replace) {
                replace(&scratch, &path);
            }
            false
        });
        assert_eq!(changes.len(), 0, "search ended before the scheduled change");
        result
    }

    /// Puts a copy of the open file under its name.
    fn replace(scratch: &Scratch, path: &std::path::Path) {
        let name = crate::names::open_name(START / 60, [1; 16], 0);
        let original = path.join("open").join(name.as_str());
        let replacement = scratch.0.join("replacement");
        std::fs::copy(&original, &replacement).unwrap();
        std::fs::rename(&replacement, &original).unwrap();
    }

    fn one_tick(scratch: &Scratch) -> (std::path::PathBuf, Mac, Process) {
        let (path, mac, mut process) = start(scratch);
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        assert_eq!(process.append(&second), Outcome::Written);
        (path, mac, process)
    }

    #[test]
    fn reusing_a_pid_preserves_both_creations_and_excludes_unidentified_rows() {
        // The middle tick has no kernel ID. It cannot bridge two distinct lifetimes,
        // and the older observations must disappear when the range starts later.
        let scratch = Scratch::new("search-reuse");
        let (path, mut mac, mut process) = start(&scratch);
        let mut second = Second::new();
        for (tick, id) in [(1, 21), (2, 0), (3, 34), (4, 34)] {
            second_at(&mut second, &mac, tick, 1);
            second.processes[0].identity.unique_id = id;
            assert_eq!(process.append(&second), Outcome::Written);
            mac.wait(1);
        }

        let find = |first| {
            search(&path, first..START + 4, None, None, "1", || false)
                .unwrap()
                .unwrap()
        };
        let all = find(START);
        let recent = find(START + 2);

        let ids: Vec<_> = all
            .members
            .iter()
            .map(|member| member.identity.unique_id)
            .collect();
        assert_eq!(ids, [34, 21]);
        assert!(all.unidentified);
        assert_eq!(recent.members, all.members[..1]);
        assert!(!recent.unidentified);
    }

    #[test]
    fn an_exact_pid_can_find_a_member_beyond_the_unfiltered_limit() {
        // With more concurrent processes than one result can hold, narrow by PID,
        // then try the same PID and executable in a different App.
        let scratch = Scratch::new("search-limit");
        let (path, mac, mut process) = start(&scratch);
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 129);
        assert_eq!(process.append(&second), Outcome::Written);
        let find = |group: Option<&Group>, text: &str| {
            search(&path, START..START + 1, None, group, text, || false)
                .unwrap()
                .unwrap()
        };

        let all = find(None, "");
        let mut group = all.members[0].group.clone();
        let last = find(Some(&group), "129");
        group.app = b"/Applications/Another.app".to_vec();
        let other = find(Some(&group), "129");

        assert_eq!(all.members.len(), 128);
        assert!(all.truncated);
        assert_eq!(last.members.len(), 1);
        assert_eq!(last.members[0].identity.pid, 129);
        assert!(!last.truncated);
        assert!(other.members.is_empty());
    }

    #[test]
    fn a_search_finds_a_job_that_exited_between_samples_open_and_sealed() {
        // Search by part of an executable's name after its only evidence, an exit,
        // has left the newest tick. Repeat the same query after sealing.
        let scratch = Scratch::new("search-exited");
        let (path, mut mac, mut process) = start(&scratch);
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 1);
        let job = second.processes.pop().unwrap();
        second.events.push(SecondEvent {
            number: 1,
            identity: job.identity,
            program: job.program,
            kind: EventKind::Exit(ExitNoticed::OnExit),
            exit: None,
        });
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        second_at(&mut second, &mac, 2, 0);
        assert_eq!(process.append(&second), Outcome::Written);

        let find = || {
            search(&path, START..START + 2, None, None, "OO", || false)
                .unwrap()
                .unwrap()
        };
        let open = find();
        drop(process);
        drop(Process::start(&path, &mac, [2; 16], &mut no_steps).unwrap());
        let sealed = find();

        assert_eq!(
            open.members,
            [Member {
                group: Group {
                    kind: KeyKind::Bundle,
                    app: b"/Applications/Tool.app".to_vec(),
                    executable: b"tool".to_vec(),
                },
                boot: mac.boot,
                identity: job.identity,
                seen: START..=START,
                cpu_ns: None,
                memory_bytes: None,
            }]
        );
        assert_eq!(open.members, sealed.members);
        assert!(!open.truncated);
        assert!(!open.unidentified);
    }

    pub(super) fn start(scratch: &Scratch) -> (std::path::PathBuf, Mac, Process) {
        let path = recording_path(&scratch.0);
        let mac = Mac::booted_at(START - 60);
        let process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
        (path, mac, process)
    }
}
