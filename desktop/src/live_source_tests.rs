use serde_json::json;

#[path = "live_cpu_history_source_tests.rs"]
mod cpu_history;

#[path = "live_source_hover_tests.rs"]
mod hover;
#[path = "live_process_history_source_tests.rs"]
pub(crate) mod process_history;
#[path = "live_rankings_source_tests.rs"]
pub(crate) mod rankings;
#[path = "live_source_visibility_tests.rs"]
mod visibility;

#[test]
fn an_empty_recording_reports_absence_without_requiring_a_live_ring() {
    // Goal: a valid recording with no saved ticks opens without a fabricated observation.
    // Method: create the real empty store and read it through the normal worker.
    let recording = SealedRecording::empty();

    let snapshot = recording.read(SealedRecording::request()).unwrap();

    assert!(snapshot.selection["second"].is_null());
    assert!(snapshot.selection["selected"].is_null());
    assert_eq!(snapshot.selection.trends_json(), json!([]));
}

#[test]
fn a_split_selection_flattens_to_the_json_it_was_read_from() {
    // Goal: in the desktop build, whose serde_json keeps keys in the order they came and moves
    // the last key into the place of one it removes, a selection split at its boundary still
    // flattens to the JSON it was read from. Method: split a selection whose segments stand
    // among each point's keys, then compare its flattened JSON as `Value` compares it.
    let value = json!({"second": 3, "trends": [
        {"run": "a", "segment": 1, "wall_ns": 2, "publication": 3},
        {"segment": 2, "run": "b"}, {"run": "c", "segment": 3}],
        "selected": null, "summary": {}});

    let selection = viewer::Selection::from_json(value.clone());

    assert_eq!(selection.json(), value);
    assert_eq!(selection.trends().unwrap()[0].point()["publication"], 3);
    assert_eq!(selection.trends().unwrap()[0].segment(), Some(1));
}

#[test]
fn a_store_reading_and_a_saved_reading_name_one_recording() {
    // Goal: a hover the saved minutes answer belongs to the page the Store answered.
    // Method: read one page through each route and compare the recording each names.
    let recording = SealedRecording::new();

    let store_reading = recording.read(SealedRecording::request()).unwrap();
    let saved_reading = recording.read_saved(SealedRecording::request()).unwrap();

    assert_eq!(store_reading.catalog["path"], saved_reading.catalog["path"]);
}

#[test]
fn a_chart_request_carries_the_older_tail_and_a_hover_request_does_not() {
    // Goal: charts get the saved readings older than the full-detail context so a range of 30 or
    // 60 minutes has something to show, while a hover's preview stays cheap. Method: read a
    // recording with a minute sealed long before its newest second, with and without the tail.
    let recording = SealedRecording::with_an_older_minute();
    let mut request = SealedRecording::request();
    request.earlier = crate::live_source::Earlier::Load;

    let charts = recording.read(request.clone()).unwrap();
    request.earlier = crate::live_source::Earlier::Skip;
    let hover = recording.read(request).unwrap();

    let tail = charts.selection["earlier_trends"].as_array().unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0]["wall_ns"], 1_000_000_000_000_u64);
    assert_eq!(
        charts.selection["earlier_stride_seconds"],
        viewer::EARLIER_STRIDE_SECONDS
    );
    assert!(hover.selection.get("earlier_trends").is_none());
    let panels = crate::live_projection::panels("cpu", &charts.selection, None).unwrap();
    assert_eq!(
        panels[0].window,
        Some(crate::chart_axes::TimeWindow {
            first: 0,
            span: 2201
        })
    );
}

#[test]
fn an_exact_inspection_reads_none_of_the_histories_or_the_older_tail_its_page_loads() {
    // Goal: a read of one observation at its second carries none of the histories over a
    // context or the older tail, which would mix the kept context with that second. Method:
    // read a page of a sealed recording the user opened, which loads every history and the older
    // tail, then inspect its newest second through that page's request, as a hover over the page
    // does.
    let recording = SealedRecording::with_an_older_minute();
    let mut page = SealedRecording::request();
    page.earlier = crate::live_source::Earlier::Load;
    let mut worker = Worker::start_recorded(recording.root.clone()).unwrap();
    SealedRecording::read_through(&mut worker, page.clone(), Worker::request).unwrap();
    let mut hover = page;
    hover.second = Some(2200);
    hover.identity = Some(json!({"run":"00000000000000010000000000000002",
        "boot":"00000000000000030000000000000004", "publication":2}));

    let snapshot = SealedRecording::read_through(&mut worker, hover, |worker, request| {
        worker.inspect(exact_inspection_of(&request))
    })
    .unwrap();

    assert_eq!(snapshot.selection["selected"]["publication"], 2);
    assert!(snapshot.selection.get("earlier_trends").is_none());
    assert!(snapshot.resident_history.is_none());
    assert!(snapshot.overview_app_histories.is_none());
}

#[test]
fn a_second_no_reading_names_makes_no_exact_inspection() {
    // Goal: a second no reading names reaches the reader only as a page's read, never as a read
    // of an observation. Method: build an exact inspection of a second with no observation.
    let request = SealedRecording::request();

    let exact_inspection = ExactInspection::of(1001, None, &request);

    assert!(exact_inspection.is_none());
}

#[test]
fn a_reading_that_drops_its_points_lets_go_of_its_older_tail() {
    // Goal: a reading whose page is left holds none of the older tail, which the page's next
    // reading brings again. Method: read a recording with a minute sealed long before its newest
    // second, with the tail, and drop the reading's points.
    let recording = SealedRecording::with_an_older_minute();
    let mut request = SealedRecording::request();
    request.earlier = crate::live_source::Earlier::Load;
    let mut snapshot = recording.read(request).unwrap();
    assert!(snapshot.selection.get("earlier_trends").is_some());

    snapshot.drop_points();

    assert!(snapshot.selection.get("earlier_trends").is_none());
    assert_eq!(
        snapshot.selection["earlier_stride_seconds"],
        viewer::EARLIER_STRIDE_SECONDS
    );
}

#[test]
fn a_computer_request_goes_without_the_older_tail() {
    // Goal: the Computer page, which draws no chart, reads none of the saved readings older than
    // the full-detail context that a chart's request reads. Method: ask for the tail on Computer
    // over a recording with a minute sealed long before its newest second.
    let recording = SealedRecording::with_an_older_minute();
    let mut request = SealedRecording::request();
    request.route = "computer".into();
    request.earlier = crate::live_source::Earlier::Load;

    let snapshot = recording.read(request).unwrap();

    assert!(!snapshot.selection["selected"].is_null());
    assert!(snapshot.selection.get("earlier_trends").is_none());
}

#[test]
fn reader_diagnostics_returns_catalog_without_reading_a_selected_gap() {
    // Goal: diagnostics remains available without projecting a historical selection or trends.
    // Method: use a real sealed store while the committed inspection points into a gap.
    let recording = SealedRecording::new();
    let mut request = SealedRecording::request();
    request.route = "self".into();
    request.second = Some(1001);

    let snapshot = recording.read(request).unwrap();

    assert_eq!(snapshot.catalog["last_second"], 1002);
    assert!(snapshot.selection.is_null());
    assert!(snapshot.cpu_detail.is_none());
    assert!(snapshot.cpu_history.is_none());
}

#[test]
fn a_delivered_saved_source_does_not_poll_its_recording_while_idle() {
    // Goal: opening saved readings performs no idle data-source work after delivery.
    // Method: make the real store invalid after a successful request and step again.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    std::fs::write(recording.root.join("identity"), b"invalid").unwrap();

    let idle = reader.read(&recording);

    assert!(idle.unwrap().is_none());
}

#[test]
fn a_new_saved_request_revalidates_the_source_after_idle() {
    // Goal: an explicit refresh can report a store that became unreadable after opening.
    // Method: invalidate the real identity and submit the next requested generation.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    std::fs::write(recording.root.join("identity"), b"invalid").unwrap();
    reader.command.generation += 1;

    let refreshed = reader.read(&recording);

    assert!(refreshed.is_err());
}

#[test]
fn a_history_route_publishes_its_readings_before_its_app_histories() {
    // Goal: a newly opened page shows its readings without waiting for its slower App histories.
    // Method: read Overview twice through the reader over a real sealed recording.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();

    let first = reader.read(&recording).unwrap().unwrap();
    let second = reader.read(&recording).unwrap().unwrap();

    assert!(first.histories_pending);
    assert_eq!(first.selection["second"], 1002);
    assert!(first.overview_app_histories.is_none());
    assert!(first.resident_history.is_none());
    assert!(!second.histories_pending);
    assert_eq!(second.selection["second"], 1002);
    assert!(overview_ready(&second));
    assert!(resident_ready(&second));
}

#[test]
fn a_page_opened_over_minutes_that_keep_their_app_parts_publishes_its_app_histories_at_once() {
    // Goal: a newly opened page whose saved minutes keep their Apps' parts fills its App charts
    // with its first readings, since reading them replays no saved minute.
    // Method: read Overview once over a sealed recording whose minute keeps its App parts.
    let recording = SealedRecording::with_kept_parts();
    let mut reader = SnapshotReader::new();

    let opened = reader.read(&recording).unwrap().unwrap();

    assert!(!opened.histories_pending);
    assert_eq!(opened.selection["second"], 1002);
    assert!(overview_ready(&opened));
    assert!(resident_ready(&opened));
}

#[test]
fn a_memory_page_opened_over_minutes_that_keep_their_app_parts_publishes_its_history_at_once() {
    // Goal: the Memory page fills its resident chart with its first readings where its saved
    // minutes keep their Apps' parts, as Overview does.
    // Method: read the Memory page once over a sealed recording whose minute keeps its parts.
    let recording = SealedRecording::with_kept_parts();
    let mut reader = SnapshotReader::new();
    reader.command.request.route = "memory".into();

    let opened = reader.read(&recording).unwrap().unwrap();

    assert!(!opened.histories_pending);
    assert!(resident_ready(&opened));
}

#[test]
fn a_page_that_reads_its_app_histories_early_ranks_the_rest_of_its_window_next() {
    // Goal: a page whose first readings brought its App histories still ranks the observations
    // its window keeps no ranks for, in a step straight after, even in a recording no new
    // reading reaches.
    // Method: open Overview over a sealed recording whose minute keeps its parts, then step the
    // reader again.
    let recording = SealedRecording::with_kept_parts();
    let mut reader = SnapshotReader::new();
    reader.read(&recording).unwrap().unwrap();
    let pause = reader.pause();

    let ranked = reader.read(&recording).unwrap();

    assert_eq!(pause, Duration::ZERO);
    assert!(ranked.is_some_and(|snapshot| !snapshot.histories_pending));
}

