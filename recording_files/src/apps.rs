//! Groups a file's processes into Apps and process groups, for the seal's summaries and for every
//! reader, so the rule lives once (docs/recording-format.md, Readers group processes into Apps).
//! An App is its outermost bundle's path, or its executable's name outside a bundle (`AppKey` in
//! `model/src/programs.rs`). A process group is an App's processes of one executable name. A
//! process whose program the file left out belongs to the ungrouped App.
use std::cmp::Ordering;
use std::ops::Range;

use crate::bounds::{PROCESS_ROWS_MAX, PROGRAMS_MAX};
use crate::open_file::{DecodedFile, FileProgram};

#[cfg(test)]
mod tests;

/// What an App's key is, in the order keys sort: bundles, then executables, then the App of the
/// processes whose programs were left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyKind {
    Bundle,
    Executable,
    Ungrouped,
}

impl KeyKind {
    #[must_use]
    pub fn code(self) -> u8 {
        match self {
            Self::Bundle => 0,
            Self::Executable => 1,
            Self::Ungrouped => 2,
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

/// A file's Apps and process groups, sorted by key, and each process's of them. Its lists are
/// taken once, so a seal groups every minute without allocating.
pub struct AppGrouping {
    pub apps: Vec<AppEntry>,
    pub groups: Vec<GroupEntry>,
    pub process_app: Vec<u32>,
    pub process_group: Vec<u32>,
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
            program_app: Vec::with_capacity(PROGRAMS_MAX),
            program_group: Vec::with_capacity(PROGRAMS_MAX),
            order: Vec::with_capacity(PROGRAMS_MAX),
        }
    }

    /// Groups the processes of `file`.
    pub fn group(&mut self, file: &DecodedFile) {
        let text = &file.program_text;
        self.order.clear();
        self.order.extend((0..file.programs.len()).map(narrow));
        self.order.sort_unstable_by(|left, right| {
            app_order(
                text,
                &file.programs[wide(*left)],
                &file.programs[wide(*right)],
            )
        });
        self.apps.clear();
        self.program_app.clear();
        self.program_app.resize(file.programs.len(), 0);
        for &program in &self.order {
            let entry = app_entry(&file.programs[wide(program)]);
            let same = self.apps.last().is_some_and(|last| {
                last.kind == entry.kind && slice(text, &last.key) == slice(text, &entry.key)
            });
            if !same {
                self.apps.push(entry);
            }
            self.program_app[wide(program)] = narrow(self.apps.len() - 1);
        }
        let ungrouped = file
            .processes
            .iter()
            .any(|process| process.program.is_none());
        if ungrouped {
            self.apps.push(AppEntry {
                kind: KeyKind::Ungrouped,
                key: UNGROUPED,
            });
        }
        self.group_groups(file);
        self.group_processes(file);
    }

    /// Sorts the programs by App and executable name and numbers the process groups.
    fn group_groups(&mut self, file: &DecodedFile) {
        let text = &file.program_text;
        let program_app = &self.program_app;
        self.order.sort_unstable_by(|left, right| {
            let (left_program, right_program) =
                (&file.programs[wide(*left)], &file.programs[wide(*right)]);
            program_app[wide(*left)]
                .cmp(&program_app[wide(*right)])
                .then_with(|| {
                    slice(text, &left_program.executable_name)
                        .cmp(slice(text, &right_program.executable_name))
                })
        });
        self.groups.clear();
        self.program_group.clear();
        self.program_group.resize(file.programs.len(), 0);
        for &program in &self.order {
            let app = self.program_app[wide(program)];
            let name = file.programs[wide(program)].executable_name.clone();
            let same = self.groups.last().is_some_and(|last| {
                last.app == app && slice(text, &last.name) == slice(text, &name)
            });
            if !same {
                self.groups.push(GroupEntry { app, name });
            }
            self.program_group[wide(program)] = narrow(self.groups.len() - 1);
        }
        if self
            .apps
            .last()
            .is_some_and(|app| app.kind == KeyKind::Ungrouped)
        {
            self.groups.push(GroupEntry {
                app: narrow(self.apps.len() - 1),
                name: UNGROUPED,
            });
        }
    }

    fn group_processes(&mut self, file: &DecodedFile) {
        let ungrouped_app = narrow(self.apps.len().saturating_sub(1));
        let ungrouped_group = narrow(self.groups.len().saturating_sub(1));
        self.process_app.clear();
        self.process_group.clear();
        for process in &file.processes {
            if let Some(program) = process.program {
                self.process_app.push(self.program_app[wide(program)]);
                self.process_group.push(self.program_group[wide(program)]);
            } else {
                self.process_app.push(ungrouped_app);
                self.process_group.push(ungrouped_group);
            }
        }
    }
}

impl Default for AppGrouping {
    fn default() -> Self {
        Self::new()
    }
}

fn app_entry(program: &FileProgram) -> AppEntry {
    match &program.app_path {
        Some(path) => AppEntry {
            kind: KeyKind::Bundle,
            key: path.clone(),
        },
        None => AppEntry {
            kind: KeyKind::Executable,
            key: program.executable_name.clone(),
        },
    }
}

fn app_order(text: &[u8], left: &FileProgram, right: &FileProgram) -> Ordering {
    let (left, right) = (app_entry(left), app_entry(right));
    left.kind
        .cmp(&right.kind)
        .then_with(|| slice(text, &left.key).cmp(slice(text, &right.key)))
}

#[must_use]
pub fn slice<'text>(text: &'text [u8], range: &Range<u32>) -> &'text [u8] {
    &text[wide(range.start)..wide(range.end)]
}

fn wide(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn narrow(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}
