//! Opt-in measurements from a window shown or Overview opened to its fresh CPU frame, for the
//! automation build.
use std::time::{Duration, Instant};

use collector::clock::Timebase;
use collector::processes::{Usage, read_usage};
use gpui::{Context, Window};
use persistence::resources::Footprint;
use serde_json::{Value, json};

use crate::live_dashboard::LiveDashboard;

#[derive(Default)]
pub(crate) struct ResumeMetrics {
    enabled: bool,
    started: Option<Started>,
    /// Whether the epoch pending began as the app showed the window itself, so macOS's report of
    /// that show begins no other. A report of a hide ends the wait, since a show whose report
    /// never came, such as the show of a window already visible, has no report to pass over.
    show_unreported: bool,
    frame_pending: bool,
    result: Value,
    count: u64,
}

struct Started {
    clock: Instant,
    timebase: Timebase,
    pid: i32,
    usage: Usage,
    generation: u64,
    store_version: Option<u64>,
    requests: u64,
    renders: u64,
    fresh_cause: FreshCause,
    render_ms: Option<f64>,
}

struct Checkpoint {
    generation: u64,
    store_version: Option<u64>,
    requests: u64,
    renders: u64,
    fresh_cause: FreshCause,
}

/// What makes the first frame of an epoch fresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FreshCause {
    /// Readings newer than the checkpoint's, as after a show.
    Reading,
    /// The readings the app held at the checkpoint, drawn on the page opened, which reads the
    /// store's View it holds or its worker's next reading.
    Navigation,
    /// The switch itself, which redraws the readings the page holds, as a picked range does.
    Switch,
    /// The held second's answered reading, as after a pick on a chart of the live Mac.
    Hold,
    /// The readings of every chart a scroll brought into view.
    Scroll,
}

impl FreshCause {
    /// Whether a page the files draw is fresh only once a frame drew every chart in view from
    /// the files, since which charts are in view is known only once a frame drew them, as after
    /// a scroll and on a page moved to.
    #[cfg(debug_assertions)]
    fn fresh_at_files_frame(self) -> bool {
        matches!(self, FreshCause::Scroll | FreshCause::Navigation)
    }
}