#[test]
fn a_page_whose_saved_minutes_cannot_be_checked_leaves_its_app_histories_to_its_next_read() {
    // Goal: a failed check of the saved minutes never fails a page's first readings, and the
    // page's next step reads the App histories, which shows the failure.
    // Method: corrupt the App parts of a sealed recording whose minute keeps them, then open
    // Overview.
    let recording = SealedRecording::with_kept_parts();
    recording.corrupt_app_parts();
    let mut reader = SnapshotReader::new();

    let opened = reader.read(&recording).unwrap().unwrap();

    assert!(opened.histories_pending);
    assert!(opened.overview_app_histories.is_none());
}

#[test]
fn pages_of_one_metric_leave_their_app_history_to_their_next_read() {
    // Goal: the first readings of the CPU, energy and storage pages never wait on their App
    // history, since it replays every saved minute of its range, parts kept or not.
    // Method: open each page over a sealed recording whose minute keeps its App parts.
    let recording = SealedRecording::with_kept_parts();
    for route in ["cpu", "energy", "storage"] {
        let mut reader = SnapshotReader::new();
        reader.command.request.route = route.into();

        let opened = reader.read(&recording).unwrap().unwrap();

        assert!(opened.histories_pending, "{route}");
        assert!(opened.app_attribution_history.is_none(), "{route}");
    }
}

#[test]
fn a_followed_page_older_tail_takes_in_a_minute_saved_after_the_session_opened() {
    // Goal: a page that follows the newest second, whose session reads no ring, still draws the
    // minutes saved since. Method: read a page's older tail, save another older minute, and read
    // the tail of a context a minute later.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.command.request.earlier = crate::live_source::Earlier::Load;
    let first = reader.earlier(&recording, 2200);
    assert_eq!(first["earlier_trends"].as_array().unwrap().len(), 1);
    recording.seal_older_minute(1100);

    let later = reader.earlier(&recording, 2260);

    assert_eq!(later["earlier_trends"].as_array().unwrap().len(), 2);
}

#[test]
fn reads_of_a_page_in_one_stretch_share_one_older_tail() {
    // Goal: a page read again within one stretch holds the very list of older points its read
    // before holds, as the session shares it, rather than a copy. Method: read the tail of two
    // contexts a second apart in one stretch, keep both selections, and compare where their
    // tails' points live.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.command.request.earlier = crate::live_source::Earlier::Load;

    let first = reader.earlier_selection(&recording, 2200);
    let second = reader.earlier_selection(&recording, 2201);

    let first_tail = first.get("earlier_trends").unwrap();
    assert_eq!(first_tail.as_array().unwrap().len(), 1);
    assert!(std::ptr::eq(
        first_tail,
        second.get("earlier_trends").unwrap()
    ));
}

#[test]
fn a_session_told_to_list_takes_in_a_minute_saved_after_it_opened() {
    // Goal: a reader whose live readings a Store takes in still learns what was saved since it
    // opened. Method: open the reader's session, save another minute, leave the session be, and
    // then have it list.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    let opened = reader.session_windows(&recording, super::Arrivals::Leave);
    recording.seal_older_minute(1100);

    let left = reader.session_windows(&recording, super::Arrivals::Leave);
    let listed = reader.session_windows(&recording, super::Arrivals::List);

    assert_eq!(left, opened);
    assert_eq!(listed, opened + 1);
}

#[test]
fn a_recording_opened_while_it_records_shows_through_its_newest_saved_minute() {
    // Goal: a saved window reads what the recording saved and none of what it only published, since
    // the Store alone reads the ring. Method: save two readings of a recording, publish a third,
    // and read the recording as saved.
    let mut recording = crate::live_dashboard::input_tests::source_mode::LiveRecording::new();
    recording.publish_resources();
    recording.publish_resources();
    crate::live_source::store_reader::tests::seal_recording(&recording, 0);
    let saved = recording.last_second();
    recording.publish_resources();

    let snapshot = SnapshotReader::new()
        .read_at(&recording.root)
        .unwrap()
        .unwrap();

    assert_eq!(snapshot.catalog["last_second"], saved);
    assert_ne!(saved, recording.last_second());
}

#[test]
fn a_chosen_second_leaves_the_list_to_a_read_of_the_newest() {
    // Goal: choosing a second costs no list, since a list reopens the recording. Method: read the
    // recording, save a minute past its readings, and choose a second it holds.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    let listed = reader.read_complete(&recording).catalog["last_second"].clone();
    recording.seal_older_minute(9000);
    reader.command.generation += 1;
    reader.command.request.second = Some(2200);

    let chosen = reader.read_complete(&recording);

    assert_eq!(chosen.catalog["last_second"], listed);
}

#[test]
fn a_second_saved_before_the_last_list_opens_once_saved() {
    // Goal: a chosen second finds a minute saved since the reader last listed, inside the span it
    // holds. Method: read the recording, save a minute between its readings and choose its second.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    recording.seal_older_minute(1100);
    reader.command.generation += 1;
    reader.command.request.second = Some(1100);

    let chosen = reader.read_complete(&recording);

    assert_eq!(chosen.selection["second"], 1100);
}

#[test]
fn a_second_saved_after_the_last_list_opens_once_saved() {
    // Goal: a chosen second finds a minute saved since the reader last listed, past all it holds.
    // Method: read the recording, save a minute after its newest reading and choose its second.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    recording.seal_older_minute(3000);
    reader.command.generation += 1;
    reader.command.request.second = Some(3000);

    let chosen = reader.read_complete(&recording);

    assert_eq!(chosen.selection["second"], 3000);
}

#[test]
fn a_page_that_reads_its_app_histories_early_reads_an_older_tail_next() {
    // Goal: an opened page whose first readings brought its App histories reads an older tail
    // longer than its session reads at once straight after them.
    // Method: open Overview over a recording whose minutes keep their parts and more of which
    // were sealed before its full detail than its session reads at once, one step at a time.
    let recording = SealedRecording::with_a_long_older_kept_tail();
    let mut reader = SnapshotReader::new();
    reader.command.request.earlier = crate::live_source::Earlier::Load;

    let first = reader.read(&recording).unwrap().unwrap();
    let pause = reader.pause();
    let second = reader
        .read(&recording)
        .unwrap()
        .expect("The reader left the older tail unread");

    assert!(overview_ready(&first));
    assert!(first.histories_pending);
    assert!(first.selection.get("earlier_trends").is_none());
    assert_eq!(pause, Duration::ZERO);
    assert!(!second.histories_pending);
    let tail = second.selection["earlier_trends"].as_array().unwrap();
    assert_eq!(tail.len(), 8);
}

#[test]
fn a_route_without_app_histories_publishes_one_complete_snapshot() {
    // Goal: a page with no App history is read once, with nothing left pending.
    // Method: read the Network page twice through the reader over a real sealed recording.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.command.request.route = "network".into();

    let first = reader.read(&recording).unwrap().unwrap();
    let second = reader.read(&recording).unwrap();

    assert!(!first.histories_pending);
    assert!(second.is_none());
}

#[test]
fn a_newly_opened_page_reads_its_app_histories_without_a_pause() {
    // Goal: the worker reads a page's App histories straight after publishing its readings,
    // since the page shows them as being read until then.
    // Method: read Overview once through the reader over a real sealed recording.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();

    reader.read(&recording).unwrap().unwrap();

    assert_eq!(reader.pause(), Duration::ZERO);
}

#[test]
fn a_newly_opened_page_publishes_its_readings_before_an_older_tail_it_has_to_read() {
    // Goal: an opened page shows its readings without waiting for an older tail longer than its
    // session reads at once, and the worker reads that tail straight after.
    // Method: read the Network page, which has no App histories, over a recording with more
    // minutes sealed before its full detail than its session reads at once, one step at a time.
    let recording = SealedRecording::with_a_long_older_tail();
    let mut reader = SnapshotReader::new();
    reader.command.request.route = "network".into();
    reader.command.request.earlier = crate::live_source::Earlier::Load;

    let first = reader.read(&recording).unwrap().unwrap();
    let pause = reader.pause();
    let second = reader
        .read(&recording)
        .unwrap()
        .expect("The reader left the older tail unread");

    assert!(first.histories_pending);
    assert!(first.selection.get("earlier_trends").is_none());
    assert_eq!(pause, Duration::ZERO);
    assert!(!second.histories_pending);
    let tail = second.selection["earlier_trends"].as_array().unwrap();
    assert_eq!(tail.len(), 8);
}

#[test]
fn a_newly_opened_page_publishes_its_app_histories_before_an_older_tail_it_has_to_read() {
    // Goal: an opened page fills its App charts without waiting for an older tail its charts
    // draw only over a longer range, and the worker reads that tail straight after.
    // Method: read Overview over a recording with more minutes sealed before its full detail
    // than its session reads at once, one step at a time.
    let recording = SealedRecording::with_a_long_older_tail();
    let mut reader = SnapshotReader::new();
    reader.command.request.earlier = crate::live_source::Earlier::Load;
    reader.read(&recording).unwrap().unwrap();

    let histories = reader.read(&recording).unwrap().unwrap();
    let pause = reader.pause();
    let tail = reader
        .read(&recording)
        .unwrap()
        .expect("The reader left the older tail unread");

    assert!(overview_ready(&histories));
    assert!(resident_ready(&histories));
    assert!(histories.selection.get("earlier_trends").is_none());
    assert!(histories.histories_pending);
    assert_eq!(pause, Duration::ZERO);
    assert!(overview_ready(&tail));
    assert_eq!(
        tail.selection["earlier_trends"].as_array().unwrap().len(),
        8
    );
    assert!(!tail.histories_pending);
}

