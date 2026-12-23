use super::{Cells, Grip, Size, Step, added, least, pulled, removed, stepped};
use crate::live_board::{COLUMNS, Module, Place, Placed, ROW_LAST, place};
use crate::live_board_ids as id;
use crate::live_graphs::shipped;

const LEAST: Size = Size {
    columns: 3,
    rows: 5,
};

fn chart(id: &'static str) -> Module {
    Module::Chart(id.into())
}

fn board<const COUNT: usize>(places: [(&'static str, Place); COUNT]) -> Vec<Placed> {
    places.map(|(id, place)| (chart(id), place)).into()
}

/// Two modules side by side over a wide one.
fn three() -> Vec<Placed> {
    board([
        ("left", place(0, 0, 6, 5)),
        ("right", place(6, 0, 6, 5)),
        ("wide", place(0, 5, 12, 6)),
    ])
}

fn drag(modules: &[Placed], id: &'static str, columns: i32, rows: i32) -> Vec<Placed> {
    let by = Cells { columns, rows };
    pulled(modules, &chart(id), (Grip::Move, by), LEAST).unwrap()
}

fn size(modules: &[Placed], id: &'static str, columns: i32, rows: i32) -> Vec<Placed> {
    let by = Cells { columns, rows };
    pulled(modules, &chart(id), (Grip::Size, by), LEAST).unwrap()
}

fn step(modules: &[Placed], id: &'static str, step: Step) -> Vec<Placed> {
    stepped(modules, &chart(id), (Grip::Move, step), LEAST).unwrap()
}

#[track_caller]
fn assert_laid_out(modules: &[Placed]) {
    for (index, (module, place)) in modules.iter().enumerate() {
        assert!(place.column + place.columns <= COLUMNS, "{module:?}");
        assert!(place.row + place.rows <= ROW_LAST, "{module:?}");
        for (other, covered) in &modules[index + 1..] {
            assert!(!place.overlaps(*covered), "{module:?} covers {other:?}");
        }
    }
}

#[test]
fn a_module_dropped_at_the_top_of_another_takes_its_place() {
    // Goal: the module lands where the user puts it and the others make room.
    // Method: drag the wide module to the row the two others begin at.
    let after = drag(&three(), "wide", 0, -5);

    assert_eq!(
        after,
        board([
            ("wide", place(0, 0, 12, 6)),
            ("left", place(0, 6, 6, 5)),
            ("right", place(6, 6, 6, 5)),
        ])
    );
}

#[test]
fn the_others_rise_into_the_room_a_module_leaves() {
    // Goal: moving a module leaves no hole behind it.
    // Method: drag the only module over a narrow one to its right.
    let modules = board([("over", place(0, 0, 6, 5)), ("under", place(0, 5, 6, 5))]);

    let after = drag(&modules, "over", 6, 0);

    assert_eq!(
        after,
        board([("under", place(0, 0, 6, 5)), ("over", place(6, 0, 6, 5)),])
    );
}

#[test]
fn a_module_dropped_below_everything_rests_on_what_stands_over_it() {
    // Goal: an arrangement has no gap a user has to drag shut.
    // Method: drag a module fifty rows down.
    let after = drag(&three(), "left", 0, 50);

    assert_eq!(
        after,
        board([
            ("right", place(6, 0, 6, 5)),
            ("wide", place(0, 5, 12, 6)),
            ("left", place(0, 11, 6, 5)),
        ])
    );
}

#[test]
fn a_module_dragged_past_the_edges_stops_at_them() {
    // Goal: no drag puts a module outside the dashboard.
    // Method: drag one far up and right of the corner.
    let after = drag(&three(), "wide", 90, -90);

    assert_eq!(after[0], (chart("wide"), place(0, 0, 12, 6)));
    assert_laid_out(&after);
}

#[test]
fn a_module_made_wider_pushes_down_what_it_reaches() {
    // Goal: growing a module moves the others out of its way.
    // Method: widen the left module by two columns.
    let after = size(&three(), "left", 2, 0);

    assert_eq!(
        after,
        board([
            ("left", place(0, 0, 8, 5)),
            ("right", place(6, 5, 6, 5)),
            ("wide", place(0, 10, 12, 6)),
        ])
    );
}

#[test]
fn a_module_keeps_the_least_size_its_readings_need() {
    // Goal: no module gets too small to read.
    // Method: pull a corner far up and left.
    let after = size(&three(), "left", -90, -90);

    assert_eq!(after[0], (chart("left"), place(0, 0, 3, 5)));
}

#[test]
fn a_module_grows_no_further_than_the_last_column() {
    // Goal: growing keeps a module where it stands.
    // Method: pull a corner far right of the last column.
    let after = size(&three(), "right", 90, 0);

    assert_eq!(after[1], (chart("right"), place(6, 0, 6, 5)));
}

#[test]
fn a_step_down_goes_past_the_module_below() {
    // Goal: one key press moves a module by a whole module, not into the one below.
    // Method: step down from over the wide module.
    let after = step(&three(), "left", Step::Down);

    assert_eq!(after.last(), Some(&(chart("left"), place(0, 11, 6, 5))));
}

#[test]
fn a_step_up_takes_the_place_of_the_module_above() {
    // Goal: a step up undoes a step down.
    // Method: step down and then up.
    let down = step(&three(), "left", Step::Down);

    let after = step(&down, "left", Step::Up);

    assert_eq!(after, three());
}

#[test]
fn a_step_up_from_the_top_changes_nothing() {
    assert_eq!(step(&three(), "left", Step::Up), three());
}

#[test]
fn a_step_right_moves_one_column() {
    // Goal: the arrows place a module as finely as a drag does.
    // Method: step a module that stands alone.
    let modules = board([("alone", place(0, 0, 6, 5))]);

    let after = step(&modules, "alone", Step::Right);

    assert_eq!(after, board([("alone", place(1, 0, 6, 5))]));
}

#[test]
fn an_added_module_fills_the_first_gap_it_fits() {
    // Goal: an added module shows near the top where there is room for it.
    // Method: add one to a dashboard with a hole beside its first module.
    let modules = board([("left", place(0, 0, 6, 5)), ("wide", place(0, 5, 12, 6))]);

    let after = added(&modules, chart("new"), LEAST).unwrap();

    assert_eq!(after[1], (chart("new"), place(6, 0, 3, 5)));
}

#[test]
fn an_added_module_with_no_gap_to_fill_stands_last() {
    // Goal: adding never moves what the user placed.
    // Method: add one to a dashboard without a hole.
    let after = added(&three(), chart("new"), LEAST).unwrap();

    assert_eq!(after[..3], three());
    assert_eq!(after[3], (chart("new"), place(0, 11, 3, 5)));
}

#[test]
fn removing_a_module_closes_its_room() {
    // Goal: removing leaves no hole.
    // Method: remove both modules over the wide one.
    let after = removed(&removed(&three(), &chart("left")), &chart("right"));

    assert_eq!(after, board([("wide", place(0, 0, 12, 6))]));
}

#[test]
fn an_arrangement_past_the_last_row_is_refused() {
    // Goal: a page has an end, so a saved arrangement is always one the page can read back.
    // Method: add a module to a page that ten full modules fill.
    let modules: Vec<Placed> = (0..10)
        .map(|index| {
            let id = format!("full {index}");
            (Module::Chart(id.into()), place(0, index * 24, 12, 24))
        })
        .collect();
    assert_laid_out(&modules);

    assert_eq!(added(&modules, chart("new"), LEAST), None);
}

#[test]
fn the_shipped_arrangement_has_no_gap_to_close() {
    // Goal: picking a module up and putting it back moves nothing.
    // Method: drag the last shipped module by nothing.
    let modules = &shipped().modules;
    let (last, _) = modules.last().unwrap();
    let still = Cells {
        columns: 0,
        rows: 0,
    };

    let after = pulled(modules, last, (Grip::Move, still), LEAST).unwrap();

    let mut sorted = modules.clone();
    sorted.sort_by_key(|(_, place)| (place.row, place.column));
    assert_eq!(after, sorted);
}

#[test]
fn no_drag_ever_covers_a_module_or_loses_one() {
    // Goal: whatever the user does, every module stays on the page and apart from the others.
    // Method: drag and size modules of the shipped arrangement by distances from a fixed seed.
    let mut modules = shipped().modules.clone();
    let count = modules.len();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |limit: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % u64::try_from(limit).unwrap()).unwrap()
    };

    for _ in 0..2_000 {
        let module = modules[below(count)].0.clone();
        let grip = [Grip::Move, Grip::Size][below(2)];
        let by = Cells {
            columns: i32::try_from(below(25)).unwrap() - 12,
            rows: i32::try_from(below(41)).unwrap() - 20,
        };
        if let Some(after) = pulled(&modules, &module, (grip, by), LEAST) {
            assert_laid_out(&after);
            assert_eq!(after.len(), count, "{module:?} {grip:?} {by:?}");
            modules = after;
        }
    }
}

#[test]
fn a_graph_with_facts_needs_more_room_than_one_without() {
    // Goal: the row of facts never leaves the plot too small.
    // Method: compare the least sizes of the shipped memory and network graphs.
    let graphs = &shipped().graphs;

    let facts = least(&chart(id::MEMORY), graphs);
    let plain = least(&chart(id::NETWORK), graphs);

    assert_eq!((facts.columns, facts.rows), (4, 6));
    assert_eq!((plain.columns, plain.rows), (3, 5));
}
