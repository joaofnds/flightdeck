//! Groups a file's processes into Apps and process groups, for the seal's summaries and for every
//! reader, so the rule lives once (docs/recording-format.md, Apps are grouped in one place).
//! An App is its outermost bundle's path, or its executable's name outside a bundle (`AppKey` in
//! `model/src/programs.rs`). A process group is an App's processes of one executable name. A
//! process whose program the file left out belongs to the ungrouped App. A coalition belongs to
//! the App and process group of its program, and to none where it has no program, since its
//! processes then count for theirs.
use std::cmp::Ordering;
use std::ops::Range;

use model::programs::{AppKey, Program};

use crate::bounds::{COALITION_ROWS_MAX, PROCESS_ROWS_MAX, PROGRAMS_MAX};
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::open_file::{FileProgram, OpenTables};

#[cfg(test)]
mod tests;

/// What an App's key is, in the order keys sort: bundles, then executables, then the App of the
/// processes whose programs were left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyKind {
    Bundle,
    Executable,
    Ungrouped,
    /// A process alone, which only a question names and no file holds.
    Process,
    /// An App with the App that started it, which only a question names and no file holds.
    Started,
}

impl KeyKind {
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            Self::Bundle => 0,
            Self::Executable => 1,
            Self::Ungrouped => 2,
            Self::Process | Self::Started => {
                unreachable!("a file holds the keys of Apps alone")
            }
        }
    }

    #[must_use]
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Bundle),
            1 => Some(Self::Executable),
            2 => Some(Self::Ungrouped),
            _ => None,
        }
    }
}

/// An App of a file, its key a range of the file's program text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub kind: KeyKind,
    pub key: Range<u32>,
}

/// A process group of a file: its App and its executable's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupEntry {
    pub app: u32,
    pub name: Range<u32>,
}

/// A file's Apps and process groups, sorted by key, and each process's and coalition's of them.
/// Its lists are taken once, so a seal groups every minute without allocating.
pub struct AppGrouping {
    pub apps: Vec<AppEntry>,
    pub groups: Vec<GroupEntry>,
    pub process_app: Vec<u32>,
    pub process_group: Vec<u32>,
    /// The process group of the program that started each process, none where the file names none.
    pub process_starter: Vec<Option<u32>>,
    pub coalition_app: Vec<Option<u32>>,
    pub coalition_group: Vec<Option<u32>>,
    program_app: Vec<u32>,
    program_group: Vec<u32>,
    order: Vec<u32>,
}

/// The ungrouped App's name, which no program can have.
const UNGROUPED: Range<u32> = 0..0;

impl AppGrouping {
    #[must_use]
    pub fn new() -> Self {
        Self {
            apps: Vec::with_capacity(PROGRAMS_MAX + 1),
            groups: Vec::with_capacity(PROGRAMS_MAX + 1),
            process_app: Vec::with_capacity(PROCESS_ROWS_MAX),
            process_group: Vec::with_capacity(PROCESS_ROWS_MAX),
            process_starter: Vec::with_capacity(PROCESS_ROWS_MAX),
            coalition_app: Vec::with_capacity(COALITION_ROWS_MAX),
            coalition_group: Vec::with_capacity(COALITION_ROWS_MAX),
            program_app: Vec::with_capacity(PROGRAMS_MAX),
            program_group: Vec::with_capacity(PROGRAMS_MAX),
            order: Vec::with_capacity(PROGRAMS_MAX),
        }
    }

    /// Groups the processes and coalitions of `tables`.
    pub fn group(&mut self, tables: &OpenTables) {
        let text = &tables.program_text;
        self.order.clear();
        self.order
            .extend((0..tables.programs.len()).map(u32_from_usize));
        self.order.sort_unstable_by(|left, right| {
            app_order(
                text,
                &tables.programs[usize_from_u32(*left)],
                &tables.programs[usize_from_u32(*right)],
            )
        });
        self.apps.clear();
        self.program_app.clear();
        self.program_app.resize(tables.programs.len(), 0);
        for &program in &self.order {
            let entry = app_entry(text, &tables.programs[usize_from_u32(program)]);
            let same = self.apps.last().is_some_and(|last| {
                last.kind == entry.kind && slice(text, &last.key) == slice(text, &entry.key)
            });
            if !same {
                self.apps.push(entry);
            }
            self.program_app[usize_from_u32(program)] =
                u32_from_usize(self.apps.len().strict_sub(1));
        }
        let ungrouped = tables
            .processes
            .iter()
            .any(|process| process.program.is_none());
        if ungrouped {
            self.apps.push(AppEntry {
                kind: KeyKind::Ungrouped,
                key: UNGROUPED,
            });
        }
        self.group_groups(tables);
        self.group_processes(tables);
        self.group_coalitions(tables);
    }

