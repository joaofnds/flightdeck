//! Which owner each process and coalition of a file counts for, by what a question asks.
use std::collections::BTreeMap;

use model::programs::AppKey;

use super::super::owners_asked_group_key;
use super::super::processes::{ProcessLifetime, process_key};
use super::super::started::started_key;
use super::{RowNumbers, RowOwners};
use crate::apps::{AppGrouping, KeyKind, slice};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::open_file::OpenTables;
use crate::read::biggest::{Folded, biggest};
use crate::read::question::{By, Question};

/// What names an owner in a file's tables.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Counted {
    /// The process group of this number.
    Group(u32),
    /// The process group of the second number, started by a program of that of the first.
    Started(u32, u32),
    /// The process of this number.
    Process(u32),
}

/// The owners a question ranks in one file, of which the processes have no keys yet. A minute of
/// builds runs over fifty thousand processes, and a question of the biggest counts most of them
/// together, so it names those it keeps apart once it knows them.
pub(in crate::read) struct UnnamedOwners {
    pub(super) numbers: RowNumbers,
    /// The keys of the owners that are no process, sorted, each once. Their numbers come first.
    keys: Vec<(KeyKind, Vec<u8>)>,
    /// An entry of the file's tables for each process, in the order of their keys.
    processes: Vec<u32>,
}

impl UnnamedOwners {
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
        let counted = || processes.iter().chain(&coalitions).flatten();
        let keys = new_groups(&mut numbers, counted(), question, (grouping, tables));
        let first_processes =
            new_processes(&mut numbers, (keys.len(), counted()), grouping, tables);
        let mut numbered = |owners: &[Option<Counted>]| {
            (owners.iter())
                .map(|owner| *numbers.of((*owner)?))
                .collect()
        };
        Self {
            numbers: RowNumbers {
                by: question.by(),
                processes: numbered(&processes),
                coalitions: numbered(&coalitions),
            },
            keys,
            processes: first_processes,
        }
    }

    pub(super) fn count(&self) -> usize {
        self.keys.len().strict_add(self.processes.len())
    }

    /// Whether a process or a coalition of the file counts for one of them.
    pub(in crate::read) fn counts_anyone(&self) -> bool {
        self.count() > 0
    }

    /// These owners with their keys.
    pub(in crate::read) fn named(
        self,
        question: &Question,
        (grouping, tables): (&AppGrouping, &OpenTables),
    ) -> RowOwners {
        let apart = vec![true; self.count()];
        self.named_apart(question, &apart, (grouping, tables))
    }

    /// These owners with their keys, with those that did little by every one of `read`, which give
    /// what each owner read of a measure, counted together.
    pub(super) fn named_biggest(
        self,
        question: &Question,
        read: &[Vec<i64>],
        (grouping, tables): (&AppGrouping, &OpenTables),
    ) -> RowOwners {
        let rankings = (read.iter()).map(|sums| (0_u32..).zip(sums.iter().copied()));
        let apart = biggest(self.count(), rankings);
        self.named_apart(question, &apart, (grouping, tables))
    }

    /// These owners with the keys of those that `apart` keeps apart and `question` does not leave
    /// out, and the others counted together.
    fn named_apart(
        self,
        question: &Question,
        apart: &[bool],
        (grouping, tables): (&AppGrouping, &OpenTables),
    ) -> RowOwners {
        let (apart_groups, apart_processes) = apart.split_at(self.keys.len());
        let groups =
            (self.keys.into_iter().zip(apart_groups)).map(|(key, apart)| apart.then_some(key));
        let processes = (self.processes.iter().zip(apart_processes)).map(|(&process, apart)| {
            apart.then(|| {
                let identity = &tables.processes[usize_from_u32(process)].identity;
                process_key(tables.boot, identity, program(process, grouping, tables))
            })
        });
        let keys = groups.chain(processes);
        let folded = Folded::of(keys.map(|key| key.filter(|key| !question.leaves_out(key))));

        let renumbered = |owners: Vec<Option<u32>>| {
            (owners.into_iter())
                .map(|owner| Some(folded.owner_of[usize_from_u32(owner?)]))
                .collect()
        };
        RowOwners {
            numbers: RowNumbers {
                by: self.numbers.by,
                processes: renumbered(self.numbers.processes),
                coalitions: renumbered(self.numbers.coalitions),
            },
            keys: folded.keys,
        }
    }
}

/// Numbers the groups among `counted` by their keys, and returns the keys, sorted, each once.
fn new_groups<'counted>(
    numbers: &mut Numbers,
    counted: impl Iterator<Item = &'counted Counted>,
    question: &Question,
    (grouping, tables): (&AppGrouping, &OpenTables),
) -> Vec<(KeyKind, Vec<u8>)> {
    let mut keyed = Vec::new();
    for &owner in counted {
        // Any number marks it as met until its key has one.
        if !matches!(owner, Counted::Process(_)) && numbers.of(owner).replace(0).is_none() {
            keyed.push((new_groups_key(question, owner, grouping, tables), owner));
        }
    }
    keyed.sort();
    let mut keys: Vec<(KeyKind, Vec<u8>)> = Vec::new();
    for (key, owner) in keyed {
        if keys.last() != Some(&key) {
            keys.push(key);
        }
        *numbers.of(owner) = Some(u32_from_usize(keys.len().strict_sub(1)));
    }
    keys
}