impl ResumeMetrics {
    pub(crate) fn enable(&mut self) -> bool {
        if self.enabled {
            return false;
        }
        self.enabled = true;
        true
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    fn begin(&mut self, checkpoint: &Checkpoint) {
        if !self.enabled {
            return;
        }
        match Self::begin_read(checkpoint) {
            Ok(started) => {
                self.started = Some(started);
                self.show_unreported = false;
                self.frame_pending = false;
                self.result = Value::Null;
                self.count += 1;
            }
            Err(error) => eprintln!("Resume measurement start: {error}"),
        }
    }

    fn begin_read(checkpoint: &Checkpoint) -> std::io::Result<Started> {
        let clock = Instant::now();
        let timebase = Timebase::read()?;
        let pid = i32::try_from(std::process::id()).map_err(std::io::Error::other)?;
        let usage = read_usage(timebase, pid)?.map_err(|error| {
            std::io::Error::other(format!("resume process counters unavailable: {error:?}"))
        })?;
        Ok(Started {
            clock,
            timebase,
            pid,
            usage,
            generation: checkpoint.generation,
            store_version: checkpoint.store_version,
            requests: checkpoint.requests,
            renders: checkpoint.renders,
            fresh_cause: checkpoint.fresh_cause,
            render_ms: None,
        })
    }

    pub(crate) fn result(&self) -> Value {
        json!({"count":self.count, "pending":self.started.is_some(), "sample":self.result})
    }

    pub(crate) fn count(&self) -> u64 {
        self.count
    }

    pub(crate) fn after(&self, count: u64) -> Option<Value> {
        if self.count <= count {
            return None;
        }
        if self.started.is_some() {
            return None;
        }
        Some(self.result())
    }

    fn finish(&mut self, dashboard: &Frame) -> std::io::Result<()> {
        if dashboard.epoch != self.count {
            return Ok(());
        }
        let Some(started) = self.started.as_ref() else {
            return Ok(());
        };
        let elapsed = started.clock.elapsed();
        let after = read_usage(started.timebase, started.pid)?
            .map_err(|error| std::io::Error::other(format!("resume counters: {error:?}")))?;
        let footprint = Footprint::read()?;
        self.result = json!({
            "fresh_render_start_ms":started.render_ms,
            "fresh_cpu_frame_ms":elapsed.as_secs_f64() * 1000.0,
            "cpu_ms":Duration::from_nanos(after.user_ns + after.system_ns
                - started.usage.user_ns - started.usage.system_ns).as_secs_f64() * 1000.0,
            "disk_read_bytes":after.disk_read_bytes - started.usage.disk_read_bytes,
            "footprint_bytes":footprint.current_bytes,
            "footprint_peak_bytes":footprint.lifetime_bytes_max,
            "worker_requests":dashboard.requests - started.requests,
            "frames":dashboard.renders - started.renders,
            "store_version":dashboard.store_version, "second":dashboard.second,
            "route":dashboard.route, "hold_failure":dashboard.hold_failure,
            "files_failure":dashboard.files_failure,
            "scope":"Visibility or navigation through CPU frame completion; excludes GPU display",
        });
        self.started = None;
        Ok(())
    }
}

struct Frame {
    epoch: u64,
    requests: u64,
    renders: u64,
    store_version: Option<u64>,
    second: Option<u64>,
    route: String,
    /// Why the read of the held second failed, which leaves the frame without its reading.
    hold_failure: Option<String>,
    /// Why the read of the files for the page failed, which leaves the frame without the
    /// seconds they hold.
    files_failure: Option<String>,
}

impl LiveDashboard {
    /// Starts a measurement epoch whose frame is fresh once the page holds readings newer than
    /// it does now, as after a show, and answers the epoch count before it.
    pub(crate) fn resume_begin_reading(&mut self) -> u64 {
        let store_version = self.resume_store_version();
        self.resume_begin(store_version, FreshCause::Reading)
    }

    /// Starts a measurement epoch as the app shows the window itself, as `resume_begin_reading`
    /// does, rather than at macOS's report of the show, since a frame may draw before that
    /// report arrives. The report begins no other.
    pub(crate) fn resume_begin_show(&mut self) {
        let before = self.resume_begin_reading();
        if self.resume_metrics.count > before {
            self.resume_metrics.show_unreported = true;
        }
    }

    /// Starts a measurement epoch as macOS reports a show, unless the app's own show began it.
    pub(crate) fn resume_begin_reported_show(&mut self) {
        if self.resume_metrics.show_unreported {
            self.resume_metrics.show_unreported = false;
        } else {
            self.resume_begin_reading();
        }
    }

    /// Takes macOS's report that the window hid, after which no report of an earlier show of
    /// the app's is still to come.
    pub(crate) fn resume_reported_hide(&mut self) {
        self.resume_metrics.show_unreported = false;
    }

    /// Starts a measurement epoch for a page about to open, whose frame is fresh once the page
    /// draws the store's View it held at the start or a newer one, or once its worker answers,
    /// and answers the epoch count before it.
    pub(crate) fn resume_begin_navigation(&mut self) -> u64 {
        let store_version = self.resume_store_version();
        self.resume_begin(store_version, FreshCause::Navigation)
    }

    /// Starts a measurement epoch for a picked range, whose next frame is fresh since it redraws
    /// the readings the page already holds, and answers the epoch count before it.
    pub(crate) fn resume_begin_switch(&mut self) -> u64 {
        self.resume_begin(None, FreshCause::Switch)
    }

    /// Starts a measurement epoch for a second about to be held, whose frame is fresh once the
    /// hold has that second's complete reading or its read failed, and answers the epoch count
    /// before it.
    pub(crate) fn resume_begin_hold(&mut self) -> u64 {
        self.resume_begin(None, FreshCause::Hold)
    }

