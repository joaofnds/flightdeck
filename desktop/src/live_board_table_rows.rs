//! Which rows the board's table lists: the Apps, every program or every process, and under each row
//! opened the programs or the processes that ran in it. It draws nothing.
use recording_files::apps::KeyKind;
use recording_files::read::{By, OwnerProcess};

use crate::live_board::Sort;
use crate::live_dashboard::Wanted;
use crate::live_projection::{
    BoardApp, BoardTable, Opened, TableList, TableListed, app_display_name,
};
use crate::live_started::Subject;

use super::still::Still;

/// The most rows listed apart under one opened, past which none is large. A search lists all it
/// names.
const UNDER_SHOWN_MAX: usize = 9;

/// One row of the table, `depth` rows opened over it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TableRow {
    pub(crate) depth: usize,
    /// The place of the App it stands for or under, none in any other list than the Apps'.
    app: Option<usize>,
    pub(crate) shows: Shows,
}

/// What a row reads, by its place in the table.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shows {
    App,
    /// One of every program or every process, whichever the table lists.
    Every(TableList, usize),
    /// A program or a process under the row opened.
    Under(Opened, usize),
    /// What the rows under one opened that no row lists read together.
    Rest(Box<BoardApp>),
    /// What ran under a row opened, which no read has brought yet.
    Awaited,
    /// That the recording let go of processes under the row opened: of them all, or of those before
    /// the wall second given.
    LetGo(Option<u64>),
    /// The way to the processes too small for the list of them, and those it finds none of.
    Search,
}

/// The rows of `table` that lists `asked` in the order of `sort`, of what `find` names where it
/// holds text, each followed by what ran under it where it is opened. None where no read has
/// brought the list yet.
pub(crate) fn table_rows(
    table: &BoardTable,
    (sort, still): (Sort, &Still),
    find: &str,
    asked: &TableListed,
) -> Vec<TableRow> {
    let Some(owners) = table.owners(asked.list) else {
        return Vec::new();
    };
    let find = find.trim().to_lowercase();
    let listed = Listed {
        table,
        sort,
        still,
        find: &find,
        opened: &asked.opened,
    };
    let mut rows = Vec::with_capacity(owners.len());
    for index in still.order(sort, owners) {
        let row = match asked.list {
            TableList::Apps => TableRow {
                depth: 0,
                app: Some(index),
                shows: Shows::App,
            },
            list => TableRow {
                depth: 0,
                app: None,
                shows: Shows::Every(list, index),
            },
        };
        let named = listed.names(&owners[index]);
        let mut under = Vec::new();
        for row in listed.under(&row, named) {
            // The second level is the last, so nothing opens under a process.
            let last = listed.under(&row, true);
            under.push(row);
            under.extend(last);
        }
        if named || !under.is_empty() {
            rows.push(row);
            rows.extend(under);
        }
    }
    if asked.list == TableList::Processes {
        rows.push(TableRow {
            depth: 0,
            app: None,
            shows: Shows::Search,
        });
    }
    rows
}

/// The name macOS gives what `owner` ran, which the row may shorten.
fn exact_name(owner: &BoardApp) -> Option<String> {
    let (kind, key) = &owner.key;
    match OwnerProcess::of(*kind, key) {
        Some(process) => Some(app_display_name(
            KeyKind::Executable,
            process.executable_name,
        )),
        None if [KeyKind::Bundle, KeyKind::Executable].contains(kind) => {
            Some(app_display_name(*kind, key))
        }
        None => None,
    }
}

/// What the rows are taken from.
struct Listed<'a> {
    table: &'a BoardTable,
    sort: Sort,
    still: &'a Still,
    find: &'a str,
    opened: &'a [Opened],
}