/// Numbers the processes among `counted` from `first` in the order of their keys, and returns an
/// entry of each. A minute has an entry for each second it saw a process macOS gave no unique ID,
/// up to a hundred thousand of them.
fn new_processes<'counted>(
    numbers: &mut Numbers,
    (first, counted): (usize, impl Iterator<Item = &'counted Counted>),
    grouping: &AppGrouping,
    tables: &OpenTables,
) -> Vec<u32> {
    // Sorting looks at the lifetimes over and over, so they stand beside the entries, and growing
    // the list to its length would hold it twice over on each thread of a read.
    let mut met: Vec<(ProcessLifetime, u32)> = Vec::with_capacity(tables.processes.len());
    met.extend(counted.filter_map(|&owner| match owner {
        Counted::Group(_) | Counted::Started(..) => None,
        Counted::Process(process) => {
            let identity = &tables.processes[usize_from_u32(process)].identity;
            Some((ProcessLifetime::new(identity), process))
        }
    }));
    let program = |process| program(process, grouping, tables);
    met.sort_unstable_by(|one, next| {
        (one.0.cmp(&next.0)).then_with(|| program(one.1).cmp(program(next.1)))
    });

    let same = |one: &(_, _), next: &(_, _)| one.0 == next.0 && program(one.1) == program(next.1);
    let mut processes = Vec::new();
    for entries in met.chunk_by(same) {
        let number = u32_from_usize(first.strict_add(processes.len()));
        for &(_, process) in entries {
            *numbers.of(Counted::Process(process)) = Some(number);
        }
        processes.push(entries[0].1);
    }
    processes
}

/// The name of the program the process of this number ran.
fn program<'tables>(
    process: u32,
    grouping: &AppGrouping,
    tables: &'tables OpenTables,
) -> &'tables [u8] {
    let group = grouping.process_group[usize_from_u32(process)];
    let group = &grouping.groups[usize_from_u32(group)];
    slice(&tables.program_text, &group.name)
}

/// The number of each owner a file's tables name, none before it has one. A minute of builds
/// starts thousands of processes, too many to look each up in a map every second.
struct Numbers {
    groups: Vec<Option<u32>>,
    /// Those of the pairs met, since few of all there could be are.
    started: BTreeMap<(u32, u32), Option<u32>>,
    processes: Vec<Option<u32>>,
}

impl Numbers {
    fn new(grouping: &AppGrouping) -> Self {
        Self {
            groups: vec![None; grouping.groups.len()],
            started: BTreeMap::new(),
            processes: vec![None; grouping.process_group.len()],
        }
    }

    fn of(&mut self, owner: Counted) -> &mut Option<u32> {
        match owner {
            Counted::Group(group) => &mut self.groups[usize_from_u32(group)],
            Counted::Started(starter, group) => self.started.entry((starter, group)).or_default(),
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
    let started = |starter: Option<u32>| match question.starter() {
        Some((kind, key)) => starter.is_some_and(|group| {
            let group = &grouping.groups[usize_from_u32(group)];
            let app = &grouping.apps[usize_from_u32(group.app)];
            (app.kind, slice(text, &app.key)) == (*kind, key.as_slice())
        }),
        None => true,
    };
    let pid = question.pid();
    let processes = (0_u32..)
        .zip(tables.processes.iter().zip(&grouping.process_group))
        .zip(&grouping.process_starter)
        .map(|((number, (process, &group)), &starter)| {
            let asked = group_asked(group)
                && started(starter)
                && pid.is_none_or(|pid| process.identity.pid == pid);
            asked.then_some(())?;
            Some(match question.by() {
                By::App | By::Executable => Counted::Group(group),
                By::Starter => Counted::Group(starter?),
                By::Started => Counted::Started(starter?, group),
                By::Process => Counted::Process(number),
            })
        })
        .collect();
    // A coalition's totals name none of its processes, so no pid takes them. The program they count
    // for is that of the oldest process left, which started the others or stands for what did.
    let coalitions = (grouping.coalition_group.iter())
        .map(|&group| {
            let asked = |&group: &u32| group_asked(group) && started(Some(group)) && pid.is_none();
            let group = group.filter(asked)?;
            Some(match question.by() {
                By::Started => Counted::Started(group, group),
                By::App | By::Executable | By::Starter | By::Process => Counted::Group(group),
            })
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
        KeyKind::Process | KeyKind::Started => {
            unreachable!("an App's key names one App and no process")
        }
    }
}

/// Whether `name`, as the app shows it, holds `text`, which is in lowercase.
fn shows(name: &[u8], text: &str) -> bool {
    let mut shown = String::with_capacity(name.len());
    model::byte_display::append(&mut shown, name);
    shown.to_lowercase().contains(text)
}

/// The key of `owner`, which is no process and which `question` ranks.
fn new_groups_key(
    question: &Question,
    owner: Counted,
    grouping: &AppGrouping,
    tables: &OpenTables,
) -> (KeyKind, Vec<u8>) {
    let text = &tables.program_text;
    let app_of = |group: u32| {
        let group = &grouping.groups[usize_from_u32(group)];
        let app = &grouping.apps[usize_from_u32(group.app)];
        ((app.kind, slice(text, &app.key)), group)
    };
    match owner {
        Counted::Started(starter, group) => started_key(app_of(starter).0, app_of(group).0),
        Counted::Group(group) => {
            let ((kind, key), group) = app_of(group);
            match question.by() {
                By::Executable | By::Process => {
                    owners_asked_group_key(kind, slice(text, &group.name))
                }
                By::App | By::Starter | By::Started => (kind, key.to_vec()),
            }
        }
        Counted::Process(_) => unreachable!("a process has a key of its own"),
    }
}
