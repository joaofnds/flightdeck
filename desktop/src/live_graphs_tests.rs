use serde_json::{Value, json};

use super::{Dashboard, Drawing, Graph, Stand, arrangement, shipped};
use crate::live_board::{Grid, Module, place, tall};
use crate::live_board_ids as id;

/// A dashboard of `graphs`, the first at its top left.
fn described(graphs: &[Value]) -> Dashboard {
    let text = json!({
        "graphs": graphs,
        "modules": [{"show": graphs[0]["id"], "column": 0, "row": 0, "columns": 6, "rows": 5}],
    });
    Dashboard::described(&text.to_string()).unwrap()
}

fn drawing(graph: &Value) -> Drawing {
    described(std::slice::from_ref(graph)).graphs[0]
        .clone()
        .drawing
}

#[track_caller]
fn assert_refused(graph: &Value, reason: &str) {
    assert_eq!(drawing(graph), Drawing::Refused(reason.into()));
}

fn names(graph: &Graph) -> Vec<Option<&str>> {
    let Drawing::Lines { lines, .. } = &graph.drawing else {
        panic!("{} draws no lines of the whole Mac", graph.id);
    };
    lines.iter().map(|line| line.name.as_deref()).collect()
}

#[test]
fn every_graph_flightdeck_ships_draws() {
    // Goal: a slip in the shipped description never reaches the user as an empty graph.
    // Method: read what each of its graphs draws.
    for graph in shipped().graphs.iter() {
        assert!(
            !matches!(graph.drawing, Drawing::Refused(_)),
            "{}: {:?}",
            graph.id,
            graph.drawing
        );
    }
    assert_eq!(shipped().graphs.len(), 50);
}

#[test]
fn the_graphs_flightdeck_places_and_three_modules_more_fill_its_dashboard() {
    // Goal: the page opens as it was designed, with the graphs beyond it left for the user to add.
    // Method: count its modules, three of which draw no graph.
    let shipped = shipped();

    assert_eq!(shipped.placed().len(), 19);
    assert_eq!(shipped.modules.len(), 22);
}

#[test]
fn every_graph_flightdeck_ships_has_a_group() {
    // Goal: the user finds each graph to add under a heading that says what it is about.
    // Method: look for a graph without one.
    let mut graphs = shipped().graphs.iter();

    assert_eq!(graphs.find(|graph| graph.group.is_none()), None);
}

#[test]
fn every_graph_flightdeck_ships_says_what_it_shows() {
    // Goal: a reader who does not know a graph's name finds what it reads over its data.
    // Method: look for a graph without an explanation.
    let mut graphs = shipped().graphs.iter();

    assert_eq!(graphs.find(|graph| graph.help.is_none()), None);
}

#[test]
fn an_arrangement_reads_back_as_it_was_kept() {
    // Goal: a dashboard opens as the user left it.
    // Method: keep the shipped arrangement and read it back.
    let shipped = shipped();

    let kept = arrangement(&shipped.modules);

    assert_eq!(
        shipped.graphs.arranged(&kept).as_ref(),
        Ok(&shipped.modules)
    );
}

#[test]
fn an_arrangement_of_a_graph_that_is_gone_is_refused() {
    // Goal: an arrangement the app can't show as kept is never shown in part.
    // Method: read one that places a graph no Flightdeck has.
    let kept = json!({"modules": [
        {"show": "board-gone", "column": 0, "row": 0, "columns": 3, "rows": 5},
    ]});

    let arranged = shipped().graphs.arranged(&kept);

    assert_eq!(arranged, Err("No graph is called board-gone.".into()));
}

#[test]
fn only_the_processor_graph_is_tall_enough_to_label_its_steps() {
    // Goal: a graph's place alone says how much of its axis it labels.
    // Method: list the shipped modules that are tall, of which the lists draw no graph.
    let grid = Grid::of(gpui::px(1320.0));
    let modules = shipped().modules.iter();
    let tall = modules.filter(|(_, place)| tall(grid.bounds(*place).size.height));
    let modules: Vec<_> = tall.map(|(module, _)| module.clone()).collect();

    let lists = [Module::Apps, Module::Happened];
    assert_eq!(modules[0], Module::Chart(id::CPU.into()));
    assert_eq!(modules[1..], lists);
}

