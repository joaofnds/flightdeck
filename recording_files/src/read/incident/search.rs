//! Find process lifetimes named by samples, starts, execs or exits in the displayed interval.
use std::ops::{Range, RangeInclusive};
use std::path::Path;

use super::{
    AppKey, DecodedFile, KeyKind, NAME_BYTES_MAX, OpenFileReader, Parts, ProcessIdentity,
    ReadError, program_of, stamp_of, usize_from_u32,
};
use crate::open_file::{DecodedSecond, FileProcess, OpenTables};
use crate::read::ReadingName;
use crate::second::Tick;

/// An executable in one App, retaining its original bytes for an exact detail read.
#[derive(Clone, Debug, PartialEq, Eq)]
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
}

#[derive(Debug, Default)]
pub struct Matches {
    pub members: Vec<Member>,
    /// More distinct members matched. A narrower search can reach them.
    pub truncated: bool,
    /// Some matching observations lacked the kernel identity needed to select a lifetime.
    pub unidentified: bool,
}

/// The members while a search reads, and for each whether only a start or exec has named it
/// so far. A sample or an exit replaces the identity an earlier start or exec saw.
struct Found {
    matches: Matches,
    image_started: Vec<bool>,
}

/// One observation of a process: when, and whether only a start or exec named it.
#[derive(Clone, Copy)]
struct Seen {
    wall_second: u64,
    image_started: bool,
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
/// Digits also match names. Exact PIDs come first even if the list fills.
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
    let mut reader = OpenFileReader::new();
    let mut file = DecodedFile::for_detail();
    let mut found = Found::new();
    let text = text.trim();
    let pid = text.parse::<i32>().ok();
    let name = text.to_lowercase();
    let unnamed = (KeyKind::Ungrouped, &[][..], &[][..]);
    let unnamed = group
        .is_none_or(|group| group.key() == unnamed)
        .then_some((unnamed, name.is_empty()));
    for index in 0..parts.len() {
        if cancelled() {
            return Ok(None);
        }
        // A hold's predecessor can establish a rate but never membership.
        if parts.is_predecessor(index) {
            continue;
        }
        parts.decode(path, index, &mut reader, &mut file)?;
        let tables = &file.tables;
        let groups = search_programs(tables, group, &name);

        for (tick, second) in tables.ticks.iter().zip(&file.seconds) {
            if cancelled() {
                return Ok(None);
            }
            if includes(tables, tick, seconds, held, parts.kept_from()) {
                found.observe_second((&file, tick, second), &groups, unnamed, pid);
            }
        }
    }

    if cancelled() {
        return Ok(None);
    }
    Ok(Some(found.finish(pid)))
}

fn includes(
    tables: &OpenTables,
    tick: &Tick,
    seconds: &Range<u64>,
    held: Option<&ReadingName>,
    kept_from: u64,
) -> bool {
    let reading = super::place_of(tables, tick).name();
    seconds.contains(&reading.wall_second)
        && held.is_none_or(|held| *held == reading)
        && stamp_of(tables.retention_offset_ns, tick.continuous_ns) >= kept_from
}

/// Each process a sample, start, exec or exit names, and whether a start or exec named it.
/// Those find a job that exited before any sample, while its exit may lack the identity
/// to name it.
fn search_processes<'a>(
    file: &'a DecodedFile,
    second: &DecodedSecond,
) -> impl Iterator<Item = (FileProcess, bool)> + 'a {
    let samples = second
        .processes
        .clone()
        .map(|index| (file.process_rows[usize_from_u32(index)].process, false));
    let events = second.events.clone().filter_map(|index| {
        let event = &file.events[usize_from_u32(index)];
        match event.kind {
            1 | 2 => Some((event.process, true)),
            3 => Some((event.process, false)),
            _ => None,
        }
    });
    samples
        .chain(events)
        .map(|(index, started)| (file.tables.processes[usize_from_u32(index)], started))
}

type GroupKey<'a> = (KeyKind, &'a [u8], &'a [u8]);
type Candidate<'a> = Option<(GroupKey<'a>, bool)>;

// Search replaces the focused reader's previous-process buffer with one
// candidate per program. It uses the same decoder and never holds both.
const _: () = assert!(
    crate::bounds::PROGRAMS_MAX * size_of::<Candidate<'_>>() + 16 * SEARCH_BYTES_MAX
        <= crate::bounds::PROCESS_ROWS_MAX * size_of::<(ProcessIdentity, [bool; 2])>()
);

/// Match each dictionary entry once, even when thousands of processes run it
/// every second. Only names in the result outlive this part.
fn search_programs<'a>(
    tables: &'a OpenTables,
    group: Option<&Group>,
    name: &str,
) -> Vec<Candidate<'a>> {
    let mut displayed = String::new();
    tables
        .programs
        .iter()
        .map(|entry| {
            let program = program_of(&tables.program_text, entry);
            let key = program.key();
            let kind = match key {
                AppKey::Bundle(_) => KeyKind::Bundle,
                AppKey::Executable(_) => KeyKind::Executable,
            };
            let candidate = (kind, key.bytes(), program.executable_name);
            if group.is_some_and(|group| group.key() != candidate) {
                return None;
            }
            if !name.is_empty() {
                displayed.clear();
                model::byte_display::append(&mut displayed, program.executable_name);
            }
            Some((
                candidate,
                name.is_empty() || displayed.to_lowercase().contains(name),
            ))
        })
        .collect()
}