    /// Starts a measurement epoch for a scroll the page's list just took, whose frame is fresh
    /// once it draws the readings of every chart the scroll brought into view, and answers the
    /// epoch count before it.
    pub(crate) fn resume_begin_scroll(&mut self) -> u64 {
        self.resume_begin(None, FreshCause::Scroll)
    }

    fn resume_begin(&mut self, store_version: Option<u64>, fresh_cause: FreshCause) -> u64 {
        let before = self.resume_metrics.count();

        self.resume_metrics.begin(&Checkpoint {
            generation: self.generation,
            store_version,
            requests: self.worker.requests_submitted(),
            renders: self.renders,
            fresh_cause,
        });
        before
    }

    /// Notes where this frame's render began in the epoch pending, and ends the epoch as this
    /// frame ends where the frame is fresh.
    pub(crate) fn measure_resume_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(started) = &mut self.resume_metrics.started else {
            return;
        };
        if self.resume_metrics.frame_pending {
            return;
        }

        started.render_ms = Some(started.clock.elapsed().as_secs_f64() * 1000.0);
        if !self.resume_frame_ready() {
            return;
        }

        self.resume_metrics.frame_pending = true;
        let epoch = self.resume_metrics.count;
        let entity = cx.entity().downgrade();
        // GPUI runs a deferred callback once the update that draws and presents this frame ends,
        // so the epoch ends as this frame finishes. A next-frame callback would wait for a later
        // frame, which GPUI holds back about 33 ms while the window is not focused.
        window.defer(cx, move |_, cx| {
            if let Err(error) = entity.update(cx, |dashboard, _| dashboard.resume_frame_end(epoch))
            {
                eprintln!("Resume measurement window closed: {error}");
            }
        });
    }

    /// Ends the epoch pending of a scroll or of a page moved to on a page the files draw as the
    /// frame that just ended ends, which drew every chart in view from the files.
    #[cfg(debug_assertions)]
    pub(crate) fn measure_files_frame_drawn(&mut self) {
        let Some(started) = &self.resume_metrics.started else {
            return;
        };
        if !started.fresh_cause.fresh_at_files_frame() {
            return;
        }
        if self.resume_metrics.frame_pending {
            return;
        }

        self.resume_metrics.frame_pending = true;
        self.resume_frame_end(self.resume_metrics.count);
    }

    /// Ends epoch `epoch` with the frame that just ended, where it is still the epoch pending.
    fn resume_frame_end(&mut self, epoch: u64) {
        let frame = Frame {
            epoch,
            requests: self.worker.requests_submitted(),
            renders: self.renders,
            store_version: self.resume_store_version(),
            second: self.shown_second(),
            route: self.request.route.clone(),
            hold_failure: self
                .held_reading()
                .and_then(|reading| reading.failure.clone()),
            files_failure: self.files_read_failure(),
        };
        if let Err(error) = self.resume_metrics.finish(&frame) {
            eprintln!("Resume measurement finish: {error}");
        }
    }

