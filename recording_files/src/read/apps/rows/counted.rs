//! Which owner each process and coalition of a file counts for, by what a question asks.
use std::collections::BTreeMap;

use model::programs::AppKey;

use super::super::owners_asked_group_key;
use super::super::processes::process_key;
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
        let counted = new_counted(question, grouping, tables);
        let (processes, coalitions) = &counted;
        let mut keys_of: BTreeMap<Counted, (KeyKind, Vec<u8>)> = BTreeMap::new();
        for &owner in processes.iter().chain(coalitions).flatten() {
            keys_of.entry(owner).or_insert_with(|| {
                let key = new_key(question, owner, grouping, tables);
                if question.leaves_out(&key) {
                    return (KeyKind::Ungrouped, Vec::new());
                }
                key
            });
        }
        let mut keys: Vec<_> = keys_of.values().cloned().collect();
        keys.sort_unstable();
        keys.dedup();
        let numbers: BTreeMap<Counted, u32> = (keys_of.into_iter())
            .map(|(owner, key)| {
                let Ok(number) = keys.binary_search(&key) else {
                    unreachable!("the list holds the key of every owner");
                };
                (owner, u32_from_usize(number))
            })
            .collect();
        let numbered = |owners: &[Option<Counted>]| {
            (owners.iter())
                .map(|owner| owner.map(|owner| numbers[&owner]))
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

/// The key of `owner`, which `question` ranks.
fn new_key(
    question: &Question,
    owner: Counted,
    grouping: &AppGrouping,
    tables: &OpenTables,
) -> (KeyKind, Vec<u8>) {
    let text = &tables.program_text;
    let group = match owner {
        Counted::Group(group) => group,
        Counted::Process(number) => grouping.process_group[usize_from_u32(number)],
    };
    let group = &grouping.groups[usize_from_u32(group)];
    let app = &grouping.apps[usize_from_u32(group.app)];
    let name = slice(text, &group.name);
    match (owner, question.by()) {
        (Counted::Process(number), _) => {
            let identity = &tables.processes[usize_from_u32(number)].identity;
            process_key(tables.boot, identity, name)
        }
        (Counted::Group(_), By::App) => (app.kind, slice(text, &app.key).to_vec()),
        (Counted::Group(_), By::Executable | By::Process) => owners_asked_group_key(app.kind, name),
    }
}