impl Group {
    fn key(&self) -> GroupKey<'_> {
        (self.kind, &self.app, &self.executable)
    }
}

impl Found {
    fn new() -> Self {
        Self {
            matches: Matches {
                members: Vec::with_capacity(MEMBERS_MAX),
                ..Matches::default()
            },
            image_started: Vec::with_capacity(MEMBERS_MAX),
        }
    }

    /// Exact PIDs come first. The flags end here, so the sort cannot leave them stale.
    fn finish(self, pid: Option<i32>) -> Matches {
        assert_eq!(self.image_started.len(), self.matches.members.len());
        let mut matches = self.matches;
        if let Some(pid) = pid {
            matches
                .members
                .sort_unstable_by_key(|member| member.identity.pid != pid);
        }
        matches
    }

    fn observe_second(
        &mut self,
        (file, tick, second): (&DecodedFile, &Tick, &DecodedSecond),
        groups: &[Candidate<'_>],
        unnamed: Candidate<'_>,
        pid: Option<i32>,
    ) {
        let wall_second = super::place_of(&file.tables, tick).name().wall_second;
        for (FileProcess { identity, program }, image_started) in search_processes(file, second) {
            let candidate = program.map_or(unnamed, |index| groups[usize_from_u32(index)]);
            if let Some((key, name_matches)) = candidate
                && (name_matches || pid == Some(identity.pid))
            {
                let seen = Seen {
                    wall_second,
                    image_started,
                };
                self.observe(key, (file.tables.boot, identity), pid, seen);
            }
        }
    }

    fn observe(
        &mut self,
        key: GroupKey<'_>,
        (boot, identity): (u128, ProcessIdentity),
        pid: Option<i32>,
        Seen {
            wall_second,
            image_started,
        }: Seen,
    ) {
        if identity.unique_id == 0 {
            self.matches.unidentified = true;
            return;
        }

        let position = self
            .matches
            .members
            .binary_search_by_key(&(boot, identity.unique_id, key), |member| {
                (member.boot, member.identity.unique_id, member.group.key())
            });
        let index = match position {
            Ok(index) => {
                let seen = &mut self.matches.members[index].seen;
                *seen = wall_second.min(*seen.start())..=wall_second.max(*seen.end());
                if self.image_started[index] && !image_started {
                    self.matches.members[index].identity = identity;
                    self.image_started[index] = false;
                }
                return;
            }
            Err(index) => index,
        };

        let Some(index) = self.observe_room(index, identity, pid) else {
            return;
        };
        self.image_started.insert(index, image_started);
        let (kind, app, executable) = key;
        self.matches.members.insert(
            index,
            Member {
                group: Group {
                    kind,
                    app: app.to_vec(),
                    executable: executable.to_vec(),
                },
                boot,
                identity,
                seen: wall_second..=wall_second,
            },
        );
    }

    /// Where a new member that would stand at `index` goes once there is room for it, none where
    /// the full list keeps those it has. A PID searched for stays within reach even when many
    /// names contain the same digits.
    fn observe_room(
        &mut self,
        index: usize,
        identity: ProcessIdentity,
        pid: Option<i32>,
    ) -> Option<usize> {
        if self.matches.members.len() < MEMBERS_MAX {
            return Some(index);
        }
        self.matches.truncated = true;
        if pid != Some(identity.pid) {
            return None;
        }

        let mut members = self.matches.members.iter();
        let replaced = members.rposition(|member| member.identity.pid != identity.pid)?;
        self.matches.members.remove(replaced);
        self.image_started.remove(replaced);
        Some(if replaced < index {
            index.strict_sub(1)
        } else {
            index
        })
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use self::Change::{Append, Cancel, Replace};
    use super::{Group, KeyKind, Matches, Member, search};
    use crate::directory::tests::Scratch;
    use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
    use crate::lifecycle::{Outcome, no_steps};
    use crate::second::{EventKind, ExitNoticed, Second, SecondEvent};

    const START: u64 = 1_796_119_260;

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
        assert_eq!(ids, [21, 34]);
        assert!(all.unidentified);
        assert_eq!(recent.members, all.members[1..]);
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
            }]
        );
        assert_eq!(open.members, sealed.members);
        assert!(!open.truncated);
        assert!(!open.unidentified);
    }

    fn start(scratch: &Scratch) -> (std::path::PathBuf, Mac, Process) {
        let path = recording_path(&scratch.0);
        let mac = Mac::booted_at(START - 60);
        let process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
        (path, mac, process)
    }
}
