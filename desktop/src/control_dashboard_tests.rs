//! Dashboards described in a file, shown by command over a stated recording.
use std::path::PathBuf;

use serde_json::{Value, json};

use super::Pages;
use super::tests::result;
use crate::control::failure;
use crate::live_projection::files_projection::tests::recording_path;

/// Two seconds, the second one of the graphics' heat, of swap and of two processes of one program.
const STATED: &str = "second 6000
process 101 claude
usage footprint_bytes 1073741824
second 6001
reading gpu_celsius 61
reading swap_used_bytes 2147483648
process 101 claude
usage footprint_bytes 3221225472
process 102 claude
usage footprint_bytes 1073741824
process 201 Mail
usage footprint_bytes 1073741824
";

/// The Everything page of `STATED`, read from a recording and a folder of descriptions, both
/// named after `name`.
struct Described {
    pages: Pages,
    folder: PathBuf,
}

impl Described {
    fn open(name: &str) -> Self {
        let stated = recording_path(name);
        assert_eq!(recording_files::stated::write(STATED, &stated), Ok(2));
        let folder = recording_path(&format!("{name} described"));
        std::fs::create_dir_all(&folder).unwrap();
        let mut pages = Pages::open(&stated).unwrap();
        result(&mut pages, "navigate everything");
        Self { pages, folder }
    }

    /// What `dashboard` answers of a file that holds `text`.
    fn show_text(&mut self, text: &str) -> String {
        let path = self.folder.join("dashboard.json");
        std::fs::write(&path, text).unwrap();
        self.pages.answer(&format!("dashboard {}", path.display()))
    }

