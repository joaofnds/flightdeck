//! Which rows the board's table lists: the Apps, the programs of those opened under them, or every
//! program. It draws nothing.
use recording_files::apps::KeyKind;

use crate::live_board::Sort;
use crate::live_projection::{BoardApp, BoardTable};

/// The most programs listed apart under an App, past which none is large. A search lists all it
/// names.
const PROGRAMS_SHOWN_MAX: usize = 9;

/// One row, by the places of what it shows in the table.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TableRow {
    App {
        app: usize,
        opened: bool,
    },
    /// A program of an App opened.
    Part {
        app: usize,
        program: usize,
    },
    /// The programs of an App opened that no row lists.
    Rest {
        app: usize,
        count: usize,
        sum: Box<BoardApp>,
    },
    /// The programs of an App opened, which no read has brought yet.
    Awaited {
        app: usize,
    },
    /// One of every program.
    Program(usize),
}

/// The rows of `table` in the order of `sort`, of what `find` names where it holds text. An App
/// is `opened` where its key is among those.
pub(crate) fn table_rows(
    table: &BoardTable,
    sort: Sort,
    find: &str,
    opened: &[(KeyKind, Vec<u8>)],
) -> Vec<TableRow> {
    let find = find.trim().to_lowercase();
    let named = |owner: &BoardApp| find.is_empty() || owner.name.to_lowercase().contains(&find);
    if let Some(programs) = &table.programs {
        let order = sort.order(programs).into_iter();
        let mut order: Vec<usize> = order.filter(|&index| named(&programs[index])).collect();
        // Those kept together are no program, so they rank with none and end the list.
        order.sort_by_key(|&index| programs[index].key.0 == KeyKind::Ungrouped);
        return order.into_iter().map(TableRow::Program).collect();
    }

    let mut rows = Vec::with_capacity(table.apps.len());
    for index in sort.order(&table.apps) {
        let app = &table.apps[index];
        let open = opened.contains(&app.key);
        let programs = table.opened.get(&app.key).filter(|_| open);
        let found: Vec<usize> = programs.map_or_else(Vec::new, |programs| {
            let order = sort.order(programs).into_iter();
            order.filter(|&program| named(&programs[program])).collect()
        });
        let app_named = named(app);
        if !app_named && found.is_empty() {
            continue;
        }
        rows.push(TableRow::App {
            app: index,
            opened: open,
        });
        if !open {
            continue;
        }
        let Some(programs) = programs else {
            rows.push(TableRow::Awaited { app: index });
            continue;
        };
        // An App found by its own name shows its programs as it does without a search.
        let listed = if found.is_empty() {
            sort.order(programs)
        } else {
            found
        };
        rows.extend(table_rows_parts(index, programs, &listed));
    }
    rows
}

/// The rows of the App at `app` whose `programs` stand in the order of `listed`.
fn table_rows_parts(
    app: usize,
    programs: &[BoardApp],
    listed: &[usize],
) -> impl Iterator<Item = TableRow> + use<> {
    // One program more takes the row that would count it.
    let apart = if listed.len() > PROGRAMS_SHOWN_MAX + 1 {
        PROGRAMS_SHOWN_MAX
    } else {
        listed.len()
    };
    let (shown, rest) = listed.split_at(apart);
    let rest = (!rest.is_empty()).then(|| {
        let owners = rest.iter().map(|&program| &programs[program]);
        TableRow::Rest {
            app,
            count: rest.len(),
            sum: Box::new(sum(format!("{} more programs", rest.len()), owners)),
        }
    });
    let shown: Vec<TableRow> = shown
        .iter()
        .map(|&program| TableRow::Part { app, program })
        .collect();
    shown.into_iter().chain(rest)
}

/// What `owners` read together, each reading none where none of them has it.
fn sum<'a>(name: String, owners: impl Iterator<Item = &'a BoardApp>) -> BoardApp {
    let add = |sum: &mut Option<f64>, reading: Option<f64>| {
        if let Some(reading) = reading {
            *sum = Some(sum.unwrap_or(0.0) + reading);
        }
    };
    let mut together = BoardApp {
        key: (KeyKind::Ungrouped, Vec::new()),
        name,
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

impl TableRow {
    /// What the row reads, none where no read brought it.
    pub(crate) fn owner<'a>(&'a self, table: &'a BoardTable) -> Option<&'a BoardApp> {
        match self {
            Self::App { app, .. } => table.apps.get(*app),
            Self::Part { app, program } => {
                let app = table.apps.get(*app)?;
                table.opened.get(&app.key)?.get(*program)
            }
            Self::Rest { sum, .. } => Some(sum),
            Self::Awaited { .. } => None,
            Self::Program(program) => table.programs.as_ref()?.get(*program),
        }
    }

    /// The App the row stands for or under, none for one of every program.
    pub(crate) fn app<'a>(&self, table: &'a BoardTable) -> Option<&'a BoardApp> {
        match self {
            Self::App { app, .. }
            | Self::Part { app, .. }
            | Self::Rest { app, .. }
            | Self::Awaited { app } => table.apps.get(*app),
            Self::Program(_) => None,
        }
    }
}

#[cfg(test)]
#[path = "live_board_table_rows_tests.rs"]
mod tests;
