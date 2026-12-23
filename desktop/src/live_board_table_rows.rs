//! Which rows the board's table lists: the Apps or every program, and under each row opened the
//! programs or the processes that ran in it. It draws nothing.
use recording_files::apps::KeyKind;
use recording_files::read::OwnerProcess;

use crate::live_board::Sort;
use crate::live_dashboard::Wanted;
use crate::live_projection::{BoardApp, BoardTable, Opened};

/// The most rows listed apart under one opened, past which none is large. A search lists all it
/// names.
const UNDER_SHOWN_MAX: usize = 9;

/// One row of the table, `depth` rows opened over it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TableRow {
    pub(crate) depth: usize,
    /// The place of the App it stands for or under, none in the list of every program.
    app: Option<usize>,
    pub(crate) shows: Shows,
}

/// What a row reads, by its place in the table.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Shows {
    App,
    /// One of every program.
    Program(usize),
    /// A program or a process under the row opened.
    Under(Opened, usize),
    /// What the rows under one opened that no row lists read together.
    Rest(Box<BoardApp>),
    /// What ran under a row opened, which no read has brought yet.
    Awaited,
}

/// The rows of `table` in the order of `sort`, of what `find` names where it holds text, each
/// followed by what ran under it where it is among those `opened`.
pub(crate) fn table_rows(
    table: &BoardTable,
    sort: Sort,
    find: &str,
    opened: &[Opened],
) -> Vec<TableRow> {
    let find = find.trim().to_lowercase();
    let listed = Listed {
        table,
        sort,
        find: &find,
        opened,
    };
    let owners = table.programs.as_ref().unwrap_or(&table.apps);
    let mut rows = Vec::with_capacity(owners.len());
    for index in order(sort, owners) {
        let row = if table.programs.is_some() {
            TableRow {
                depth: 0,
                app: None,
                shows: Shows::Program(index),
            }
        } else {
            TableRow {
                depth: 0,
                app: Some(index),
                shows: Shows::App,
            }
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
    rows
}

/// The places of `owners` in the order of `sort`. Those kept together are no owner, so they rank
/// with none and end the list.
fn order(sort: Sort, owners: &[BoardApp]) -> Vec<usize> {
    let mut order = sort.order(owners);
    order.sort_by_key(|&index| owners[index].key.0 == KeyKind::Ungrouped);
    order
}

/// What the rows are taken from.
struct Listed<'a> {
    table: &'a BoardTable,
    sort: Sort,
    find: &'a str,
    opened: &'a [Opened],
}

impl Listed<'_> {
    fn names(&self, owner: &BoardApp) -> bool {
        self.find.is_empty() || owner.name.to_lowercase().contains(self.find)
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
        let order = order(self.sort, owners);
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
            rows.push(stands(Shows::Rest(Box::new(sum(&rest)))));
        }
        rows
    }
}

/// What `owners` read together, each reading none where none of them has it.
fn sum(owners: &[&BoardApp]) -> BoardApp {
    let add = |sum: &mut Option<f64>, reading: Option<f64>| {
        if let Some(reading) = reading {
            *sum = Some(sum.unwrap_or(0.0) + reading);
        }
    };
    let mut together = BoardApp {
        key: (KeyKind::Ungrouped, Vec::new()),
        name: sum_name(owners),
        color: None,
        cores: None,
        memory_bytes: None,
        disk_bytes: None,
        watts: None,
        processes: None,
    };
    for owner in owners {
        add(&mut together.cores, owner.cores);
        add(&mut together.memory_bytes, owner.memory_bytes);
        add(&mut together.disk_bytes, owner.disk_bytes);
        add(&mut together.watts, owner.watts);
        add(&mut together.processes, owner.processes);
    }
    together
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
            Shows::Program(program) => table.programs.as_ref()?.get(*program),
            Shows::Under(opened, index) => table.opened.get(opened)?.get(*index),
            Shows::Rest(sum) => Some(sum),
            Shows::Awaited => None,
        }
    }

    /// The App the row stands for or under, none for one of every program.
    pub(crate) fn app<'a>(&self, table: &'a BoardTable) -> Option<&'a BoardApp> {
        table.apps.get(self.app?)
    }

    /// What the row opens into what ran under it, none where nothing does.
    pub(crate) fn opens(&self, table: &BoardTable) -> Option<Opened> {
        let key = &self.owner(table)?.key;
        let app = match &self.shows {
            Shows::App => return Some(Opened::App(key.clone())),
            Shows::Program(_) => None,
            Shows::Under(Opened::App(app), _) => Some(app.clone()),
            Shows::Under(Opened::Program { .. }, _) | Shows::Rest(_) | Shows::Awaited => {
                return None;
            }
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

    /// The process the row reads, none for a row of anything else and where macOS gave the process
    /// no ID to find it by.
    pub(crate) fn process(&self, table: &BoardTable) -> Option<Wanted> {
        let (kind, key) = &self.owner(table)?.key;
        let process = OwnerProcess::of(*kind, key)?;
        (process.unique_id != 0).then_some(Wanted {
            boot: process.boot,
            unique_id: process.unique_id,
            pid: process.pid,
            executable: process.executable_name.to_vec(),
        })
    }
}

#[cfg(test)]
#[path = "live_board_table_rows_tests.rs"]
mod tests;
