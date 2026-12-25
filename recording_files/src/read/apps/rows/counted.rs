//! Which owner each process and coalition of a file counts for, by what a question asks.
use model::programs::AppKey;

use super::super::owners_asked_group_key;
use super::super::processes::ProcessNamed;
use super::RowOwners;
use crate::apps::{AppGrouping, KeyKind, slice};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::open_file::OpenTables;
use crate::read::question::{By, Question};

/// What names an owner in a file's tables.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Counted {
    /// The process group of this number.
    Group(u32),
    /// The process of this number.
    Process(u32),
}

impl RowOwners {
    /// The owners of `question` in the file whose tables are `tables`, which `grouping` last
    /// grouped, by the seal's rule.
    pub(in crate::read) fn new(
        question: &Question,
        grouping: &AppGrouping,
        tables: &OpenTables,
    ) -> Self {
        assert_eq!(grouping.process_group.len(), tables.processes.len());
        assert_eq!(grouping.coalition_group.len(), tables.coalitions.len());
        let (processes, coalitions) = new_counted(question, grouping, tables);
        let mut numbers = Numbers::new(grouping);
        let mut met: Vec<_> = (processes.iter().chain(&coalitions).flatten())
            // Any number marks it as met until its key has one.
            .filter(|&&owner| numbers.of(owner).replace(0).is_none())
            .map(|&owner| match owner {
                Counted::Group(_) => (None, owner),
                Counted::Process(number) => (Some(new_process(number, grouping, tables)), owner),
            })
            .collect();
        met.sort_unstable();
        let mut keyed: Vec<_> = (met.into_iter())
            .map(|(_, owner)| {
                let key = new_key(question, owner, grouping, tables);
                let key = if question.leaves_out(&key) {
                    (KeyKind::Ungrouped, Vec::new())
                } else {
                    key
                };
                (key, owner)
            })
            .collect();
        // A stable sort takes a run already in order as it is, and the processes are one.
        keyed.sort();
        let mut keys: Vec<(KeyKind, Vec<u8>)> = Vec::new();
        for (key, owner) in keyed {
            if keys.last() != Some(&key) {
                keys.push(key);
            }
            *numbers.of(owner) = Some(u32_from_usize(keys.len().strict_sub(1)));
        }
        let mut numbered = |owners: Vec<Option<Counted>>| {
            (owners.into_iter())
                .map(|owner| *numbers.of(owner?))
                .collect()
        };
        Self {
            by: question.by(),
            processes: numbered(processes),
            coalitions: numbered(coalitions),
            keys,
        }
    }
}

/// The number of each owner a file's tables name, none before it has one. A minute of builds
/// starts thousands of processes, too many to look each up in a map every second.
struct Numbers {
    groups: Vec<Option<u32>>,
    processes: Vec<Option<u32>>,
}

impl Numbers {
    fn new(grouping: &AppGrouping) -> Self {
        Self {
            groups: vec![None; grouping.groups.len()],
            processes: vec![None; grouping.process_group.len()],
        }
    }

    fn of(&mut self, owner: Counted) -> &mut Option<u32> {
        match owner {
            Counted::Group(group) => &mut self.groups[usize_from_u32(group)],
            Counted::Process(process) => &mut self.processes[usize_from_u32(process)],
        }
    }
}

/// What each process and each coalition of `tables` counts for under `question`.
fn new_counted(
    question: &Question,
    grouping: &AppGrouping,
    tables: &OpenTables,
) -> (Vec<Option<Counted>>, Vec<Option<Counted>>) {
    let text = &tables.program_text;
    let asked: Vec<bool> = (grouping.groups.iter())
        .map(|group| {
            let app = &grouping.apps[usize_from_u32(group.app)];
            let app = (app.kind, slice(text, &app.key));
            takes_group(question, app, slice(text, &group.name))
        })
        .collect();
    let group_asked = |group: u32| asked[usize_from_u32(group)];
    let pid = question.pid();
    let processes = (0_u32..)
        .zip(tables.processes.iter().zip(&grouping.process_group))
        .map(|(number, (process, &group))| {
            let asked = group_asked(group) && pid.is_none_or(|pid| process.identity.pid == pid);
            asked.then_some(match question.by() {
                By::App | By::Executable => Counted::Group(group),
                By::Process => Counted::Process(number),
            })
        })
        .collect();
    // A coalition's totals name none of its processes, so no pid takes them.
    let coalitions = (grouping.coalition_group.iter())
        .map(|&group| {
            let group = group.filter(|&group| group_asked(group) && pid.is_none())?;
            Some(Counted::Group(group))
        })
        .collect();
    (processes, coalitions)
}

/// Whether `question` asks about the process group whose App's key is `app` and whose
/// executable's name is `name`.
fn takes_group(question: &Question, app: (KeyKind, &[u8]), name: &[u8]) -> bool {
    let asked_app = question.app();
    asked_app.is_none_or(|(kind, key)| (*kind, key.as_slice()) == app)
        && question
            .executable()
            .is_none_or(|executable| executable == name)
        && (question.name()).is_none_or(|text| shows(name, text) || shows(app_name(app), text))
}

/// The name an App shows, without its bundle's suffix.
fn app_name((kind, key): (KeyKind, &[u8])) -> &[u8] {
    match kind {
        KeyKind::Bundle => {
            let name = AppKey::Bundle(key).name();
            name.strip_suffix(b".app").unwrap_or(name)
        }
        KeyKind::Executable | KeyKind::Ungrouped => key,
        KeyKind::Process => unreachable!("an App's key names no process"),
    }
}

/// Whether `name`, as the app shows it, holds `text`, which is in lowercase.
fn shows(name: &[u8], text: &str) -> bool {
    let mut shown = String::with_capacity(name.len());
    model::byte_display::append(&mut shown, name);
    shown.to_lowercase().contains(text)
}

/// What names the process of this number. A busy minute has thousands, and sorting their keys
/// byte by byte took a quarter of the time its rows did.
fn new_process<'tables>(
    number: u32,
    grouping: &AppGrouping,
    tables: &'tables OpenTables,
) -> ProcessNamed<'tables> {
    let number = usize_from_u32(number);
    let group = &grouping.groups[usize_from_u32(grouping.process_group[number])];
    let name = slice(&tables.program_text, &group.name);
    ProcessNamed::new(&tables.processes[number].identity, name)
}

/// The key of `owner`, which `question` ranks.
fn new_key(
    question: &Question,
    owner: Counted,
    grouping: &AppGrouping,
    tables: &OpenTables,
) -> (KeyKind, Vec<u8>) {
    let group = match owner {
        Counted::Group(group) => &grouping.groups[usize_from_u32(group)],
        Counted::Process(number) => return new_process(number, grouping, tables).key(tables.boot),
    };
    let text = &tables.program_text;
    let app = &grouping.apps[usize_from_u32(group.app)];
    match question.by() {
        By::App => (app.kind, slice(text, &app.key).to_vec()),
        By::Executable | By::Process => owners_asked_group_key(app.kind, slice(text, &group.name)),
    }
}