    /// Shows `graphs` side by side, three columns each.
    fn show(&mut self, graphs: &[Value]) {
        let modules = graphs.iter().enumerate().map(|(index, graph)| {
            json!({"show": graph["id"], "column": 3 * index, "row": 0, "columns": 3, "rows": 5})
        });
        let modules: Vec<_> = modules.collect();
        let shown = self.show_text(&json!({"graphs": graphs, "modules": modules}).to_string());
        assert_eq!(shown, r#"{"ok":true,"result":null}"#);
    }

    /// What the graph `id` says: its reading and what stands in its plot in place of lines.
    fn graph(&mut self, id: &str) -> (Value, Value) {
        let graph = self.report(id);
        (graph["reading"].clone(), graph["notice"].clone())
    }

    fn report(&mut self, id: &str) -> Value {
        let page = result(&mut self.pages, "page");
        let charts = page["board"]["charts"].as_array().unwrap();
        let graph = charts.iter().find(|chart| chart["id"] == id).unwrap();
        graph.clone()
    }
}

#[test]
fn a_dashboard_draws_a_graph_only_its_description_names() {
    // Goal: a graph nobody coded is on the page after changing its description alone.
    // Method: show a dashboard of a reading no shipped graph draws alone.
    let mut described = Described::open("dashboard-described");

    described.show(&[json!({"id": "own", "title": "Graphics heat", "reading": "gpu_celsius"})]);

    assert_eq!(described.graph("own"), (json!("61 °C"), Value::Null));
}

/// The memory of each process called claude.
fn claude_memory() -> Value {
    json!({
        "id": "claude", "title": "Memory of each claude", "reading": "footprint_bytes",
        "by": "process", "named": "claude",
    })
}

#[test]
fn a_dashboard_draws_the_memory_of_each_process_of_a_name() {
    // Goal: a graph nobody coded splits a reading among the processes its description names.
    // Method: show the memory of each claude process beside another program's.
    let mut described = Described::open("dashboard-processes");

    described.show(&[claude_memory()]);

    let graph = described.report("claude");
    assert_eq!(graph["reading"], "4.0 GB");
    assert_eq!(
        graph["lines"],
        json!([
            {"name": "claude 101", "reading": "3.0"},
            {"name": "claude 102", "reading": "1.0"},
            {"name": "Other processes", "reading": "0"},
        ])
    );
    assert_eq!(graph["colors"], json!(["#afd0f9", "#f2daae", "#70737a"]));
}

#[test]
fn a_held_second_reads_the_processes_of_that_second() {
    // Goal: a graph split by its description reads a held second as the others do.
    // Method: hold the second before the other claude process started.
    let mut described = Described::open("dashboard-held");
    described.show(&[claude_memory()]);

    result(&mut described.pages, "hold 6000");

    assert_eq!(described.graph("claude"), (json!("1.0 GB"), Value::Null));
}

#[test]
fn a_graph_of_no_known_reading_says_so_beside_one_that_draws() {
    // Goal: a wrong name costs its own graph and no other.
    // Method: show a graph of a reading nobody records beside a right one.
    let mut described = Described::open("dashboard-unknown");

    described.show(&[
        json!({"id": "wrong", "title": "Page errors", "reading": "page_errors"}),
        json!({"id": "right", "title": "Swap", "reading": "swap_used_bytes"}),
    ]);

    assert_eq!(
        described.graph("wrong"),
        (Value::Null, json!("No reading is called page_errors."))
    );
    assert_eq!(described.graph("right"), (json!("2.0 GB"), Value::Null));
}

#[test]
fn a_dashboard_places_a_shipped_graph_by_its_id() {
    // Goal: a dashboard arranges the graphs Flightdeck ships without describing them again.
    // Method: show one that describes nothing and places one of them.
    let mut described = Described::open("dashboard-shipped");
    let module = json!({"show": "board-swap", "column": 0, "row": 0, "columns": 12, "rows": 12});

    let shown = described.show_text(&json!({"modules": [module]}).to_string());

    assert_eq!(shown, r#"{"ok":true,"result":null}"#);
    let reading = format!("2.0 GB at {}", crate::live_board_bar::clock_on_day(6_001));
    assert_eq!(described.graph("board-swap"), (json!(reading), Value::Null));
}

#[test]
fn the_simple_page_keeps_its_graphs_under_a_dashboard_without_them() {
    // Goal: arranging one page takes nothing from the other, which shows shipped graphs.
    // Method: show a dashboard of one own graph, and read the Simple page's heat.
    let mut described = Described::open("dashboard-simple");
    described.show(&[json!({"id": "own", "title": "Swap", "reading": "swap_used_bytes"})]);

    result(&mut described.pages, "navigate simple");
    result(&mut described.pages, "part temperature");

    let (_, refused) = described.graph("board-temperature");
    assert_eq!(refused, Value::Null);
}

#[test]
fn the_next_dashboard_draws_its_own_graph_of_the_same_id() {
    // Goal: no reading of the dashboard before stands under the name of the next one's graph.
    // Method: show two whose graphs share an id and draw different readings.
    let mut described = Described::open("dashboard-next");
    described.show(&[json!({"id": "own", "title": "Heat", "reading": "gpu_celsius"})]);

    described.show(&[json!({"id": "own", "title": "Swap", "reading": "swap_used_bytes"})]);

    assert_eq!(described.graph("own"), (json!("2.0 GB"), Value::Null));
}

#[test]
fn the_next_dashboard_splits_another_reading_under_the_same_id() {
    // Goal: whom a graph draws never outlives its description.
    // Method: show the memory of the claude processes and then, under one id, of every process.
    let mut described = Described::open("dashboard-next-split");
    described.show(&[claude_memory()]);
    let mut every = claude_memory();
    every.as_object_mut().unwrap().remove("named");

    described.show(&[every]);

    assert_eq!(described.graph("claude"), (json!("5.0 GB"), Value::Null));
}

#[test]
fn a_description_that_is_no_dashboard_leaves_the_page_as_it_was() {
    // Goal: a slip while editing a description never empties the page.
    // Method: show a right dashboard and then a text cut short.
    let mut described = Described::open("dashboard-cut");
    described.show(&[json!({"id": "own", "title": "Heat", "reading": "gpu_celsius"})]);

    let refused = described.show_text(r#"{"graphs": ["#);

    assert!(refused.starts_with(r#"{"ok":false"#), "{refused}");
    assert_eq!(described.graph("own"), (json!("61 °C"), Value::Null));
}

#[test]
fn a_description_past_its_bound_is_refused() {
    // Goal: a path to some large file by mistake costs the app no memory.
    // Method: show a file of one byte more than a description may have.
    let mut described = Described::open("dashboard-long");

    let refused = described.show_text(&" ".repeat((64 << 10) + 1));

    let bound = "a dashboard's description has at most 65536 bytes";
    assert_eq!(refused, failure(bound));
}

#[test]
fn a_dashboard_needs_an_absolute_path() {
    // Goal: the app refuses a path it would resolve from its own working folder, which is not
    // the sender's. Method: send a relative path.
    let mut described = Described::open("dashboard-relative");

    let refused = described.pages.answer("dashboard boards/mine.json");

    assert_eq!(refused, failure("dashboard needs an absolute path"));
}
