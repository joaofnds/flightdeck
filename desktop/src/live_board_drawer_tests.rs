use gpui::px;

use super::{DRAWER_WIDTH, Laid, PADDING, laid};
use crate::live_board::Module;
use crate::live_graphs::shipped;

fn drawer() -> Laid {
    let graphs = &shipped().graphs;
    let charts = graphs
        .iter()
        .map(|graph| Module::Chart(graph.id.clone().into()));
    let modules: Vec<Module> = std::iter::once(Module::Apps).chain(charts).collect();
    laid(graphs, modules.iter())
}

#[test]
fn everything_a_dashboard_can_show_has_a_tile() {
    // Goal: the user can add all there is, and put back what they removed.
    // Method: lay out what Flightdeck ships and count the tiles.
    assert_eq!(drawer().tiles.len(), shipped().graphs.iter().count() + 1);
}

#[test]
fn the_tiles_stand_apart_inside_the_drawer() {
    // Goal: no tile covers another or leaves the drawer.
    // Method: lay out what Flightdeck ships and check each tile against those before it.
    let laid = drawer();

    for (index, (_, tile)) in laid.tiles.iter().enumerate() {
        assert!(tile.right() <= px(DRAWER_WIDTH - 2.0 * PADDING));
        assert!(tile.bottom() <= px(laid.height));
        for (_, before) in &laid.tiles[..index] {
            assert!(!tile.intersects(before), "{tile:?} covers {before:?}");
        }
    }
}

#[test]
fn a_heading_stands_over_the_graphs_of_its_group_once() {
    // Goal: the user finds a graph under what it is about.
    // Method: lay out what Flightdeck ships and read the headings from the top.
    let names: Vec<String> = drawer()
        .headings
        .into_iter()
        .map(|(name, _)| name)
        .collect();

    assert_eq!(
        names,
        [
            "Lists",
            "Processor",
            "Memory",
            "Disk and network",
            "Heat and power",
            "Graphics",
        ]
    );
}
