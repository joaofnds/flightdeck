use super::*;
use crate::charts::content::tests::{panel_of, whole};
use crate::charts::picture::tests::spaces;
use crate::live_plot::Look;

/// A minute of a line that reads `reading` at each second.
fn content(reading: f32) -> Arc<Content> {
    let panel = panel_of(&serde_json::json!({
        "id": "cpu", "title": "CPU", "unit": "%",
        "lines": [{"name": "Busy", "color": "#4080c0", "values": vec![reading; 60]}],
    }));
    Arc::new(whole((&panel, Look::Page), gpui::px(300.0)))
}

/// The pixels of the plot of `drawing`.
fn pixels(drawing: &Drawing) -> Vec<u8> {
    let (_, bitmap) = drawing.print().unwrap();
    let picture = bitmap.window_picture(&spaces()).unwrap();
    picture.as_bytes(0).unwrap().to_vec()
}

#[test]
fn a_plot_drawn_on_a_thread_looks_as_one_the_frame_draws() {
    // Goal: which of the two draws a plot is never seen. Method: draw one content both ways and
    // compare every pixel, and look that the thread's shows the line at all.
    let spaces = spaces().drawing;
    let content = content(50.0);
    let mut begun = Drawn::default();
    begun.begin(&content, &spaces);
    assert!(matches!(begun, Drawn::Begun(_)));

    let threaded = pixels(begun.whole(&content, &spaces));

    assert!(begun.is_whole());
    assert_eq!(threaded, pixels(Drawn::default().whole(&content, &spaces)));
    assert!(threaded.iter().any(|byte| *byte != 0));
}

#[test]
fn a_plot_that_keeps_most_of_the_last_one_takes_no_thread() {
    // Goal: the graphs of a page that follows the Mac cost no thread each second. Method: go on
    // from a drawn plot to one that looks the same, and to one whose every reading changed.
    let spaces = spaces().drawing;
    let first = content(50.0);
    for (reading, threaded) in [(50.0, false), (80.0, true)] {
        let mut last = Drawn::default();
        last.whole(&first, &spaces);

        let mut next = last.handed_on();
        next.begin(&content(reading), &spaces);

        assert_eq!(matches!(next, Drawn::Begun(_)), threaded, "{reading}");
    }
}