#[test]
fn a_new_request_of_a_page_still_reads_its_app_histories_before_an_older_tail_it_has_to_read() {
    // Goal: a page asked for again before its App histories arrive, as a window that settles
    // its size at launch asks, still fills its App charts before reading the older tail.
    // Method: read Overview once over a recording with more minutes sealed before its full
    // detail than its session reads at once, ask for it again under a new generation, and read
    // one step at a time.
    let recording = SealedRecording::with_a_long_older_tail();
    let mut reader = SnapshotReader::new();
    reader.command.request.earlier = crate::live_source::Earlier::Load;
    reader.read(&recording).unwrap().unwrap();
    reader.command.generation += 1;

    let histories = reader.read(&recording).unwrap().unwrap();
    let tail = reader
        .read(&recording)
        .unwrap()
        .expect("The reader left the older tail unread");

    assert!(overview_ready(&histories));
    assert!(histories.selection.get("earlier_trends").is_none());
    assert!(histories.histories_pending);
    assert_eq!(
        tail.selection["earlier_trends"].as_array().unwrap().len(),
        8
    );
    assert!(!tail.histories_pending);
}

#[test]
fn a_newly_opened_page_completes_with_its_app_histories_where_its_session_keeps_the_tail() {
    // Goal: a page whose older tail its session already keeps takes no step past its App
    // histories.
    // Method: read the Network page to the end, then open Memory at the same newest second and read
    // two steps.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.command.request.route = "network".into();
    reader.command.request.earlier = crate::live_source::Earlier::Load;
    reader.read_complete(&recording);
    reader.command.generation += 1;
    reader.command.request.route = "memory".into();
    reader.read(&recording).unwrap().unwrap();

    let histories = reader.read(&recording).unwrap().unwrap();
    let pause = reader.pause();

    assert!(resident_ready(&histories));
    assert_eq!(
        histories.selection["earlier_trends"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!histories.histories_pending);
    assert_eq!(pause, super::POLL_INTERVAL);
}

#[test]
fn a_newly_opened_page_brings_the_older_tail_its_session_keeps_with_its_readings() {
    // Goal: a page opened after another read the same older tail shows it at once.
    // Method: read the Network page to the end, then open Memory at the same newest second.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.command.request.route = "network".into();
    reader.command.request.earlier = crate::live_source::Earlier::Load;
    reader.read_complete(&recording);
    reader.command.generation += 1;
    reader.command.request.route = "memory".into();

    let opened = reader.read(&recording).unwrap().unwrap();

    let tail = opened.selection["earlier_trends"].as_array().unwrap();
    assert_eq!(tail.len(), 1);
}

#[test]
fn a_newly_opened_page_reads_with_its_readings_a_minute_its_older_tail_newly_reaches() {
    // Goal: a page opened while the reader follows the newest second shows the older tail with
    // its first readings where its session lacks only a minute of it, as the tail of the newest
    // second reaches a new minute about once a minute.
    // Method: read the Network page to the end, save another older minute, then open the Battery
    // page at the same newest second.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.command.request.route = "network".into();
    reader.command.request.earlier = crate::live_source::Earlier::Load;
    reader.read_complete(&recording);
    recording.seal_older_minute(1100);
    reader.command.generation += 1;
    reader.command.request.route = "battery".into();

    let opened = reader.read(&recording).unwrap().unwrap();

    assert!(!opened.histories_pending);
    let tail = opened.selection["earlier_trends"].as_array().unwrap();
    assert_eq!(tail.len(), 2);
}

#[test]
fn a_handed_over_reader_reads_the_next_windows_page_as_newly_opened() {
    // Goal: a window opened over a kept reader shows its readings before its App histories, as
    // it would over a new reader, whatever page the closed window showed last.
    // Method: read Overview to the end, hand the reader over, request Overview through the
    // kept handle, and step the reader's mailbox and read.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    let mut kept = reader.hand_over();
    kept.request(SealedRecording::request()).unwrap();

    let received = reader.receive();
    let reopened = reader.read(&recording).unwrap().unwrap();

    assert_eq!(received, (super::Received::Taken, true));
    assert!(reopened.histories_pending);
}

#[test]
fn a_rested_reader_keeps_what_its_session_cached_within_the_interval() {
    // Goal: a look at an earlier stretch of the recording soon after a reader rests reads what
    // the session cached, so the reader keeps it until the kept interval is over.
    // Method: read Overview to the end from the saved minutes, rest the reader as a window that
    // hides or draws from the store's View does, step it as the worker does a nanosecond before
    // the interval is over, and compare the session's cache.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    let cached_bytes = reader.session().app_history_bytes();
    assert!(cached_bytes > 0);
    let _kept = reader.hand_over();
    reader.receive();
    let rested = reader.reader.page_caches_unread_since.unwrap();

    reader.step_resting_at(
        &recording.root,
        (rested + super::PAGE_CACHES_KEEP_INTERVAL)
            .checked_sub(Duration::from_nanos(1))
            .unwrap(),
    );

    assert_eq!(reader.session().app_history_bytes(), cached_bytes);
}

#[test]
fn a_rested_reader_lets_go_of_what_its_session_cached_once_the_interval_is_over() {
    // Goal: the app keeps none of what the saved minutes cached for a page for as long as it
    // runs, so the worker of a reader that has rested for the kept interval lets go of it.
    // Method: read Overview to the end from the saved minutes, rest the reader as a window that
    // hides or draws from the store's View does, step it as the worker does once the interval
    // is over, and read the session's cache.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    assert!(reader.session().app_history_bytes() > 0);
    let _kept = reader.hand_over();
    reader.receive();
    let rested = reader.reader.page_caches_unread_since.unwrap();

    reader.step_resting_at(&recording.root, rested + super::PAGE_CACHES_KEEP_INTERVAL);

    assert_eq!(reader.session().app_history_bytes(), 0);
}

#[test]
fn a_rested_reader_lets_go_of_its_older_tail_once_the_interval_is_over() {
    // Goal: the app keeps none of a page's older tail for as long as its reader rests, so the
    // worker of a reader that has rested for the kept interval lets go of it.
    // Method: read Network with its older tail to the end from the saved minutes, rest the
    // reader as a hidden window's rests, step it as the worker does once the interval is over,
    // and ask the session for the tail it keeps.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    let last = reader.network_with_its_older_tail(&recording);
    let _kept = reader.hand_over();
    reader.receive();
    let rested = reader.reader.earlier_tail_unread_since.unwrap();

    reader.step_resting_at(&recording.root, rested + super::EARLIER_TAIL_KEEP_INTERVAL);

    assert!(
        reader
            .session()
            .earlier_context_kept(last)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_reader_rested_again_lets_go_of_its_older_tail_an_interval_after_its_first_rest() {
    // Goal: a rested window that macOS hides or shows again rests its reader again and asks it
    // for nothing, so nothing has read the tail since the first rest, and the interval counts
    // from that rest however often the window is hidden and shown.
    // Method: read Network with its older tail to the end from the saved minutes, rest the
    // reader, rest it again as a hidden window's rests, step it as the worker does an interval
    // after the first rest, and ask the session for the tail it keeps.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    let last = reader.network_with_its_older_tail(&recording);
    let _kept = reader.hand_over();
    reader.receive();
    let rested = reader.reader.earlier_tail_unread_since.unwrap();
    let _kept_again = reader.hand_over();
    reader.receive();

    reader.step_resting_at(&recording.root, rested + super::EARLIER_TAIL_KEEP_INTERVAL);

    assert!(
        reader
            .session()
            .earlier_context_kept(last)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_rested_reader_asked_for_a_read_without_the_tail_lets_go_of_it_an_interval_after_its_rest() {
    // Goal: a hover's read of one second goes without the older tail, so such a request to a
    // rested reader reads none of the tail, and the interval still counts from the rest.
    // Method: read Network with its older tail to the end from the saved minutes, rest the
    // reader, ask it through the kept handle for the page without its older tail, step it with
    // that page as the worker does an interval after the rest, and ask the session for the tail
    // it keeps.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    let last = reader.network_with_its_older_tail(&recording);
    let mut kept = reader.hand_over();
    reader.receive();
    let rested = reader.reader.earlier_tail_unread_since.unwrap();
    let mut request = SealedRecording::request();
    request.route = "network".into();
    request.earlier = crate::live_source::Earlier::Skip;
    kept.request(request).unwrap();
    assert!(reader.receive().1);

    reader.step_at(&recording.root, rested + super::EARLIER_TAIL_KEEP_INTERVAL);

    assert!(
        reader
            .session()
            .earlier_context_kept(last)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_page_asked_for_again_after_its_reader_rested_keeps_its_older_tail_past_the_interval() {
    // Goal: a page asked for again reads its older tail every reading, so the rest before the
    // request lets go of nothing once the interval since that rest is over.
    // Method: read Network with its older tail to the end from the saved minutes, rest the
    // reader, ask for the page again through the kept handle, step the reader with the page as
    // the worker does once the interval since the rest is over, and ask the session for the
    // tail it keeps.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    let last = reader.network_with_its_older_tail(&recording);
    let mut kept = reader.hand_over();
    reader.receive();
    let rested = reader.reader.earlier_tail_unread_since.unwrap();
    let mut request = SealedRecording::request();
    request.route = "network".into();
    request.earlier = crate::live_source::Earlier::Load;
    kept.request(request).unwrap();
    assert!(reader.receive().1);

    reader.step_at(&recording.root, rested + super::EARLIER_TAIL_KEEP_INTERVAL);

    assert!(
        reader
            .session()
            .earlier_context_kept(last)
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_page_returned_to_within_the_interval_after_its_reader_rested_reads_no_older_minute() {
    // Goal: a return to a page soon after its reader rests draws the older tail the session
    // kept, so the reader keeps the tail until the kept interval is over.
    // Method: read Network with its older tail to the end from the saved minutes, rest the
    // reader, step it as the worker does a nanosecond before the interval is over, ask for the
    // page again through the kept handle, then read its older tail as the returned page does,
    // counting the saved tables it decodes.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    let last = reader.network_with_its_older_tail(&recording);
    let mut kept = reader.hand_over();
    reader.receive();
    let rested = reader.reader.earlier_tail_unread_since.unwrap();
    reader.step_resting_at(
        &recording.root,
        (rested + super::EARLIER_TAIL_KEEP_INTERVAL)
            .checked_sub(Duration::from_nanos(1))
            .unwrap(),
    );
    let mut request = SealedRecording::request();
    request.route = "network".into();
    request.earlier = crate::live_source::Earlier::Load;
    kept.request(request).unwrap();
    assert!(reader.receive().1);
    let measured = persistence::work::observe();

    let returned = reader.earlier(&recording, last);

    assert_eq!(returned["earlier_trends"].as_array().unwrap().len(), 1);
    assert_eq!(measured.counts().saved_tables, 0);
}

#[test]
fn a_page_the_saved_minutes_answer_after_its_reader_rested_keeps_what_the_session_cached() {
    // Goal: the saved minutes answer a page with what the session cached, so a page they answer
    // after the reader rested keeps it however long ago the reader rested.
    // Method: read Overview to the end from the saved minutes, rest the reader, ask for the page
    // through the kept handle, lease the reader as the worker that read the page does until it
    // has read it again, step it as the worker does twice the interval later, and compare the
    // session's cache.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    let cached_bytes = reader.session().app_history_bytes();
    assert!(cached_bytes > 0);
    let mut kept = reader.hand_over();
    kept.request(SealedRecording::request()).unwrap();
    let mut command = Some(SnapshotReader::command());

    let taken = reader.lease(&recording.root, &mut command, 1);
    let read = reader.lease(&recording.root, &mut command, 1);
    super::worker_step(
        &recording.root,
        &reader.shared,
        &mut reader.reader,
        &mut command,
        std::time::Instant::now() + 2 * super::PAGE_CACHES_KEEP_INTERVAL,
    );

    assert_eq!(
        (taken, read),
        (super::Lease::Renewed, super::Lease::Renewed)
    );
    assert!(reader.shared.mailbox.lock().unwrap().output.is_some());
    assert_eq!(reader.session().app_history_bytes(), cached_bytes);
}

#[test]
fn a_reader_rested_on_a_held_second_lets_go_once_the_interval_is_over() {
    // Goal: a window shown again on a held second draws the snapshot it kept and asks its reader
    // for nothing, so a reader rested on a held second lets go as any rested reader does, and a
    // window left hidden on a hold keeps none of the caches for as long as it stays hidden.
    // Method: read Overview to the end from the saved minutes, hold a second, rest the reader as
    // a hidden window's rests, step it as the worker does once the interval is over, and read
    // the session's cache.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    assert!(reader.session().app_history_bytes() > 0);
    reader.command.request.second = Some(1001);
    let _kept = reader.hand_over();
    reader.receive();
    let rested = reader.reader.page_caches_unread_since.unwrap();

    reader.step_resting_at(&recording.root, rested + super::PAGE_CACHES_KEEP_INTERVAL);

    assert_eq!(reader.session().app_history_bytes(), 0);
}

#[test]
fn a_resting_reader_with_nothing_to_let_go_of_waits_to_be_asked() {
    // Goal: a resting reader whose session keeps nothing it waits to let go of steps only when a
    // request, a rest or a stop wakes it, and not at the worker's pace.
    // Method: step a reader that never read as the worker does while no page reads, and read
    // its pause.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();

    let pause = reader.step_resting_at(&recording.root, std::time::Instant::now());

    assert_eq!(pause, super::REST_PAUSE_MAX);
}

#[test]
fn a_rested_reader_pauses_until_its_page_caches_are_due_and_then_lets_go_of_them() {
    // Goal: a resting reader steps once for what its session cached for a page, at the instant
    // the kept interval is over, and lets go of it in that step.
    // Method: read Overview to the end from the saved minutes, rest the reader, leave only the
    // page caches pending, as an older tail let go of first leaves them, step it at the rest and
    // again once the pause it returned is over, and read the session's cache.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read_complete(&recording);
    assert!(reader.session().app_history_bytes() > 0);
    let _kept = reader.hand_over();
    reader.receive();
    reader.reader.earlier_tail_unread_since = None;
    let rested = reader.reader.page_caches_unread_since.unwrap();

    let pause = reader.step_resting_at(&recording.root, rested);
    let after = reader.step_resting_at(&recording.root, rested + pause);

    assert_eq!(pause, super::PAGE_CACHES_KEEP_INTERVAL);
    assert_eq!(reader.session().app_history_bytes(), 0);
    assert_eq!(after, super::REST_PAUSE_MAX);
}

#[test]
fn a_rested_reader_pauses_until_its_older_tail_is_due_and_then_lets_go_of_it() {
    // Goal: a resting reader steps once for its older tail, at the instant the kept interval is
    // over, and lets go of it in that step.
    // Method: read Network with its older tail to the end from the saved minutes, rest the
    // reader, leave only the tail pending, as page caches let go of first leave it, step it at
    // the rest and again once the pause it returned is over, and ask the session for the tail.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    let last = reader.network_with_its_older_tail(&recording);
    let _kept = reader.hand_over();
    reader.receive();
    reader.reader.page_caches_unread_since = None;
    let rested = reader.reader.earlier_tail_unread_since.unwrap();

    let pause = reader.step_resting_at(&recording.root, rested);
    reader.step_resting_at(&recording.root, rested + pause);

    assert_eq!(pause, super::EARLIER_TAIL_KEEP_INTERVAL);
    assert!(
        reader
            .session()
            .earlier_context_kept(last)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_resting_reader_pauses_until_the_first_of_what_it_keeps_is_due() {
    // Goal: where the page caches and the older tail both wait to be let go of, the one due
    // first sets the pause, so neither is let go of late.
    // Method: a resting reader whose older tail went unread a second before its page caches,
    // stepped at the later of the two instants, and its pause.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    let caches_unread = std::time::Instant::now();
    let tail_unread = caches_unread.checked_sub(Duration::from_secs(1)).unwrap();
    reader.reader.page_caches_unread_since = Some(caches_unread);
    reader.reader.earlier_tail_unread_since = Some(tail_unread);

    let pause = reader.step_resting_at(&recording.root, caches_unread);

    assert_eq!(
        pause,
        super::EARLIER_TAIL_KEEP_INTERVAL
            .checked_sub(Duration::from_secs(1))
            .unwrap()
    );
}

#[test]
fn a_resting_reader_pauses_until_its_page_caches_are_due_where_they_go_unread_first() {
    // Goal: where the page caches went unread before the older tail, they set the pause, so
    // the pause takes the earlier of the two and not the tail's whenever it waits.
    // Method: a resting reader whose page caches went unread a second before its older tail,
    // stepped at the later of the two instants, and its pause.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    let tail_unread = std::time::Instant::now();
    let caches_unread = tail_unread.checked_sub(Duration::from_secs(1)).unwrap();
    reader.reader.page_caches_unread_since = Some(caches_unread);
    reader.reader.earlier_tail_unread_since = Some(tail_unread);

    let pause = reader.step_resting_at(&recording.root, tail_unread);

    assert_eq!(
        pause,
        super::PAGE_CACHES_KEEP_INTERVAL
            .checked_sub(Duration::from_secs(1))
            .unwrap()
    );
}

#[test]
fn a_handed_over_reader_leaves_its_session_where_it_is() {
    // Goal: a reader reads and publishes nothing while it rests, since the store goes on
    // following the recording and reading it here too would take in each minute twice.
    // Method: read the saved minutes, hand the reader over idle, save a newer minute, and step
    // the reader as the worker does.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.read_at(&recording.root).unwrap().unwrap();
    let _kept = reader.hand_over();
    recording.seal_older_minute(3000);

    let received = reader.receive();
    let rested = reader.reader.page_caches_unread_since.unwrap();
    let pause = reader.step_resting_at(&recording.root, rested);

    assert_eq!(received, (super::Received::Continued, false));
    assert_eq!(pause, super::PAGE_CACHES_KEEP_INTERVAL);
    assert!(reader.shared.mailbox.lock().unwrap().output.is_none());
    assert_eq!(reader.session().catalog()["last_second"], 2200);
}

#[test]
fn a_fresh_replacement_reader_waits_for_a_request_without_opening_live_data() {
    // Goal: a restored pin's fresh worker stays idle even before its first command arrives.
    // Method: step the actual initial worker policy over a readable recording without a command.
    let recording = SealedRecording::new();
    let shared = Arc::new(super::Shared::new());
    let mut reader = SnapshotReader::new();

    super::worker_step(
        &recording.root,
        &shared,
        &mut reader.reader,
        &mut None,
        std::time::Instant::now(),
    );

    assert!(reader.reader.session.is_none());
}

#[test]
fn a_chosen_reading_keeps_its_context_while_deferred_work_finishes() {
    // Goal: finishing a held request keeps the endpoint captured by its first snapshot.
    // Method: hold the newest saved second, save a newer minute between Overview's initial
    // snapshot and the step that finishes its App histories, and compare the two.
    let recording = SealedRecording::with_an_older_minute();
    let mut reader = SnapshotReader::new();
    reader.command.request.second = Some(2200);
    let first = reader.read_at(&recording.root).unwrap().unwrap();
    assert!(first.histories_pending);
    assert_eq!(first.selection["context_last_second"], 2200);

    recording.seal_older_minute(2300);
    let completed = reader.read_at(&recording.root).unwrap().unwrap();

    assert!(!completed.histories_pending);
    assert_eq!(completed.selection["selected"], first.selection["selected"]);
    assert_eq!(completed.selection["context_last_second"], 2200);
}

#[test]
fn a_request_to_a_resting_reader_lets_its_step_finish() {
    // Goal: a first request cancels nothing, since a resting reader has no read to give up.
    // Method: let the reader rest, then send it a request and compare the cancellation epoch.
    let mut reader = SnapshotReader::new();
    let mut kept = reader.hand_over();
    reader.receive();
    let epoch = reader.shared.cancellation.epoch();

    kept.request(SealedRecording::request()).unwrap();

    assert_eq!(reader.shared.cancellation.epoch(), epoch);
}

#[test]
fn a_request_to_a_reading_reader_cancels_its_read() {
    // Goal: a page the window no longer wants stops being read as soon as another is asked for.
    // Method: let the resting reader take a request and step again with no other waiting, as it
    // does while it reads the page, then send another request and compare the epoch.
    let mut reader = SnapshotReader::new();
    let mut kept = reader.hand_over();
    reader.receive();
    kept.request(SealedRecording::request()).unwrap();
    reader.receive();
    reader.receive();
    let epoch = reader.shared.cancellation.epoch();

    kept.request(SealedRecording::request()).unwrap();

    assert!(reader.shared.cancellation.epoch() > epoch);
}

#[test]
fn a_window_that_takes_the_resting_reader_renews_its_step_limit() {
    // Goal: a reader kept across windows gives each window the full step limit, so a window
    // opened days after the app started never finds its reader at the limit.
    // Method: request a page from a resting reader, and run the worker's steps over it.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    let mut kept = reader.hand_over();
    kept.request(SealedRecording::request()).unwrap();

    let lease = reader.lease(&recording.root, &mut None, 1);

    assert_eq!(lease, super::Lease::Renewed);
}

#[test]
fn a_window_automatically_reads_the_next_batch_when_its_step_run_ends() {
    // Goal: the worker renews exhausted step runs without the window restarting it.
    // Method: start the real worker over a Store with one-step runs, and read a reading published
    // after the first read.
    let mut recording = crate::live_dashboard::input_tests::source_mode::LiveRecording::new();
    recording.publish_resources();
    let store = viewer::store::Store::start_with_budget(
        &recording.root,
        Arc::new(viewer::store::ByteBudget::new(256 * 1024 * 1024)),
    )
    .unwrap();
    let mut worker =
        Worker::start_reader(recording.root.clone(), Some(store.query_handle()), 1).unwrap();
    let first =
        SealedRecording::read_through(&mut worker, SealedRecording::request(), Worker::request)
            .unwrap();

    recording.publish_resources();
    let next = (0..1000).find_map(|_attempt| {
        let page =
            SealedRecording::read_through(&mut worker, SealedRecording::request(), Worker::request)
                .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        (page.selection["selected"]["publication"] == 2).then_some(page)
    });

    assert_eq!(first.selection["selected"]["publication"], 1);
    assert!(next.is_some());
}

#[test]
fn a_stopped_reader_ends_without_renewing_its_steps() {
    // Goal: renewing exhausted step runs never prevents an explicit shutdown.
    // Method: stop a reader before a one-step lease and check it ends without reading.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader
        .shared
        .stopped
        .store(true, std::sync::atomic::Ordering::Release);

    let lease = reader.lease(&recording.root, &mut Some(SnapshotReader::command()), 1);

    assert_eq!(lease, super::Lease::Ended);
    assert!(reader.shared.mailbox.lock().unwrap().output.is_none());
}

#[test]
fn a_reader_with_a_broken_mailbox_ends_without_renewing_its_steps() {
    // Goal: step renewal never keeps a worker running after its mailbox fails.
    // Method: poison the reader's real mailbox and run a positive-step lease over it.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    let shared = Arc::clone(&reader.shared);
    let failed = std::thread::spawn(move || {
        let _mailbox = shared.mailbox.lock().unwrap();
        panic!("Poison the fixture mailbox");
    })
    .join();
    assert!(failed.is_err());

    let lease = reader.lease(&recording.root, &mut Some(SnapshotReader::command()), 1);

    assert_eq!(lease, super::Lease::Ended);
    assert!(
        reader
            .shared
            .stopped
            .load(std::sync::atomic::Ordering::Acquire)
    );
}

#[test]
fn a_read_the_closed_window_asked_for_never_reaches_the_next_window() {
    // Goal: the window opened over a kept reader never shows the page the closed window read.
    // Method: hand the reader over, then publish a read under the closed window's generation.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    let mut kept = reader.hand_over();
    let read = reader.step(&recording).unwrap();

    super::worker_publish(&reader.shared, reader.command.generation, read);

    assert!(kept.take().unwrap().is_none());
}

#[test]
fn a_kept_reader_answers_requests_after_the_closed_window_drops_its_handle() {
    // Goal: closing the window that handed its reader on leaves the reader running.
    // Method: read Overview through a worker, hand its reader over, drop the handle left
    // behind, and read Overview through the kept handle.
    let recording = SealedRecording::new();
    let mut worker = Worker::start(recording.root.clone()).unwrap();
    SealedRecording::read_through(&mut worker, SealedRecording::request(), Worker::request)
        .unwrap();
    let mut kept = worker.hand_over().unwrap().unwrap();
    drop(worker);

    let snapshot =
        SealedRecording::read_through(&mut kept, SealedRecording::request(), Worker::request);

    assert_eq!(snapshot.unwrap().selection["second"], 1002);
}

#[test]
fn a_handle_that_handed_its_reader_over_refuses_requests() {
    // Goal: a closed window's handle can never steer the reader the next window reads through.
    // Method: hand a worker's reader over and send a request through the handle left behind.
    let recording = SealedRecording::new();
    let mut worker = Worker::start(recording.root.clone()).unwrap();
    let kept = worker.hand_over().unwrap();

    let refused = worker.request(SealedRecording::request());

    assert!(kept.is_some());
    assert!(refused.is_err());
}

#[test]
fn a_handle_that_handed_its_reader_over_hands_nothing_more() {
    // Goal: the reader the next window reads through is never lost to a second hand-over.
    // Method: hand a worker's reader over twice.
    let recording = SealedRecording::new();
    let mut worker = Worker::start(recording.root.clone()).unwrap();
    let kept = worker.hand_over().unwrap();

    let again = worker.hand_over();

    assert!(kept.is_some());
    assert!(again.is_err());
}

#[test]
fn the_worker_pauses_once_a_page_has_all_it_asked_for() {
    // Goal: the worker polls at its own pace once the page's App histories are read.
    // Method: read Overview until complete through the reader over a real sealed recording.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();

    reader.read_complete(&recording);

    assert_eq!(reader.pause(), super::POLL_INTERVAL);
}

#[test]
fn a_failed_read_of_a_pages_app_histories_pauses_before_its_retry() {
    // Goal: a failed read of a page's App histories never sets the worker spinning until the
    // read is retried.
    // Method: publish Overview's readings, make the real store invalid, then step the reader.
    let recording = SealedRecording::new();
    let mut reader = SnapshotReader::new();
    reader.read(&recording).unwrap().unwrap();
    std::fs::write(recording.root.join("identity"), b"invalid").unwrap();

    let failed = reader.step(&recording);

    assert!(matches!(failed, Some(Update::Failed { .. })));
    assert_eq!(reader.pause(), super::POLL_INTERVAL);
}

#[test]
fn an_update_the_worker_leaves_wakes_the_page_once() {
    // Goal: each update the worker leaves for the window wakes the page once, so the page takes
    // it as it lands rather than at its next tick.
    // Method: give a worker's shared state a waker that counts, publish one update for the
    // window's command, and count the wakes.
    let shared = std::sync::Arc::new(super::Shared::new());
    let (woken, _) = an_update_the_worker_leaves_counted(&shared);
    let generation = an_update_the_worker_leaves_generation(&shared);

    super::worker_publish(
        &shared,
        generation,
        an_update_the_worker_leaves_failure(generation),
    );

    assert_eq!(woken.load(std::sync::atomic::Ordering::Acquire), 1);
}

#[test]
fn an_update_the_worker_leaves_wakes_the_page_with_the_mailbox_let_go() {
    // Goal: the page's wake runs once the worker lets go of the mailbox, so a page that takes the
    // update at once never waits on the lock the worker holds.
    // Method: give a worker's shared state a waker that counts the wakes that find the mailbox
    // free, publish one update for the window's command, and count them.
    let shared = std::sync::Arc::new(super::Shared::new());
    let (_, free) = an_update_the_worker_leaves_counted(&shared);
    let generation = an_update_the_worker_leaves_generation(&shared);

    super::worker_publish(
        &shared,
        generation,
        an_update_the_worker_leaves_failure(generation),
    );

    assert_eq!(free.load(std::sync::atomic::Ordering::Acquire), 1);
}

#[test]
fn an_update_for_another_command_wakes_no_page() {
    // Goal: an update the mailbox refuses, since it answers a command other than the window's
    // last, leaves the page nothing to take and so wakes it for nothing.
    // Method: give a worker's shared state a waker that counts, publish one update for a command
    // other than the window's last, and count the wakes.
    let shared = std::sync::Arc::new(super::Shared::new());
    let (woken, _) = an_update_the_worker_leaves_counted(&shared);
    let other = an_update_the_worker_leaves_generation(&shared) + 1;

    super::worker_publish(&shared, other, an_update_the_worker_leaves_failure(other));

    assert_eq!(woken.load(std::sync::atomic::Ordering::Acquire), 0);
}

/// Has `shared` wake a page that counts its wakes, and the wakes that found the mailbox free.
fn an_update_the_worker_leaves_counted(
    shared: &std::sync::Arc<super::Shared>,
) -> (
    std::sync::Arc<std::sync::atomic::AtomicU32>,
    std::sync::Arc<std::sync::atomic::AtomicU32>,
) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    let woken = Arc::new(AtomicU32::new(0));
    let free = Arc::new(AtomicU32::new(0));
    let (counted, counted_free) = (Arc::clone(&woken), Arc::clone(&free));
    let mailbox = Arc::downgrade(shared);
    shared.wake_page_with(Box::new(move || {
        counted.fetch_add(1, Ordering::AcqRel);
        let shared = mailbox.upgrade().unwrap();
        if shared.mailbox.try_lock().is_ok() {
            counted_free.fetch_add(1, Ordering::AcqRel);
        }
    }));

    (woken, free)
}

/// The generation of the window's last command, which `shared`'s mailbox holds.
fn an_update_the_worker_leaves_generation(shared: &super::Shared) -> u64 {
    shared.mailbox.lock().unwrap().generation
}

/// An update answering the window's command of `generation`.
fn an_update_the_worker_leaves_failure(generation: u64) -> Update {
    Update::Failed {
        generation,
        message: "the test's update".to_owned(),
    }
}

/// Whether the snapshot carries the Overview's App histories, each read rather than failed.
pub(crate) fn overview_ready(snapshot: &super::Snapshot) -> bool {
    use crate::live_app_attribution_history::AppAttributionHistory;
    let Some(histories) = &snapshot.overview_app_histories else {
        return false;
    };
    let ready =
        |history: &AppAttributionHistory| matches!(history, AppAttributionHistory::Ready(_));

    ready(&histories.cpu) && ready(&histories.power) && ready(&histories.disk)
}

/// Whether the snapshot carries the resident history, read rather than failed.
fn resident_ready(snapshot: &super::Snapshot) -> bool {
    snapshot
        .resident_history
        .as_deref()
        .map(|value| &**value)
        .is_some_and(|history| {
            matches!(
                history,
                crate::live_resident_history::ResidentHistory::Ready(_)
            )
        })
}

struct SnapshotReader {
    reader: super::Reader,
    command: super::Command,
    shared: Arc<Shared>,
}

impl SnapshotReader {
    fn new() -> Self {
        Self {
            reader: super::Reader {
                session: None,
                store: None,
                last_catalog: None,
                last_generation: 0,
                last_route: String::new(),
                pending: None,
                deferred_listing_last_second: None,
                page_caches_unread_since: None,
                earlier_tail_unread_since: None,
                retry_after: std::time::Instant::now(),
            },
            command: Self::command(),
            shared: Arc::new(Self::shared()),
        }
    }

    /// A worker's shared state whose window sent the command of generation 1, which the worker
    /// reads rather than resting.
    fn shared() -> Shared {
        let shared = Shared::new();
        let mut mailbox = shared.mailbox.lock().unwrap();
        mailbox.generation = 1;
        mailbox.resting = false;
        drop(mailbox);

        shared
    }

    fn command() -> super::Command {
        super::Command {
            generation: 1,
            epoch: 0,
            request: SealedRecording::request(),
            context: super::Context::Select,
        }
    }

    fn read(
        &mut self,
        recording: &SealedRecording,
    ) -> Result<Option<Box<super::Snapshot>>, String> {
        self.read_at(&recording.root)
    }

    /// How many saved minutes the reader's session knows once it has done `arrivals`.
    fn session_windows(&mut self, recording: &SealedRecording, arrivals: super::Arrivals) -> u64 {
        let session = super::reader_snapshot_session(
            &mut self.reader.session,
            &recording.root,
            &self.command,
            &self.shared,
            arrivals,
        )
        .unwrap();

        session.catalog()["windows"].as_u64().unwrap()
    }

    /// What a page's older tail adds to a selection whose context ends at `last_second`.
    fn earlier(&mut self, recording: &SealedRecording, last_second: u64) -> serde_json::Value {
        self.earlier_selection(recording, last_second).json()
    }

    /// A selection whose context ends at `last_second`, with the page's older tail added.
    fn earlier_selection(
        &mut self,
        recording: &SealedRecording,
        last_second: u64,
    ) -> viewer::Selection {
        let mut selection =
            viewer::Selection::from_json(json!({"context_last_second": last_second}));
        let pending = super::store_reader::read_earlier_selection(
            &mut self.reader,
            &recording.root,
            &self.command,
            &self.shared,
            false,
            &mut selection,
        );
        assert!(!pending);

        selection
    }

    fn read_at(&mut self, root: &std::path::Path) -> Result<Option<Box<super::Snapshot>>, String> {
        super::reader_snapshot(&mut self.reader, root, &mut self.command, &self.shared)
    }

    /// Hands the reader over as a closing window does, through a handle without a thread, so
    /// the test steps the reader itself.
    fn hand_over(&self) -> Worker {
        let mut closing = Worker {
            store: None,
            root: std::path::PathBuf::new(),
            shared: Arc::clone(&self.shared),
            thread: None,
            mode: crate::live_source_mode::SourceMode::Live,
            store_handle: None,
        };
        closing.hand_over().unwrap().unwrap()
    }

    /// Takes the mailbox as the worker does at the top of a step, and tells whether the reader
    /// is left with a page to read.
    fn receive(&mut self) -> (super::Received, bool) {
        let mut command = Some(std::mem::replace(&mut self.command, Self::command()));
        let received = super::worker_receive(&self.shared, &mut self.reader, &mut command);
        let reading = command.is_some();
        if let Some(command) = command {
            self.command = command;
        }
        (received, reading)
    }

    /// Steps the reader as the worker does while no page reads, and returns its pause.
    fn step_resting(&mut self, root: &std::path::Path) -> Duration {
        self.step_resting_at(root, std::time::Instant::now())
    }

    /// Steps the reader as the worker does at `now` while no page reads, and returns its pause.
    fn step_resting_at(&mut self, root: &std::path::Path, now: std::time::Instant) -> Duration {
        super::worker_step(root, &self.shared, &mut self.reader, &mut None, now)
    }

    /// Steps the reader as the worker does at `now` with the page it reads.
    fn step_at(&mut self, root: &std::path::Path, now: std::time::Instant) {
        let mut command = Some(std::mem::replace(&mut self.command, Self::command()));
        super::worker_step(root, &self.shared, &mut self.reader, &mut command, now);
        self.command = command.unwrap();
    }

    fn lease(
        &mut self,
        root: &std::path::Path,
        command: &mut Option<super::Command>,
        steps_max: u64,
    ) -> super::Lease {
        super::worker_lease(root, &self.shared, &mut self.reader, command, steps_max)
    }

    fn session(&self) -> &viewer::LiveSession {
        self.reader.session.as_ref().unwrap()
    }

    fn step(&mut self, recording: &SealedRecording) -> Option<Update> {
        super::reader_read(
            &mut self.reader,
            &recording.root,
            &mut self.command,
            &self.shared,
        )
    }

    fn pause(&self) -> Duration {
        super::worker_pause(&self.reader, &self.command)
    }

    fn read_complete(&mut self, recording: &SealedRecording) -> Box<super::Snapshot> {
        for _attempt in 0..2 {
            let snapshot = self.read(recording).unwrap().unwrap();
            if !snapshot.histories_pending {
                return snapshot;
            }
        }
        panic!("The reader left its App histories pending");
    }

    /// Reads the Network page with its older tail to the end from `recording`'s saved minutes,
    /// and returns the last second of its context, once the session keeps the tail.
    fn network_with_its_older_tail(&mut self, recording: &SealedRecording) -> u64 {
        self.command.request.route = "network".into();
        self.command.request.earlier = crate::live_source::Earlier::Load;
        let read = self.read_complete(recording);
        assert_eq!(
            read.selection["earlier_trends"].as_array().unwrap().len(),
            1
        );
        let last = read.selection["context_last_second"].as_u64().unwrap();
        assert!(self.session().earlier_context_kept(last).unwrap().is_some());

        last
    }
}

#[test]
fn corrupt_saved_history_is_reported_instead_of_becoming_an_empty_recording() {
    // Goal: an unreadable proof cannot masquerade as valid no-data history.
    // Method: corrupt only this fixture's saved proof and read through the normal worker.
    let recording = SealedRecording::new();
    let attempt = std::fs::read_dir(recording.root.join("data"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let proof = attempt.path().join("ready/metadata");
    assert!(!std::fs::read(&proof).unwrap().is_empty());
    std::fs::write(proof, b"corrupt").unwrap();

    let result = recording.read(SealedRecording::request());

    assert!(result.is_err());
}

#[test]
fn a_sealed_recording_opens_at_its_latest_saved_observation_without_a_live_ring() {
    // Goal: latest selects the final sibling of the last second without a live collector.
    // Method: request Overview through its worker using a real sealed-only recording.
    let recording = SealedRecording::new();

    let result = recording.read(SealedRecording::request());

    assert!(result.is_ok(), "{}", result.err().unwrap());
    let snapshot = result.unwrap();
    assert_eq!(snapshot.selection["second"], 1002);
    assert_eq!(snapshot.selection["selected"]["publication"], 3);
    assert_eq!(snapshot.selection["summary"]["memory_total_bytes"], 12_288);
}

#[test]
fn a_sealed_recording_keeps_an_explicit_same_second_observation() {
    // Goal: exact inspection can choose an earlier sibling after latest chooses the last.
    // Method: select the earlier literal identity through the real recording worker.
    let recording = SealedRecording::new();
    let mut request = SealedRecording::request();
    request.second = Some(1002);
    request.identity = Some(json!({"run":"00000000000000010000000000000002",
        "boot":"00000000000000030000000000000004", "publication":2}));

    let snapshot = recording.read(request).unwrap();

    assert_eq!(snapshot.selection["selected"]["publication"], 2);
    assert_eq!(snapshot.selection["summary"]["memory_total_bytes"], 8192);
    assert_eq!(
        snapshot.selection["alternatives"].as_array().unwrap().len(),
        2
    );
}

#[test]
fn a_hover_read_brings_its_second_alone_and_keeps_the_context() {
    // Goal: a hover's read brings the hovered observation's readings without the 900 seconds
    // around it or the CPU history over them, which the page's charts already hold.
    // Method: read the second of three CPU observations as a hover's read asks for it.
    let recording = SealedRecording::with_cpu_history();
    let mut request = SealedRecording::request();
    request.route = "cpu".into();
    request.second = Some(1001);
    request.identity = Some(json!({"run":"00000000000000010000000000000002",
        "boot":"00000000000000030000000000000004", "publication":2}));

    let snapshot = recording.inspect(request).unwrap();

    assert_eq!(snapshot.selection["selected"]["publication"], 2);
    assert_eq!(snapshot.selection["summary"]["publication"], 2);
    assert!(snapshot.selection.trends().is_none());
    assert_eq!(
        snapshot.cpu_detail.as_deref().unwrap().observation["publication"],
        2
    );
    assert!(snapshot.cpu_history.is_none());
}

#[test]
fn a_sealed_recording_leaves_a_missing_second_empty() {
    // Goal: a saved gap never borrows either neighboring measured observation.
    // Method: request the unrecorded second between two real encoded ticks.
    let recording = SealedRecording::new();
    let mut request = SealedRecording::request();
    request.second = Some(1001);

    let snapshot = recording.read(request).unwrap();

    assert_eq!(snapshot.selection["second"], 1001);
    assert!(snapshot.selection["selected"].is_null());
    assert!(snapshot.selection["summary"].is_null());
}

/// The exact inspection of the observation `request` names at its second, which every request
/// a test inspects names.
pub(crate) fn exact_inspection_of(request: &Request) -> ExactInspection {
    let second = request
        .second
        .expect("an inspected request names its second");
    ExactInspection::of(second, request.identity.as_ref(), request)
        .expect("an inspected request names its observation")
}

/// The run of the first minute `seal_minutes_into` saves, each later minute of the run after the
/// one before, past the runs of the minutes the recordings here hold otherwise.
const SEALED_RUN_FIRST: u64 = 20;

pub(crate) struct SealedRecording {
    pub(crate) root: std::path::PathBuf,
}

impl SealedRecording {
    /// Overwrites the App parts every sealed window of the recording keeps with bytes no
    /// Parquet reader reads.
    fn corrupt_app_parts(&self) {
        let mut directories = vec![self.root.clone()];
        let mut corrupted = 0;
        while let Some(directory) = directories.pop() {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    directories.push(path);
                } else {
                    if path.file_name() == Some("app_parts.parquet".as_ref()) {
                        std::fs::write(&path, b"corrupt").unwrap();
                        corrupted += 1;
                    }
                }
            }
        }
        assert!(corrupted > 0);
    }

    fn empty() -> Self {
        let token =
            collector::recording::identity_text(collector::recording::random_identity().unwrap());
        let root = scratch::directory().join(format!("flightdeck-sealed-{token}"));
        let recording = Self { root };
        let store = persistence::Store::open(&recording.root).unwrap();
        drop(store);

        recording
    }

    fn new() -> Self {
        Self::sealed(&Underived)
    }

    /// The recording of `new`, sealed as the persister seals a window now, with the App parts
    /// and ranks of each of its observations.
    fn with_kept_parts() -> Self {
        Self::sealed(&persistence::sealed_apps::SealedApps::default())
    }

    /// Readings at seconds 1000 and 1002 in one window sealed with the tables `derive` derives.
    fn sealed(derive: &dyn persistence::worker::Derive) -> Self {
        let recording = Self::empty();
        let store = persistence::Store::open(&recording.root).unwrap();
        let identity = persistence::WindowIdentity {
            run: collector::ring::RunIdentity {
                recording: store.recording(),
                run: collector::ring::Identity([1, 2]),
                boot: collector::ring::Identity([3, 4]),
            },
            window: 0,
        };
        let mut window = Self::window(identity);
        Self::append(&mut window, 1, 1000);
        Self::append(&mut window, 2, 1002);
        Self::append(&mut window, 3, 1002);
        Self::commit_derived(&recording.root, &window, derive);
        drop(store);

        recording
    }

    /// Readings at second 1000 and two at second 2200, which are more than 900 seconds apart.
    fn with_an_older_minute() -> Self {
        Self::older_minute(&Underived, 2200)
    }

    /// The recording of `with_an_older_minute`, sealed with the App parts and ranks of each of
    /// its observations.
    pub(crate) fn with_an_older_kept_minute() -> Self {
        Self::older_minute(&persistence::sealed_apps::SealedApps::default(), 2200)
    }

    /// The recording of `with_an_older_minute` with seven more minutes saved before its full
    /// detail, each of a run of its own, more than a session reads of an older tail at once.
    fn with_a_long_older_tail() -> Self {
        let recording = Self::with_an_older_minute();
        recording.seal_older_minutes(&Underived);
        recording
    }

    /// The recording of `with_a_long_older_tail`, sealed with the App parts and ranks of each of
    /// its observations.
    pub(crate) fn with_a_long_older_kept_tail() -> Self {
        let derive = persistence::sealed_apps::SealedApps::default();
        let recording = Self::older_minute(&derive, 2200);
        recording.seal_older_minutes(&derive);
        recording
    }

    /// Readings at second 1000 and two at a second two hours on, further apart than the Store
    /// reads, sealed with the App parts and ranks of each of its observations.
    pub(crate) fn with_a_minute_past_the_store_hour() -> Self {
        Self::older_minute(&persistence::sealed_apps::SealedApps::default(), 8200)
    }

    /// Readings at second 1000 and two at `newer_second` in one window sealed with the tables
    /// `derive` derives.
    fn older_minute(derive: &dyn persistence::worker::Derive, newer_second: u64) -> Self {
        let recording = Self::empty();
        let store = persistence::Store::open(&recording.root).unwrap();
        let identity = persistence::WindowIdentity {
            run: collector::ring::RunIdentity {
                recording: store.recording(),
                run: collector::ring::Identity([1, 2]),
                boot: collector::ring::Identity([3, 4]),
            },
            window: 0,
        };
        let mut window = Self::window(identity);
        Self::append(&mut window, 1, 1000);
        Self::append(&mut window, 2, newer_second);
        Self::append(&mut window, 3, newer_second);
        Self::commit_derived(&recording.root, &window, derive);
        drop(store);

        recording
    }

    /// Saves seven minutes to the recording of `with_an_older_minute`, each of a run of its own,
    /// whose one reading lies 20 seconds after the one before, from second 1100.
    fn seal_older_minutes(&self, derive: &dyn persistence::worker::Derive) {
        let seconds: [u64; 7] = std::array::from_fn(|run| 1100 + 20 * u64::try_from(run).unwrap());
        Self::seal_minutes_into(&self.root, &seconds, derive);
    }

    /// Saves a minute of another run to the recording of `with_an_older_minute`, whose one
    /// reading lies at `second`.
    pub(crate) fn seal_older_minute(&self, second: u64) {
        let store = persistence::Store::open(&self.root).unwrap();
        let identity = persistence::WindowIdentity {
            run: collector::ring::RunIdentity {
                recording: store.recording(),
                run: collector::ring::Identity([5, 6]),
                boot: collector::ring::Identity([3, 4]),
            },
            window: 0,
        };
        let mut window = Self::window(identity);
        Self::append(&mut window, 1, second);
        Self::commit_derived(&self.root, &window, &Underived);
    }

    /// Saves to the recording at `root` one minute of a run of its own for each of `seconds`,
    /// whose one reading lies at that second, with what `derive` derives of it, so a recording
    /// gains an older tail.
    pub(crate) fn seal_minutes_into(
        root: &std::path::Path,
        seconds: &[u64],
        derive: &dyn persistence::worker::Derive,
    ) {
        let store = persistence::Store::open(root).unwrap();
        for (run, second) in (SEALED_RUN_FIRST..).zip(seconds) {
            let identity = persistence::WindowIdentity {
                run: collector::ring::RunIdentity {
                    recording: store.recording(),
                    run: collector::ring::Identity([run, 8]),
                    boot: collector::ring::Identity([3, 4]),
                },
                window: 0,
            };
            let mut window = Self::window(identity);
            Self::append(&mut window, 1, *second);
            Self::commit_derived(root, &window, derive);
        }
    }

    fn window(identity: persistence::WindowIdentity) -> persistence::Window {
        persistence::Window::new(
            identity,
            persistence::Limits::from_shape(&Self::shape()).unwrap(),
        )
    }

    fn shape() -> collector::ring::Shape {
        collector::ring::Shape {
            slot_count: 4,
            cpu_capacity: 1,
            interface_capacity: 1,
            core_capacity: 1,
            state_capacity: 1,
            fan_capacity: 1,
            process_capacity: 1,
            coalition_capacity: 1,
            event_capacity: 1,
        }
    }

    fn append(window: &mut persistence::Window, publication: u64, second: u64) {
        let mut tick = persistence::tick_buffer(&Self::shape()).unwrap();
        tick.run_tick = publication - 1;
        tick.events = 1..1;
        tick.memory.total_bytes = 4096 * publication;
        let observation = persistence::Observation {
            publication,
            wall_ns: Some(second * 1_000_000_000),
            continuous_ns: Some(publication * 1_000_000_000),
            awake_ns: Some(publication * 1_000_000_000),
        };
        window.push_tick(&observation, &tick, &[]).unwrap();
    }

    fn commit(root: &std::path::Path, window: &persistence::Window) {
        Self::commit_derived(root, window, &Underived);
    }

    /// Commits the run's first window with the tables `derive` derives from it, as the persister
    /// seals a window.
    fn commit_derived(
        root: &std::path::Path,
        window: &persistence::Window,
        derive: &dyn persistence::worker::Derive,
    ) {
        persistence::canonical::ready_fixture::publish_window_derived(root, window, derive)
            .unwrap();
    }

    fn request() -> Request {
        Request {
            route: "overview".into(),
            second: None,
            identity: None,
            cpu_offset: 0,
            load_resident_history: true,
            load_app_attribution_history: true,
            load_process_history: true,
            earlier: crate::live_source::Earlier::Skip,
            executable: None,
            app: None,
            apps_offset: 0,
            members_offset: 0,
        }
    }

    fn read(&self, request: Request) -> Result<Box<super::Snapshot>, String> {
        self.read_with(request, Worker::request)
    }

    /// Reads `request` as the window reads a recording the user opened.
    fn read_saved(&self, request: Request) -> Result<Box<super::Snapshot>, String> {
        let mut worker = Worker::start_recorded(self.root.clone()).unwrap();
        Self::read_through(&mut worker, request, Worker::request)
    }

    /// Reads `request` as a hover's read of its second alone.
    fn inspect(&self, request: Request) -> Result<Box<super::Snapshot>, String> {
        self.read_with(request, |worker, request| {
            worker.inspect(exact_inspection_of(&request))
        })
    }

    fn read_with(
        &self,
        request: Request,
        submit: fn(&mut Worker, Request) -> Result<u64, String>,
    ) -> Result<Box<super::Snapshot>, String> {
        let mut worker = Worker::start(self.root.clone()).unwrap();
        Self::read_through(&mut worker, request, submit)
    }

    /// Reads `request` through `worker` until the snapshot leaves nothing pending.
    fn read_through(
        worker: &mut Worker,
        request: Request,
        submit: fn(&mut Worker, Request) -> Result<u64, String>,
    ) -> Result<Box<super::Snapshot>, String> {
        let generation = submit(worker, request)?;
        for _attempt in 0..1000 {
            match worker.take()? {
                Some(Update::Ready(snapshot)) if snapshot.generation == generation => {
                    if !snapshot.histories_pending {
                        return Ok(snapshot);
                    }
                }
                Some(Update::Failed { message, .. }) => return Err(message),
                _ => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }

        Err("Fixture reader exceeded five seconds".into())
    }
}

impl Drop for SealedRecording {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

/// Derives no table, as a persister from before windows kept their App ranks sealed them.
struct Underived;

impl persistence::worker::Derive for Underived {
    fn derive(
        &self,
        _derivation: &persistence::worker::Derivation<'_>,
    ) -> persistence::Result<Vec<persistence::TableManifest>> {
        Ok(Vec::new())
    }
}

#[test]
fn the_default_app_survives_a_new_first_row_and_an_empty_page() {
    // App history must keep its original target as the loaded list changes.
    let mut request = Request {
        route: "apps".into(),
        second: None,
        identity: None,
        cpu_offset: 0,
        load_resident_history: true,
        load_app_attribution_history: true,
        load_process_history: true,
        earlier: crate::live_source::Earlier::Skip,
        executable: None,
        app: None,
        apps_offset: 0,
        members_offset: 0,
    };
    let first = json!({"apps":[{"key":{"kind":"bundle", "bytes_hex":"41"}}]});
    let changed = json!({"apps":[{"key":{"kind":"bundle", "bytes_hex":"42"}}]});

    super::reader_apps_remember(&mut request, &first).unwrap();
    super::reader_apps_remember(&mut request, &changed).unwrap();
    super::reader_apps_remember(&mut request, &json!({"apps":[]})).unwrap();

    assert_eq!(request.app.unwrap().bytes_hex, "41");
}

use std::sync::Arc;
use std::time::Duration;

use super::{
    ExactInspection, Request, Shared, Update, Worker, app_key_bytes, identity_signature,
    identity_validate, selection_alternative, worker_pause_for, worker_publish,
};

#[test]
fn resolves_the_exact_observation_among_same_second_siblings() {
    // Goal: a scrub keeps its run, boot and publication rather than taking the first sibling.
    // Method: resolve the third of three literal observations sharing one second.
    let selection = json!({"alternatives": [
        {"run": "00000000000000010000000000000002",
            "boot": "00000000000000030000000000000004", "publication": 7},
        {"run": "00000000000000050000000000000006",
            "boot": "00000000000000030000000000000004", "publication": 8},
        {"run": "00000000000000050000000000000006",
            "boot": "0000000000000009000000000000000a", "publication": 8}
    ]});
    let requested = selection["alternatives"][2].clone();

    let alternative = selection_alternative(&selection, &requested).unwrap();

    assert_eq!(alternative, 2);
}

#[test]
fn refuses_a_missing_observation_instead_of_selecting_a_sibling() {
    // Goal: an expired publication cannot silently move to another observation.
    // Method: request publication eight from a response retaining only seven.
    let selection = json!({"alternatives": [{
        "run": "00000000000000010000000000000002",
        "boot": "00000000000000030000000000000004", "publication": 7
    }]});
    let requested = json!({
        "run": "00000000000000010000000000000002",
        "boot": "00000000000000030000000000000004", "publication": 8
    });

    let alternative = selection_alternative(&selection, &requested);

    assert!(alternative.is_err());
}

#[test]
fn matches_live_app_stamp_words_with_the_selected_hex_identity() {
    // Goal: App packets refer to the same observation despite their lossless string encoding.
    // Method: compare decimal stamp words and publication with the live selection format.
    let selected = json!({
        "run": "00000000000000010000000000000002",
        "boot": "00000000000000030000000000000004", "publication": 9
    });
    let observed = json!({"stamp": {
        "run": ["1", "2"], "boot": ["3", "4"], "publication": "9"
    }});

    let validation = identity_validate(&observed, &selected);

    assert!(validation.is_ok());
}

#[test]
fn rejects_app_payloads_from_another_publication() {
    // Goal: mixed-generation App details never reach the UI as a coherent selection.
    // Method: compare two actual wire shapes with different publication numbers.
    let selected = json!({
        "run": "00000000000000010000000000000002",
        "boot": "00000000000000030000000000000004", "publication": 9
    });
    let observed = json!({"stamp": {
        "run": ["1", "2"], "boot": ["3", "4"], "publication": "8"
    }});

    let validation = identity_validate(&observed, &selected);

    assert!(validation.is_err());
}

#[test]
fn refuses_missing_observation_identities() {
    // Goal: absent fields cannot compare equal and admit an unvalidated packet.
    // Method: compare two empty JSON objects.
    assert!(identity_validate(&json!({}), &json!({})).is_err());
}

#[test]
fn decodes_non_utf8_app_key_bytes_without_changing_them() {
    // Goal: a selected App preserves its captured byte key rather than its display text.
    // Method: decode a path ending in two bytes that are not UTF-8.
    let bytes = app_key_bytes("2f4170702fffFe").unwrap();

    assert_eq!(bytes, b"/App/\xff\xfe");
}

#[test]
fn rejects_an_incomplete_app_key_byte() {
    // Goal: truncated hexadecimal keys cannot address another App.
    // Method: decode an odd-length wire key.
    assert!(app_key_bytes("2f1").is_err());
}

#[test]
fn rejects_non_hexadecimal_app_key_bytes() {
    // Goal: malformed bytes cannot be silently replaced with a zero byte.
    // Method: decode a wire key containing an invalid nibble.
    assert!(app_key_bytes("2fg1").is_err());
}

#[test]
fn rejects_app_keys_beyond_the_path_bound() {
    // Goal: a request cannot allocate an unbounded decoded key.
    // Method: exceed the recording format's 4095-byte path limit by one byte.
    assert!(app_key_bytes(&"aa".repeat(4096)).is_err());
}

#[test]
fn keeps_the_same_observation_when_loss_metadata_changes() {
    // Goal: a metadata refresh cannot count as an advancing live publication.
    // Method: compare one identity before and after its reader loss count changes.
    let first = json!({
        "run": "00000000000000010000000000000002",
        "boot": "00000000000000030000000000000004", "publication": 9,
        "reader_losses": {"publications": 0, "events": 0, "unknown": 0}
    });
    let mut updated = first.clone();
    updated["reader_losses"]["publications"] = json!(1);

    let first_identity = identity_signature(&first).unwrap();
    let updated_identity = identity_signature(&updated).unwrap();

    assert_eq!(first_identity, updated_identity);
}

#[test]
fn refuses_superseded_results_after_accepting_a_new_request() {
    // Goal: an old worker result cannot replace the latest requested generation.
    // Method: publish both generations through the real mailbox without a background thread.
    let mut worker = a_worker_without_a_thread();
    let request = Request {
        route: "overview".to_owned(),
        second: None,
        identity: None,
        cpu_offset: 0,
        load_resident_history: true,
        load_app_attribution_history: true,
        load_process_history: true,
        earlier: crate::live_source::Earlier::Skip,
        executable: None,
        app: None,
        apps_offset: 0,
        members_offset: 0,
    };
    let old = worker.request(request.clone()).unwrap();
    let latest = worker.request(request).unwrap();

    worker_publish(
        &worker.shared,
        old,
        Update::Failed {
            generation: old,
            message: "superseded".to_owned(),
        },
    );
    let superseded = worker.take().unwrap();
    worker_publish(
        &worker.shared,
        latest,
        Update::Failed {
            generation: latest,
            message: "latest".to_owned(),
        },
    );
    let accepted = worker.take().unwrap();

    assert!(superseded.is_none());
    assert!(matches!(accepted, Some(Update::Failed { generation, .. }) if generation == latest));
}

#[test]
fn a_new_request_ends_the_pause_between_polls() {
    // Goal: opening a page does not wait out the worker's poll interval, since every page of
    // the app reads local files and should show at once. Method: pause a thread for a minute on
    // the real mailbox, see it wait, send a request, and wait up to ten seconds for the pause to
    // end, which keeps the verdict independent of how busy the machine is.
    let mut worker = a_worker_without_a_thread();
    // The pause sets this back to `Time` under the mailbox's lock and lets the lock go only by
    // waiting, so finding `Time` again means the pause waits.
    worker.shared.mailbox.lock().unwrap().pause_end = crate::live_source::PauseEnd::StoreAnswer;
    let (ended, ending) = std::sync::mpsc::channel();
    let shared = Arc::clone(&worker.shared);
    let pausing = std::thread::spawn(move || {
        worker_pause_for(&shared, Duration::from_secs(60), None);
        ended.send(()).unwrap();
    });
    let waiting = (0..2_000).any(|_| {
        let waiting =
            worker.shared.mailbox.lock().unwrap().pause_end == crate::live_source::PauseEnd::Time;
        if !waiting {
            std::thread::sleep(Duration::from_millis(5));
        }
        waiting
    });
    assert!(waiting, "the pause never began");

    worker.request(SealedRecording::request()).unwrap();

    ending.recv_timeout(Duration::from_secs(10)).unwrap();
    pausing.join().unwrap();
}

#[test]
fn a_stop_ends_a_resting_readers_pause() {
    // Goal: closing the app does not wait out a resting reader's pause, which can last an hour.
    // Method: pause a thread for the rest's bound on the real mailbox, see it wait, stop the
    // reader, and wait up to ten seconds for the pause to end, which keeps the verdict
    // independent of how busy the machine is.
    let mut worker = a_worker_without_a_thread();
    // The pause sets this back to `Time` under the mailbox's lock and lets the lock go only by
    // waiting, so finding `Time` again means the pause waits.
    worker.shared.mailbox.lock().unwrap().pause_end = crate::live_source::PauseEnd::StoreAnswer;
    let (ended, ending) = std::sync::mpsc::channel();
    let shared = Arc::clone(&worker.shared);
    let pausing = std::thread::spawn(move || {
        worker_pause_for(&shared, super::REST_PAUSE_MAX, None);
        ended.send(()).unwrap();
    });
    let waiting = (0..2_000).any(|_| {
        let waiting =
            worker.shared.mailbox.lock().unwrap().pause_end == crate::live_source::PauseEnd::Time;
        if !waiting {
            std::thread::sleep(Duration::from_millis(5));
        }
        waiting
    });
    assert!(waiting, "the pause never began");

    worker.stop();

    ending.recv_timeout(Duration::from_secs(10)).unwrap();
    pausing.join().unwrap();
}

#[test]
fn a_stop_waits_for_the_mailbox_a_pause_holds() {
    // Goal: a stop ends a resting reader's pause, which can last an hour, even where it lands
    // after the pause found the reader running and before the pause waits. Method: hold the real
    // mailbox's lock as the pause holds it from its check to its wait, stop the reader on another
    // thread, see the stop wait for the lock, then wait on the reader's wake as the pause does
    // and expect the stop to end that wait, well before its minute.
    let mut worker = a_worker_without_a_thread();
    let shared = Arc::clone(&worker.shared);
    let mailbox = shared.mailbox.lock().unwrap();
    let stopping = std::thread::spawn(move || worker.stop());
    let stored = (0..2_000).any(|_| {
        let stored = shared.stopped.load(std::sync::atomic::Ordering::Acquire);
        if !stored {
            std::thread::sleep(Duration::from_millis(5));
        }
        stored
    });
    assert!(stored, "the stop never began");
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        !stopping.is_finished(),
        "the stop finished without the mailbox's lock"
    );

    let (mailbox, wait) = shared
        .wake
        .wait_timeout(mailbox, Duration::from_secs(60))
        .unwrap();

    assert!(!wait.timed_out());
    drop(mailbox);
    stopping.join().unwrap();
}

/// A live reader's handle with no thread behind it, so a test drives its mailbox itself.
fn a_worker_without_a_thread() -> Worker {
    Worker {
        store: None,
        root: std::path::PathBuf::new(),
        shared: Arc::new(Shared::new()),
        thread: None,
        mode: crate::live_source_mode::SourceMode::Live,
        store_handle: None,
    }
}

#[path = "live_native_measurement_tests.rs"]
pub(crate) mod native_measurements;

#[path = "live_worker_mailbox_tests.rs"]
pub(crate) mod mailbox;
