//! How the modules of a dashboard make room as the user arranges them. A module stands where it
//! is put, those it covers move down, and every module then rises until another stops it.
use crate::live_board::{COLUMNS, Module, Place, Placed, ROW_LAST, ROWS_MAX};
use crate::live_graphs::Graphs;

/// What a pull on a module changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Grip {
    Move,
    Size,
}

/// How far a module is pulled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cells {
    pub(crate) columns: i32,
    pub(crate) rows: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) columns: u16,
    pub(crate) rows: u16,
}

/// The least room `module` needs to be read.
pub(crate) fn least(module: &Module, graphs: &Graphs) -> Size {
    let (columns, rows) = match module {
        Module::Apps => (5, 6),
        Module::Chart(id) => {
            let facts = graphs
                .graph(id)
                .is_some_and(|graph| !graph.facts.is_empty());
            if facts { (4, 6) } else { (3, 5) }
        }
        // Its bands curve between names on both sides.
        Module::Flow => (6, 9),
        Module::Happened => (4, 5),
        // Its two choices stand beside its title.
        Module::Repeats => (6, 8),
        Module::ThisMac | Module::Sensors => (3, 5),
        Module::Parts | Module::Answer => {
            unreachable!("the Simple page is not arranged")
        }
    };
    Size { columns, rows }
}

/// `modules` once `module` was pulled `by` cells from where it stands, none where they would end
/// past the page's last row.
pub(crate) fn pulled(
    modules: &[Placed],
    module: &Module,
    (grip, by): (Grip, Cells),
    least: Size,
) -> Option<Vec<Placed>> {
    let from = place_of(modules, module);
    let to = match grip {
        Grip::Move => Place {
            column: within(from.column, by.columns, 0, COLUMNS - from.columns),
            row: within(from.row, by.rows, 0, ROW_LAST - from.rows),
            ..from
        },
        Grip::Size => Place {
            columns: within(
                from.columns,
                by.columns,
                least.columns,
                COLUMNS - from.column,
            ),
            rows: within(from.rows, by.rows, least.rows, ROWS_MAX),
            ..from
        },
    };
    settled(modules, Some((module, to)))
}

/// `modules` once a key stepped `module`. Up and down go by a whole module, since a row further
/// would leave it where the others push it back.
pub(crate) fn stepped(
    modules: &[Placed],
    module: &Module,
    (grip, step): (Grip, Step),
    least: Size,
) -> Option<Vec<Placed>> {
    if grip == Grip::Move && matches!(step, Step::Up | Step::Down) {
        let from = place_of(modules, module);
        let row = row_past(modules, from, step).min(ROW_LAST - from.rows);
        return settled(modules, Some((module, Place { row, ..from })));
    }

    let (columns, rows) = match step {
        Step::Left => (-1, 0),
        Step::Right => (1, 0),
        Step::Up => (0, -1),
        Step::Down => (0, 1),
    };
    pulled(modules, module, (grip, Cells { columns, rows }), least)
}

/// `modules` with `module` in the first gap that holds `size`, or under them all where none does.
/// None where that is past the page's last row.
pub(crate) fn added(modules: &[Placed], module: Module, size: Size) -> Option<Vec<Placed>> {
    assert!(size.columns <= COLUMNS);
    assert!(modules.iter().all(|(other, _)| *other != module));
    let bottoms = modules.iter().map(|(_, place)| place.row + place.rows);
    let rows = 0..=bottoms.max().unwrap_or(0);
    let mut places = rows.flat_map(|row| {
        (0..=COLUMNS - size.columns).map(move |column| Place {
            column,
            row,
            columns: size.columns,
            rows: size.rows,
        })
    });
    let place = places.find(|place| free(modules, *place))?;

    let mut modules = modules.to_vec();
    modules.push((module, place));
    settled(&modules, None)
}

/// `modules` without `module`.
pub(crate) fn removed(modules: &[Placed], module: &Module) -> Vec<Placed> {
    let mut modules = modules.to_vec();
    modules.retain(|(other, _)| other != module);
    let Some(settled) = settled(&modules, None) else {
        unreachable!("fewer modules end no lower");
    };
    settled
}

fn place_of(modules: &[Placed], module: &Module) -> Place {
    let Some((_, place)) = modules.iter().find(|(other, _)| other == module) else {
        unreachable!("only a module on the page is arranged");
    };
    *place
}

/// `from` moved `by`, no less than `least` and no more than `most`, which wins where they cross.
fn within(from: u16, by: i32, least: u16, most: u16) -> u16 {
    let moved = i32::from(from).saturating_add(by);
    let moved = moved.max(i32::from(least)).min(i32::from(most));
    let Ok(moved) = u16::try_from(moved) else {
        unreachable!("both limits fit");
    };
    moved
}

/// The row that takes a module at `from` past the nearest one over or under it.
fn row_past(modules: &[Placed], from: Place, step: Step) -> u16 {
    let beside = |place: &Place| {
        place.column < from.column + from.columns && from.column < place.column + place.columns
    };
    let places = modules.iter().map(|(_, place)| *place).filter(beside);
    let row = if step == Step::Up {
        let over = places.filter(|place| place.row + place.rows <= from.row);
        over.map(|place| place.row).max()
    } else {
        let under = places.filter(|place| place.row >= from.row + from.rows);
        let nearest = under.min_by_key(|place| place.row);
        nearest.map(|place| place.row + place.rows)
    };
    row.unwrap_or(from.row)
}

fn free(modules: &[Placed], place: Place) -> bool {
    modules.iter().all(|(_, other)| !other.overlaps(place))
}

/// `modules` with `held` where it was put and no gap a module could rise into, from the top down.
/// None where they end past the page's last row.
fn settled(modules: &[Placed], held: Option<(&Module, Place)>) -> Option<Vec<Placed>> {
    let mut waiting: Vec<(bool, Placed)> = modules
        .iter()
        .map(|(module, place)| match held {
            Some((held, to)) if held == module => (true, (module.clone(), to)),
            _ => (false, (module.clone(), *place)),
        })
        .collect();
    // Of two that begin on one row the held one stands first, so it takes the other's place.
    waiting.sort_by_key(|(held, (_, place))| (place.row, !held, place.column));

    let mut stood: Vec<Placed> = Vec::with_capacity(waiting.len());
    for (_, (module, place)) in waiting {
        let row = row_free(&stood, place)?;
        stood.push((module, Place { row, ..place }));
    }
    // A narrow window lays them out in this order.
    stood.sort_by_key(|(_, place)| (place.row, place.column));
    Some(stood)
}

/// The row a module at `place` ends on over those that `stood` already: down past those it covers,
/// then up as far as nothing stops it.
fn row_free(stood: &[Placed], place: Place) -> Option<u16> {
    let is_free = |row: &u16| free(stood, Place { row: *row, ..place });
    let last = ROW_LAST.checked_sub(place.rows)?;
    let lands = (place.row..=last).find(is_free)?;
    let risen = (0..lands).rev().take_while(is_free).last();
    Some(risen.unwrap_or(lands))
}

#[cfg(test)]
#[path = "live_board_arrange_tests.rs"]
mod tests;
