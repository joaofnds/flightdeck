use super::SplitRecorded;
use crate::charts::TimeWindow;
use crate::data::Panel;

const FIRST: u64 = 1_796_126_400;

/// A stack over `span` seconds whose whole is read from second `whole` of it on and whose one App
/// from second `app` on, none where no second has it.
fn stack(span: u64, whole: u64, app: Option<u64>) -> Panel {
    let seconds = 0..u32::try_from(span).unwrap();
    let positions =
        seconds.map(|second| (f64::from(second) + 0.5) / f64::from(u32::try_from(span).unwrap()));
    let values = |from: Option<u64>| {
        let values = (0..span).map(|second| from.is_some_and(|from| second >= from).then_some(1.0));
        values.collect::<Vec<Option<f32>>>()
    };
    let layer = |name: &str, from| {
        let values = values(from);
        serde_json::json!({"name": name, "color": "#4080c0", "values": values})
    };
    let mut mac = layer("Whole Mac", Some(whole));
    mac["stack"] = serde_json::json!(false);
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "network", "title": "Network", "unit": "MB/s", "stack": true,
        "positions": positions.collect::<Vec<_>>(),
        "lines": [layer("Safari", app), layer("Rest of the Mac", app), mac],
    }))
    .unwrap();
    panel.window = Some(TimeWindow { first: FIRST, span });
    panel
}

#[test]
fn a_stack_says_since_when_it_has_its_layers() {
    // Goal: a graph that reaches back past the first reading by App says since when it has them.
    // Method: read the App from a third of the way on, never, and from the start.
    assert_eq!(
        SplitRecorded::of(&stack(300, 0, Some(100))),
        SplitRecorded::Since(FIRST + 100)
    );
    assert_eq!(
        SplitRecorded::of(&stack(300, 0, None)),
        SplitRecorded::Nothing
    );
    assert_eq!(
        SplitRecorded::of(&stack(300, 0, Some(0))),
        SplitRecorded::Whole
    );
}

#[test]
fn seconds_nobody_read_at_all_are_no_missing_layers() {
    // Goal: a recording that began within the range does not say its Apps came later. Method: read
    // everything from the same second on, and read nothing.
    assert_eq!(
        SplitRecorded::of(&stack(300, 100, Some(100))),
        SplitRecorded::Whole
    );
    assert_eq!(
        SplitRecorded::of(&stack(300, 300, None)),
        SplitRecorded::Whole
    );
}

#[test]
fn a_few_seconds_without_layers_are_not_worth_a_word() {
    // Goal: no graph says so each time the recorder starts, which first reads the Apps some seconds
    // after the whole Mac, nor over what is too short to see. Method: miss the Apps for as long as
    // is let pass and a second longer, in a short graph and in a long one.
    assert_eq!(
        SplitRecorded::of(&stack(60, 0, Some(10))),
        SplitRecorded::Whole
    );
    assert_eq!(
        SplitRecorded::of(&stack(60, 0, Some(11))),
        SplitRecorded::Since(FIRST + 11)
    );
    assert_eq!(
        SplitRecorded::of(&stack(3_600, 0, Some(35))),
        SplitRecorded::Whole
    );
    assert_eq!(
        SplitRecorded::of(&stack(3_600, 0, Some(36))),
        SplitRecorded::Since(FIRST + 36)
    );
}