#[test]
fn a_graph_of_one_reading_names_its_line_after_itself() {
    // Goal: one reading takes a title and a name and nothing else.
    // Method: describe one.
    let graph = json!({"id": "a", "title": "Free memory", "reading": "memory_free_bytes"});

    assert_eq!(names(&described(&[graph]).graphs[0]), [Some("Free memory")]);
}

#[test]
fn the_mac_names_its_own_performance_levels() {
    // Goal: a description made on one Mac names the levels of another as that Mac does.
    // Method: describe a line of each level without a name.
    let graph = json!({
        "id": "a",
        "title": "Clock",
        "lines": [{"reading": "cpu_level_ghz.0"}, {"reading": "cpu_level_ghz.1"}],
    });

    assert_eq!(names(&described(&[graph]).graphs[0]), [None, None]);
}

#[test]
fn a_graph_of_one_kind_of_core_is_called_what_the_mac_calls_them() {
    // Goal: the fastest cores are super cores on an M5 Pro and performance cores on an M4, and the
    // graph says so in a title and in the middle of a sentence. Method: name them as each does.
    let graph = json!({
        "id": "a", "title": "{fastest} cores", "reading": "fastest_ns", "by": "app",
        "help": "The {fastest} cores beside the {slower} ones.",
    });
    let graph = &described(&[graph]).graphs[0];

    assert_eq!(
        graph.title_on(Some(["Super", "Performance"])),
        "Super cores"
    );
    assert_eq!(
        graph
            .help_on(Some(["Performance", "Efficiency"]))
            .as_deref(),
        Some("The performance cores beside the efficiency ones.")
    );
    assert_eq!(graph.title_on(None), "Fastest cores");
}

#[test]
fn a_graph_of_no_known_reading_leaves_the_others_drawn() {
    // Goal: a wrong name costs its own graph and no other.
    // Method: describe a graph of a reading nobody records beside one that is right.
    let dashboard = described(&[
        json!({"id": "a", "title": "Page errors", "reading": "page_errors"}),
        json!({"id": "b", "title": "Swap", "reading": "swap_used_bytes"}),
    ]);

    assert_eq!(
        dashboard.graphs[0].drawing,
        Drawing::Refused("No reading is called page_errors.".into())
    );
    assert_eq!(dashboard.graphs[0].title, "Page errors");
    assert_eq!(names(&dashboard.graphs[1]), [Some("Swap")]);
}

#[test]
fn a_graph_of_no_known_process_reading_says_so() {
    assert_refused(
        &json!({"id": "a", "title": "A", "reading": "page_errors", "by": "app"}),
        "No reading of processes is called page_errors.",
    );
}

#[test]
fn a_process_reading_without_a_split_says_what_it_lacks() {
    assert_refused(
        &json!({"id": "a", "title": "A", "reading": "cpu_ns"}),
        "cpu_ns is a reading of processes, which needs a by.",
    );
}

#[test]
fn a_graph_of_some_processes_ends_at_no_reading_of_the_whole_mac() {
    assert_refused(
        &json!({
            "id": "a", "title": "A", "reading": "cpu_ns", "by": "app", "named": "claude",
            "whole": "cpu_percent",
        }),
        "A graph of some processes does not add up to the whole Mac.",
    );
}

#[test]
fn an_empty_name_is_refused() {
    assert_refused(
        &json!({"id": "a", "title": "A", "reading": "cpu_ns", "by": "process", "named": ""}),
        "named holds no text.",
    );
}

#[test]
fn no_name_apart_is_refused() {
    assert_refused(
        &json!({"id": "a", "title": "A", "reading": "cpu_ns", "by": "app", "apart": 0}),
        "A graph names 1 to 8 apart.",
    );
}