    fn resume_frame_ready(&self) -> bool {
        let Some(started) = &self.resume_metrics.started else {
            return false;
        };
        if started.fresh_cause == FreshCause::Switch {
            return true;
        }
        // A page the files draw ends these epochs as a frame ends, in `measure_files_frame_drawn`.
        #[cfg(debug_assertions)]
        if started.fresh_cause.fresh_at_files_frame() && self.files_draw_request() {
            return false;
        }
        if started.fresh_cause == FreshCause::Scroll {
            return true;
        }
        if started.fresh_cause == FreshCause::Hold {
            return self.held_reading().is_some_and(|reading| reading.complete);
        }
        // A page the files draw reads them in the first frame after a show, rather than wait for
        // a reader or the Store.
        #[cfg(debug_assertions)]
        if started.fresh_cause == FreshCause::Reading && self.files_draw_request() {
            return self.files_chart_read_since_hidden();
        }
        if self.request.second.is_none() {
            // A CPU page whose View holds no logical CPUs of its newest second draws them from
            // its reader, so its frame is fresh once the reader's reply is drawn.
            if crate::live_source::store_view_draws_machine(&self.request.route)
                && self.store_view_draws_whole_page()
            {
                let Some(version) = self.resume_store_version() else {
                    return false;
                };
                // A show is fresh only with a View the store built after it, while a page opened
                // draws the View the store already held, since opening a page builds none.
                return started.store_version.is_none_or(|previous| {
                    if started.fresh_cause == FreshCause::Navigation {
                        previous <= version
                    } else {
                        previous < version
                    }
                });
            }
        }
        if self.reply_pending {
            return false;
        }
        if self.request.second.is_none() {
            if self
                .resume_metrics
                .started
                .as_ref()
                .is_some_and(|started| self.generation <= started.generation)
            {
                return false;
            }
        }
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.histories_pending)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{AppContext, Entity, TestAppContext};

    use super::{Checkpoint, Frame, FreshCause, ResumeMetrics};
    use crate::live_dashboard::LiveDashboard;
    use crate::live_source::{Update, Worker};
    use crate::live_store_fixtures::{reading_at, view};
    use crate::live_store_page_fixtures::{cpu_seconds, readings};

    #[test]
    fn refused_native_counters_do_not_complete_a_successful_measurement() {
        // Goal: a failed counter read cannot return a successful null sample.
        // Method: start against this process, then read an exited owned process at completion.
        let mut child = std::process::Command::new("/usr/bin/true")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        assert!(child.wait().unwrap().success());
        let mut metrics = ResumeMetrics::default();
        assert!(metrics.enable());
        let previous = metrics.count();
        metrics.begin(&Checkpoint {
            generation: 1,
            store_version: None,
            requests: 1,
            renders: 1,
            fresh_cause: FreshCause::Reading,
        });
        metrics.started.as_mut().unwrap().pid = pid;

        let result = metrics.finish(&Frame {
            epoch: metrics.count(),
            requests: 1,
            renders: 1,
            store_version: None,
            second: Some(100),
            route: "overview".into(),
            hold_failure: None,
            files_failure: None,
        });

        assert!(result.is_err());
        assert!(metrics.after(previous).is_none());
    }

    #[test]
    fn a_previous_frames_callback_cannot_finish_the_new_visibility_epoch() {
        // Goal: a hidden frame's delayed callback cannot report the next restore complete.
        // Method: start two real measurement epochs, then finish the first frame after the second.
        let mut metrics = ResumeMetrics::default();
        assert!(metrics.enable());
        let checkpoint = Checkpoint {
            generation: 1,
            store_version: None,
            requests: 1,
            renders: 1,
            fresh_cause: FreshCause::Reading,
        };
        metrics.begin(&checkpoint);
        let first = metrics.count();
        metrics.begin(&checkpoint);
        assert!(metrics.started.is_some());

        metrics
            .finish(&Frame {
                epoch: first,
                requests: 1,
                renders: 1,
                store_version: None,
                second: Some(100),
                route: "overview".into(),
                hold_failure: None,
                files_failure: None,
            })
            .unwrap();

        assert!(metrics.started.is_some());
        assert!(metrics.after(first).is_none());
    }

    #[test]
    fn a_sample_names_why_the_held_seconds_read_failed() {
        // Goal: a hold whose read failed reports the failure with its timing, so a run counts
        // it as a failed input and not as a frame that showed the second.
        // Method: finish the epoch profile-hold begins with a frame whose held reading failed,
        // then read the sample.
        let mut metrics = ResumeMetrics::default();
        assert!(metrics.enable());
        let previous = metrics.count();
        metrics.begin(&Checkpoint {
            generation: 1,
            store_version: None,
            requests: 1,
            renders: 1,
            fresh_cause: FreshCause::Hold,
        });

        metrics
            .finish(&Frame {
                epoch: metrics.count(),
                requests: 1,
                renders: 1,
                store_version: None,
                second: Some(100),
                route: "cpu".into(),
                hold_failure: Some("the second's minute is gone".into()),
                files_failure: None,
            })
            .unwrap();

        assert_eq!(
            metrics.after(previous).unwrap()["sample"]["hold_failure"],
            "the second's minute is gone"
        );
    }

