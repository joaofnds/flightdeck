use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{BoardState, DASHBOARDS, Shipped, place_shipped};
use crate::live_board::{Column, Module, Placed};
use crate::live_board_arrange::{Cells, Grip, least, pulled, removed};
use crate::live_board_ids as id;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_graphs::{arrangement, shipped};
use crate::live_simple::SIMPLE_ROUTE;

const MEMORY: &str = "memory-dashboard";
const POWER: &str = "power-dashboard";

/// `modules` as an edit leaves them after a pull that goes nowhere.
fn settled(modules: &[Placed]) -> Vec<Placed> {
    let (module, _) = &modules[0];
    let nowhere = Cells {
        columns: 0,
        rows: 0,
    };
    let least = least(module, &shipped().graphs);
    pulled(modules, module, (Grip::Move, nowhere), least).unwrap()
}

/// The board of the page `route`, whose table of Apps the user took off.
fn without_the_table(route: &str) -> BoardState {
    let mut board = BoardState::default();
    board.turn_to(route);
    board.dashboard.modules = removed(&board.dashboard.modules, &Module::Apps);
    board.kept = Some(arrangement(&board.dashboard.modules));
    board
}

fn kept(board: &BoardState) -> BTreeMap<&'static str, Value> {
    let kept = board.kept_each();
    kept.filter_map(|(route, kept)| Some((route, kept?.clone())))
        .collect()
}

#[test]
fn every_dashboard_flightdeck_ships_stands_as_an_edit_would_leave_it() {
    // Goal: beginning an edit moves nothing the user did not touch.
    // Method: pull a module of each nowhere, which closes the gaps an edit closes.
    for dashboard in &DASHBOARDS {
        let modules = dashboard.modules();

        assert_eq!(settled(modules), modules, "{}", dashboard.title);
    }
}

#[test]
fn every_module_flightdeck_places_has_the_room_it_needs() {
    // Goal: no dashboard ships a module smaller than the user could make it.
    // Method: compare each with the least room an edit leaves it.
    for dashboard in &DASHBOARDS {
        for (module, place) in dashboard.modules() {
            let least = least(module, &shipped().graphs);

            assert!(place.columns >= least.columns, "{module:?} {place:?}");
            assert!(place.rows >= least.rows, "{module:?} {place:?}");
        }
    }
}

#[test]
fn the_simple_page_has_the_dashboard_of_everything() {
    let dashboard = Shipped::of(SIMPLE_ROUTE).unwrap();

    assert_eq!(dashboard.route, EVERYTHING_ROUTE);
}

#[test]
fn an_older_page_has_no_dashboard() {
    assert!(Shipped::of("memory").is_none());
}

#[test]
fn a_dashboard_is_found_again_as_it_was_left() {
    // Goal: arranging one dashboard never touches another, and turning pages loses nothing.
    // Method: take the table off Memory, turn to Heat and power and back.
    let mut board = without_the_table(MEMORY);
    let arranged = board.dashboard.modules.clone();

    board.turn_to(POWER);
    let power = board.dashboard.modules.clone();
    board.turn_to(MEMORY);

    assert_eq!(power, Shipped::of(POWER).unwrap().modules());
    assert_eq!(board.dashboard.modules, arranged);
}

#[test]
fn each_dashboard_sorts_its_apps_by_what_it_is_about() {
    // Goal: Memory opens with the App that holds the most memory first.
    // Method: turn to it, and back to a page the user sorted.
    let mut board = BoardState::default();
    board.sort.column = Column::Name;

    board.turn_to(MEMORY);
    let memory = board.sort.column;
    board.turn_to(EVERYTHING_ROUTE);

    assert_eq!(memory, Column::Memory);
    assert_eq!(board.sort.column, Column::Name);
}

#[test]
fn a_page_without_a_dashboard_leaves_the_one_shown() {
    // Goal: a look at an older page costs the user nothing of their arrangement.
    // Method: turn to one.
    let mut board = without_the_table(MEMORY);
    let arranged = board.dashboard.modules.clone();

    board.turn_to("memory");

    assert_eq!(board.dashboard.modules, arranged);
}

#[test]
fn every_arranged_dashboard_is_kept() {
    // Goal: the app keeps the arrangement of a page the user turned away from.
    // Method: arrange Memory, turn to Heat and power, and read what is kept.
    let mut board = without_the_table(MEMORY);
    let arranged = board.kept.clone().unwrap();

    board.turn_to(POWER);

    assert_eq!(kept(&board), BTreeMap::from([(MEMORY, arranged)]));
}

#[test]
fn an_arrangement_restored_waits_for_its_page() {
    // Goal: a launch on one page brings back the arrangements of all of them.
    // Method: restore that of Memory while Everything is shown, then turn to it.
    let arranged = without_the_table(MEMORY);
    let mut board = BoardState::default();

    let read = board.restore(Shipped::of(MEMORY).unwrap(), arranged.kept.clone().unwrap());

    assert_eq!(read, Ok(()));
    assert_eq!(board.dashboard.modules, shipped().modules);
    board.turn_to(MEMORY);
    assert_eq!(board.dashboard.modules, arranged.dashboard.modules);
}

#[test]
fn an_arrangement_that_cannot_be_read_stays_kept() {
    // Goal: a user whose arrangement can't be shown loses none of it.
    // Method: restore one of a graph that is gone, for a page not shown.
    let gone = json!({"modules": [
        {"show": "board-gone", "column": 0, "row": 0, "columns": 3, "rows": 5},
    ]});
    let memory = Shipped::of(MEMORY).unwrap();
    let mut board = BoardState::default();

    let read = board.restore(memory, gone.clone());

    assert_eq!(read, Err("No graph is called board-gone.".into()));
    assert_eq!(kept(&board), BTreeMap::from([(MEMORY, gone)]));
    board.turn_to(MEMORY);
    assert_eq!(board.dashboard.modules, memory.modules());
}

#[test]
fn a_graph_added_takes_the_room_its_own_page_gives_it_first() {
    // Goal: a graph is as large where the user adds it as where Flightdeck designed it.
    // Method: ask for the processor's place on Heat and power, which draws it smaller than
    // Everything does, and for swap's, which that page has not.
    let module = |id: &str| shipped().graphs.module(id).unwrap();
    let place = |id: &str, route: &str| {
        let place = place_shipped(&module(id), Shipped::of(route).unwrap()).unwrap();
        (place.columns, place.rows)
    };

    assert_eq!(place(id::CPU, POWER), (6, 12));
    assert_ne!(place(id::CPU, EVERYTHING_ROUTE), (6, 12));
    assert_eq!(
        place("board-swap", POWER),
        place("board-swap", EVERYTHING_ROUTE)
    );
}