    /// Sorts the programs by App and executable name and numbers the process groups.
    fn group_groups(&mut self, tables: &OpenTables) {
        let text = &tables.program_text;
        let program_app = &self.program_app;
        self.order.sort_unstable_by(|left, right| {
            let (left_program, right_program) = (
                &tables.programs[usize_from_u32(*left)],
                &tables.programs[usize_from_u32(*right)],
            );
            program_app[usize_from_u32(*left)]
                .cmp(&program_app[usize_from_u32(*right)])
                .then_with(|| {
                    slice(text, &left_program.executable_name)
                        .cmp(slice(text, &right_program.executable_name))
                })
        });
        self.groups.clear();
        self.program_group.clear();
        self.program_group.resize(tables.programs.len(), 0);
        for &program in &self.order {
            let app = self.program_app[usize_from_u32(program)];
            let name = tables.programs[usize_from_u32(program)]
                .executable_name
                .clone();
            let same = self.groups.last().is_some_and(|last| {
                last.app == app && slice(text, &last.name) == slice(text, &name)
            });
            if !same {
                self.groups.push(GroupEntry { app, name });
            }
            self.program_group[usize_from_u32(program)] =
                u32_from_usize(self.groups.len().strict_sub(1));
        }
        if self
            .apps
            .last()
            .is_some_and(|app| app.kind == KeyKind::Ungrouped)
        {
            self.groups.push(GroupEntry {
                app: u32_from_usize(self.apps.len().strict_sub(1)),
                name: UNGROUPED,
            });
        }
    }

    fn group_processes(&mut self, tables: &OpenTables) {
        let ungrouped_app = u32_from_usize(self.apps.len().saturating_sub(1));
        let ungrouped_group = u32_from_usize(self.groups.len().saturating_sub(1));
        self.process_app.clear();
        self.process_group.clear();
        for process in &tables.processes {
            if let Some(program) = process.program {
                self.process_app
                    .push(self.program_app[usize_from_u32(program)]);
                self.process_group
                    .push(self.program_group[usize_from_u32(program)]);
            } else {
                self.process_app.push(ungrouped_app);
                self.process_group.push(ungrouped_group);
            }
        }
        self.process_starter.clear();
        self.process_starter.resize(tables.processes.len(), None);
        for starter in &tables.starters {
            self.process_starter[usize_from_u32(starter.process)] =
                Some(self.program_group[usize_from_u32(starter.program)]);
        }
    }

    fn group_coalitions(&mut self, tables: &OpenTables) {
        self.coalition_app.clear();
        self.coalition_group.clear();
        for coalition in &tables.coalitions {
            let program = coalition.program.map(usize_from_u32);
            self.coalition_app
                .push(program.map(|program| self.program_app[program]));
            self.coalition_group
                .push(program.map(|program| self.program_group[program]));
        }
    }
}

impl Default for AppGrouping {
    fn default() -> Self {
        Self::new()
    }
}

/// The program `program` names in the file's program text, as the App rule takes it.
pub(crate) fn program_of<'text>(text: &'text [u8], program: &FileProgram) -> Program<'text> {
    Program {
        executable_name: slice(text, &program.executable_name),
        app_path: program.app_path.as_ref().map(|path| slice(text, path)),
    }
}

/// The App of `program`, by the App rule of `model/src/programs.rs`, its key the range of the
/// file's program text the rule takes.
fn app_entry(text: &[u8], program: &FileProgram) -> AppEntry {
    match (program_of(text, program).key(), &program.app_path) {
        (AppKey::Bundle(_), Some(path)) => AppEntry {
            kind: KeyKind::Bundle,
            key: path.clone(),
        },
        (AppKey::Bundle(_), None) => {
            unreachable!("the App rule names a bundle only where it has one")
        }
        (AppKey::Executable(_), _) => AppEntry {
            kind: KeyKind::Executable,
            key: program.executable_name.clone(),
        },
    }
}

/// The order of two programs' Apps, the order of their keys under the App rule.
fn app_order(text: &[u8], left: &FileProgram, right: &FileProgram) -> Ordering {
    program_of(text, left)
        .key()
        .cmp(&program_of(text, right).key())
}

#[must_use]
pub fn slice<'text>(text: &'text [u8], range: &Range<u32>) -> &'text [u8] {
    &text[usize_from_u32(range.start)..usize_from_u32(range.end)]
}