    #[test]
    fn a_range_switch_on_a_page_the_worker_draws_is_fresh_at_the_next_frame() {
        // Goal: profile-range measures a switch on every page, which redraws the readings the
        // page holds and asks the worker for nothing. Method: the CPU page following the newest
        // second, the epoch profile-range begins, then the readiness of the next frame.
        let mut dashboard = page("cpu");
        assert!(dashboard.resume_metrics.enable());

        dashboard.resume_begin_switch();

        assert!(dashboard.resume_frame_ready());
    }

    #[test]
    fn a_page_opened_on_a_page_the_worker_draws_waits_for_newer_readings() {
        // Goal: an epoch begun as a page opens or the window shows has its fresh frame only once
        // the worker answers with newer readings, unlike a range switch on the same page.
        // Method: the CPU page following the newest second, the epoch profile-navigate begins,
        // then the readiness of the next frame.
        let mut dashboard = page("cpu");
        assert!(dashboard.resume_metrics.enable());

        dashboard.resume_begin_navigation();

        assert!(!dashboard.resume_frame_ready());
    }

    #[gpui::test]
    fn a_page_opened_from_a_page_the_view_draws_is_fresh_on_the_view_it_held(
        cx: &mut TestAppContext,
    ) {
        // Goal: profile-navigate's frame between two pages the store's View draws is fresh once
        // the page opened draws the View the store held at the input, since opening a page
        // brings no newer View. Method: the Memory page follows a View of 9,999 and 10,000, the
        // epoch profile-navigate begins, the GPU page opens and takes the worker's reading of
        // the same seconds, then the readiness of the next frame.
        let seconds = cpu_seconds(9_999..=10_000);
        let dashboard = cx.new(|_| followed_page("memory", &seconds));

        dashboard.update(cx, |dashboard, cx| {
            assert!(dashboard.resume_metrics.enable());
            dashboard.resume_begin_navigation();
            dashboard.navigate("gpu", cx);
            dashboard.accept(readings(&seconds));
        });

        assert!(dashboard.read_with(cx, |dashboard, _| dashboard.resume_frame_ready()));
    }

    #[test]
    fn a_page_the_view_draws_shown_again_waits_for_a_newer_view() {
        // Goal: an epoch begun as the window shows has its fresh frame on a page the store's View
        // draws only once the page takes a View newer than the one it held at the show, unlike
        // a page opened. Method: the Memory page follows a View of 9,999 and 10,000, the epoch a
        // show begins, then the readiness of the next frame.
        let seconds = cpu_seconds(9_999..=10_000);
        let mut dashboard = followed_page("memory", &seconds);
        assert!(dashboard.resume_metrics.enable());

        dashboard.resume_begin_reading();

        assert!(!dashboard.resume_frame_ready());
    }

    #[test]
    fn a_cpu_page_is_fresh_once_it_drew_the_logical_cpus_of_a_newer_view() {
        // Goal: a resume of a CPU page that follows the newest second has its fresh frame once the
        // page drew the bars and heatmap of a View newer than the one it began on. Method: the page
        // follows a View of 9,999 and 10,000, a resume begins as the window shows, then the page
        // takes a View of 10,001 and the readiness of the next frame.
        let seconds = cpu_seconds(9_999..=10_001);
        let mut dashboard = followed_page("cpu", &seconds[..2]);
        assert!(dashboard.resume_metrics.enable());
        dashboard.resume_begin_reading();

        dashboard.take_view(Arc::new(view(2, &[], &seconds)));

        assert!(dashboard.resume_frame_ready());
    }