impl Listed<'_> {
    fn names(&self, owner: &BoardApp) -> bool {
        self.find.is_empty()
            || owner.name.to_lowercase().contains(self.find)
            || exact_name(owner).is_some_and(|name| name.to_lowercase().contains(self.find))
            || owner
                .pid
                .is_some_and(|pid| pid.to_string().contains(self.find))
    }

    /// Whether it names something read under `row`, so a process is found by its PID.
    fn names_under(&self, row: &TableRow) -> bool {
        let owners = row
            .opens(self.table)
            .filter(|opened| self.opened.contains(opened))
            .and_then(|opened| self.table.opened.get(&opened));
        owners.is_some_and(|owners| owners.iter().any(|owner| self.names(owner)))
    }

    /// The rows under `row`, none where it is not opened. A row found by its own name shows what
    /// ran under it as it does without a search, so `every` lists that where the search names none.
    fn under(&self, row: &TableRow, every: bool) -> Vec<TableRow> {
        let Some(opened) = row.opens(self.table) else {
            return Vec::new();
        };
        if !self.opened.contains(&opened) {
            return Vec::new();
        }
        let stands = |shows| TableRow {
            depth: row.depth.strict_add(1),
            app: row.app,
            shows,
        };
        let Some(owners) = self.table.opened.get(&opened) else {
            return if every {
                vec![stands(Shows::Awaited)]
            } else {
                Vec::new()
            };
        };
        let order = self.still.order(self.sort, owners);
        let found = order.iter().copied();
        let found = found.filter(|&index| {
            self.names(&owners[index])
                || self.names_under(&stands(Shows::Under(opened.clone(), index)))
        });
        let found: Vec<usize> = found.collect();
        let listed = if found.is_empty() && every {
            order
        } else {
            found
        };

        // One row more takes the place of the one that would count it.
        let apart = if listed.len() > UNDER_SHOWN_MAX.strict_add(1) {
            UNDER_SHOWN_MAX
        } else {
            listed.len()
        };
        let (shown, rest) = listed.split_at(apart);
        let shown = shown.iter();
        let mut rows: Vec<TableRow> = shown
            .map(|&index| stands(Shows::Under(opened.clone(), index)))
            .collect();
        if !rest.is_empty() {
            let rest: Vec<&BoardApp> = rest.iter().map(|&index| &owners[index]).collect();
            let together = BoardApp::together(sum_name(&rest), &rest);
            rows.push(stands(Shows::Rest(Box::new(together))));
        }
        if opened.by() == By::Process
            && let Some(from) = self.table.processes_from
            && (every || !rows.is_empty())
        {
            rows.push(stands(Shows::LetGo((!owners.is_empty()).then_some(from))));
        }
        rows
    }
}

/// What the row of `owners` together is called. Where a read already kept some together, no count
/// of them is known, and their own name says what they are.
fn sum_name(owners: &[&BoardApp]) -> String {
    let mut kept = owners.iter();
    if let Some(kept) = kept.find(|owner| owner.key.0 == KeyKind::Ungrouped) {
        return kept.name.clone();
    }
    format!("{} more", owners.len())
}

impl TableRow {
    /// What the row reads, none where no read brought it.
    pub(crate) fn owner<'a>(&'a self, table: &'a BoardTable) -> Option<&'a BoardApp> {
        match &self.shows {
            Shows::App => self.app(table),
            Shows::Every(list, index) => table.owners(*list)?.get(*index),
            Shows::Under(opened, index) => table.opened.get(opened)?.get(*index),
            Shows::Rest(sum) => Some(sum),
            Shows::Awaited | Shows::LetGo(_) | Shows::Search => None,
        }
    }

    /// The App the row stands for or under, none in any other list than the Apps'.
    pub(crate) fn app<'a>(&self, table: &'a BoardTable) -> Option<&'a BoardApp> {
        table.apps.get(self.app?)
    }

    /// What the row opens into what ran under it, none where nothing does.
    pub(crate) fn opens(&self, table: &BoardTable) -> Option<Opened> {
        let key = &self.owner(table)?.key;
        let app = match &self.shows {
            Shows::App => return Some(Opened::App(key.clone())),
            Shows::Every(TableList::Programs, _) => None,
            Shows::Under(Opened::App(app), _) => Some(app.clone()),
            Shows::Every(TableList::Apps | TableList::Processes, _)
            | Shows::Under(Opened::Program { .. }, _)
            | Shows::Rest(_)
            | Shows::Awaited
            | Shows::LetGo(_)
            | Shows::Search => return None,
        };
        // The rows under an App of one program are its processes, and those macOS refuses are
        // together already.
        if key.0 != KeyKind::Executable || app.as_ref().is_some_and(|app| app.0 == key.0) {
            return None;
        }
        Some(Opened::Program {
            app,
            executable: key.1.clone(),
        })
    }

    /// Whose start the row's card tells of, which `owner` reads, none for several together.
    pub(crate) fn subject(&self, owner: &BoardApp) -> Option<Subject> {
        let app = match &self.shows {
            Shows::Every(TableList::Programs, _) => None,
            Shows::Under(Opened::App(app), _) => Some(app.clone()),
            Shows::Under(Opened::Program { app, .. }, _) => app.clone(),
            Shows::App
            | Shows::Every(TableList::Apps | TableList::Processes, _)
            | Shows::Rest(_)
            | Shows::Awaited
            | Shows::LetGo(_)
            | Shows::Search => return Subject::of(&owner.key),
        };
        if owner.key.0 != KeyKind::Executable {
            return Subject::of(&owner.key);
        }
        Some(Subject::Program {
            app,
            executable: owner.key.1.clone(),
        })
    }

    /// The process the row reads, none for a row of anything else and where macOS gave the process
    /// no ID to find it by.
    pub(crate) fn process(&self, table: &BoardTable) -> Option<Wanted> {
        Wanted::of(&self.owner(table)?.key)
    }
}

#[cfg(test)]
#[path = "live_board_table_rows_tests.rs"]
mod tests;