#[test]
fn more_names_apart_than_a_key_holds_are_refused() {
    assert_refused(
        &json!({"id": "a", "title": "A", "reading": "cpu_ns", "by": "app", "apart": 9}),
        "A graph names 1 to 8 apart.",
    );
}

#[test]
fn a_line_of_the_whole_mac_is_of_no_name() {
    assert_refused(
        &json!({"id": "a", "title": "A", "reading": "swap_used_bytes", "named": "claude"}),
        "Only a graph with a by has a whole, a named or an apart.",
    );
}

#[test]
fn a_graph_of_what_the_table_ranks_asks_nothing_of_its_own() {
    // Goal: the dashboard Flightdeck ships costs no read beside the one the table of Apps takes.
    // Method: list the graphs it places that ask for themselves.
    let placed = shipped().placed();
    let asking = shipped()
        .graphs
        .splits()
        .filter(|(graph, split)| placed.contains(&graph.id) && split.question().is_some());

    assert_eq!(asking.count(), 0);
}

#[test]
fn a_reading_the_table_never_ranks_asks_for_itself() {
    // Goal: a graph by App of a reading the table has no column for adds nothing to the ranking
    // the table takes every second. Method: describe one the files sum ahead of time.
    let graph = json!({"id": "a", "title": "A", "reading": "threads", "by": "app"});

    let dashboard = described(&[graph]);

    let (_, split) = dashboard.graphs.splits().next().unwrap();
    assert!(split.question().is_some());
}

#[test]
fn a_state_is_not_a_line() {
    assert_refused(
        &json!({"id": "a", "title": "A", "reading": "pressure"}),
        "A is a state, which only a graph of states draws.",
    );
}

#[test]
fn lines_of_two_units_share_no_graph() {
    assert_refused(
        &json!({
            "id": "a",
            "title": "A",
            "lines": [{"reading": "cpu_celsius"}, {"reading": "fan_mean_rpm"}],
        }),
        "fan_mean_rpm has another unit than the line before it.",
    );
}

#[test]
fn a_line_drawn_twice_says_which() {
    assert_refused(
        &json!({
            "id": "a",
            "title": "A",
            "lines": [{"reading": "cpu_celsius"}, {"reading": "cpu_celsius", "name": "Again"}],
        }),
        "cpu_celsius repeats a line.",
    );
}

/// A graph of `count` readings of memory with `word` true.
fn memory_graph(count: usize, word: &str) -> Value {
    let readings = [
        "memory_app_bytes",
        "memory_wired_bytes",
        "memory_compressed_bytes",
        "memory_file_backed_bytes",
        "memory_free_bytes",
    ];
    let lines = readings[..count].iter();
    let lines: Vec<_> = lines.map(|reading| json!({"reading": reading})).collect();
    json!({"id": "a", "title": "A", "lines": lines, word: true})
}

#[test]
fn a_stack_draws_one_line_more_than_lines_that_cross() {
    // Goal: the four parts of memory share a graph, where four crossing lines would not be read.
    // Method: describe four stacked, then five.
    let Drawing::Lines { lines, stand } = drawing(&memory_graph(4, "stacked")) else {
        panic!("the stack does not draw");
    };

    assert_eq!(lines.len(), 4);
    assert_eq!(stand, Stand::Stacked);
    assert_refused(
        &memory_graph(5, "stacked"),
        "A graph draws at most 4 lines.",
    );
}

#[test]
fn a_stack_of_one_line_is_refused() {
    assert_refused(
        &memory_graph(1, "stacked"),
        "A stacked graph has several lines, none below zero.",
    );
}

#[test]
fn a_graph_both_mirrored_and_stacked_is_refused() {
    let mut graph = memory_graph(2, "stacked");
    graph["mirrored"] = true.into();

    assert_refused(&graph, "A graph is mirrored or stacked, not both.");
}