    #[test]
    fn a_cpu_page_waits_while_the_view_holds_no_logical_cpus_of_its_newest_second() {
        // Goal: a newer View whose newest second the page cannot draw the bars of leaves a CPU
        // resume's frame not fresh, since that frame shows no bars of it. Method: as in the fresh
        // resume, but 10,001 holds no complete reading.
        let mut seconds = cpu_seconds(9_999..=10_000);
        seconds.push(reading_at(10_001, 0));
        let mut dashboard = followed_page("cpu", &seconds[..2]);
        assert!(dashboard.resume_metrics.enable());
        dashboard.resume_begin_reading();

        dashboard.take_view(Arc::new(view(2, &[], &seconds)));

        assert!(!dashboard.resume_frame_ready());
    }

    #[gpui::test]
    fn a_held_second_waits_for_its_own_reading(cx: &mut TestAppContext) {
        // Goal: profile-hold's frame is not fresh while the reader still reads the held second,
        // since that frame shows the second without what only its own reading holds.
        // Method: the CPU page following the newest second holds a second its readings name, as
        // a click on its chart does, then the readiness of the next frame.
        let dashboard = cx.new(|_| page("cpu"));

        hold(&dashboard, 9_999, cx);

        assert!(dashboard.read_with(cx, |dashboard, _| dashboard.hold_read_pending()));
        assert!(!dashboard.read_with(cx, |dashboard, _| dashboard.resume_frame_ready()));
    }

    #[gpui::test]
    fn a_held_second_is_fresh_once_the_reader_answers_its_read(cx: &mut TestAppContext) {
        // Goal: profile-hold's frame is fresh once the reader answers the held second's read,
        // failed or not, and the failure stays with the held reading for the sample to name.
        // Method: the CPU page holds a second its readings name, the reader answers the hold's
        // read with a failure, then the readiness of the next frame.
        let dashboard = cx.new(|_| page("cpu"));
        hold(&dashboard, 9_999, cx);

        dashboard.update(cx, |dashboard, _| {
            let generation = dashboard.held_read_generation().unwrap();
            let message = "the second's minute is gone".to_owned();
            assert!(dashboard.take_update(Update::Failed {
                generation,
                message
            }));
        });

        assert!(dashboard.read_with(cx, |dashboard, _| dashboard.resume_frame_ready()));
        assert_eq!(
            dashboard.read_with(cx, |dashboard, _| dashboard.held_reading()?.failure.clone()),
            Some("the second's minute is gone".to_owned())
        );
    }

    /// Begins profile-hold's epoch and holds `second` on `dashboard`, as profile-hold does.
    fn hold(dashboard: &Entity<LiveDashboard>, second: u64, cx: &mut TestAppContext) {
        dashboard.update(cx, |dashboard, cx| {
            assert!(dashboard.resume_metrics.enable());
            dashboard.resume_begin_hold();
            dashboard.pin_second(second, cx);
        });
    }

    /// The page `route` showing the worker's readings, following the newest second.
    fn page(route: &str) -> LiveDashboard {
        let root = scratch::directory().join(format!(
            "flightdeck-missing-resume-metrics-{}",
            std::process::id()
        ));
        let mut dashboard = LiveDashboard::new(Worker::start(root).unwrap(), route.into(), None);
        dashboard.accept(readings(&[reading_at(9_999, 0), reading_at(10_000, 0)]));
        assert!(dashboard.error.is_none());
        dashboard
    }

    /// The page `route` that took the worker's reading of `seconds` and then the View of the
    /// same seconds, its reader not yet resting.
    fn followed_page(route: &str, seconds: &[viewer::store::MachineSecond]) -> LiveDashboard {
        let mut dashboard = page(route);
        dashboard.accept(readings(seconds));
        dashboard.take_view(Arc::new(view(1, &[], seconds)));
        dashboard
    }
}
