use recording_files::apps::KeyKind;

use super::AppsUsed;
use crate::live_board::Column;
use crate::live_projection::{AppKeyed, BoardApp};

fn app(name: &str, processor_percent: Option<f64>) -> BoardApp {
    BoardApp {
        key: key(name),
        processor_percent,
        ..BoardApp::together(name.into(), &[])
    }
}

fn key(name: &str) -> AppKeyed {
    (KeyKind::Bundle, name.into())
}

// Goal: the rows of a graph's key add up to its heading, whichever Apps have a layer of their own.
// Method: add up three Apps under the layers of two, one of which the table does not list.
#[test]
fn adds_up_the_apps_with_a_layer_and_those_without() {
    let apps = [
        app("Mail", Some(4.0)),
        app("Zed", Some(2.0)),
        app("Notes", Some(1.0)),
    ];
    let (mail, gone) = (key("Mail"), key("Gone"));

    let used = AppsUsed::of(Column::Processor, &apps, &[&gone, &mail]);

    let expected = AppsUsed {
        layers: vec![None, Some(4.0)],
        others: 3.0,
        all: 7.0,
    };
    assert_eq!(used, Some(expected));
}

// Goal: a part the recording has of no App reads as unknown, never as 0.
// Method: add up an App whose reading of the processor is missing.
#[test]
fn says_nothing_of_a_part_the_table_has_of_no_app() {
    let mail = key("Mail");

    let used = AppsUsed::of(Column::Processor, &[app("Mail", None)], &[&mail]);

    assert_eq!(used, None);
}