#[test]
fn a_graph_of_states_takes_only_readings_that_name_them() {
    // Goal: a row is filled by a state, so a reading that has none is refused by name.
    // Method: describe the memory pressure, then beside it a reading in degrees.
    let graph = |readings: &[&str]| {
        let lines = readings.iter().map(|reading| json!({"reading": reading}));
        json!({"id": "a", "title": "A", "states": true, "lines": lines.collect::<Vec<_>>()})
    };

    let drawn = drawing(&graph(&["pressure"]));

    assert!(matches!(drawn, Drawing::States(rows) if rows.len() == 1));
    assert_refused(
        &graph(&["pressure", "cpu_celsius"]),
        "cpu_celsius names no states.",
    );
    assert_refused(
        &graph(&["pressure", "pressure"]),
        "pressure repeats a line.",
    );
}

#[test]
fn only_the_busy_share_of_a_core_splits_by_core() {
    // Goal: no other reading has one value for each core.
    // Method: describe the busy share by core, then the load, then the busy share stacked.
    let graph = |reading: &str| json!({"id": "a", "title": "A", "reading": reading, "by": "core"});
    let mut stacked = graph("logical_cpu_percent");
    stacked["stacked"] = true.into();

    assert_eq!(drawing(&graph("logical_cpu_percent")), Drawing::Cores);
    assert_refused(
        &graph("load_average.0"),
        "Only logical_cpu_percent has a reading of each core.",
    );
    assert_refused(
        &stacked,
        "A graph by core has a row for each core and no other form.",
    );
}

#[test]
fn a_graph_of_states_is_no_stack() {
    let mut graph = memory_graph(2, "states");
    graph["stacked"] = true.into();

    assert_refused(&graph, "A graph of states is neither mirrored nor stacked.");
}

#[test]
fn a_misspelled_word_says_so_on_its_graph() {
    // Goal: a slip in a word of the description is named, and is not passed over in silence.
    // Method: misspell `apart`.
    let graph = json!({"id": "a", "title": "A", "reading": "cpu_ns", "by": "app", "aprat": 3});

    let Drawing::Refused(reason) = drawing(&graph) else {
        panic!("the graph draws");
    };
    assert!(reason.starts_with("unknown field `aprat`"), "{reason}");
}

/// The refusal of a dashboard of two graphs of swap, `a` and `b`, whose modules are `modules`.
fn layout_refusal(modules: &Value) -> String {
    let graph = |id| json!({"id": id, "title": "Swap", "reading": "swap_used_bytes"});
    let text = json!({"graphs": [graph("a"), graph("b")], "modules": modules});
    Dashboard::described(&text.to_string()).unwrap_err()
}

#[test]
fn a_module_stands_where_its_description_puts_it() {
    // Goal: the description alone lays the page out.
    // Method: place one graph and read its module back.
    let graph = json!({"id": "a", "title": "Swap", "reading": "swap_used_bytes"});

    let dashboard = described(&[graph]);

    assert_eq!(
        dashboard.modules,
        [(Module::Chart("a".into()), place(0, 0, 6, 5))]
    );
}

#[test]
fn a_module_past_the_last_column_is_refused() {
    assert_eq!(
        layout_refusal(&json!([{"show": "a", "column": 8, "row": 0, "columns": 5, "rows": 5}])),
        "a does not fit the 12 columns."
    );
}

#[test]
fn a_module_over_another_is_refused() {
    assert_eq!(
        layout_refusal(&json!([
            {"show": "a", "column": 0, "row": 0, "columns": 6, "rows": 5},
            {"show": "b", "column": 5, "row": 4, "columns": 6, "rows": 5},
        ])),
        "b covers another module."
    );
}

#[test]
fn a_module_that_shows_nothing_described_is_refused() {
    assert_eq!(
        layout_refusal(&json!([{"show": "c", "column": 0, "row": 0, "columns": 6, "rows": 5}])),
        "No graph is called c."
    );
}
