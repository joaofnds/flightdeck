//! Opt-in measurements from a window shown or Overview opened to its fresh CPU frame, for the
//! automation build.
use std::time::{Duration, Instant};

use crate::footprint::Footprint;
use collector::clock::Timebase;
use collector::processes::{Usage, read_usage};
use gpui::{Context, ListOffset, Window};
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
    result: Option<Value>,
    count: u64,
}

#[derive(Debug)]
pub(crate) struct ScrollUnmoved;

pub(crate) struct Started {
    clock: Instant,
    timebase: Timebase,
    pid: i32,
    usage: Usage,
    renders: u64,
    fresh_cause: FreshCause,
    render_ms: Option<f64>,
}

struct Checkpoint {
    renders: u64,
    fresh_cause: FreshCause,
}

/// What makes the first frame of an epoch fresh.
#[derive(Clone, Copy, Debug)]
enum FreshCause {
    /// Readings newer than the checkpoint's, as after a show.
    Reading,
    /// The charts in view on the page opened, drawn from the files.
    Navigation,
    /// The charts in view, drawn from the files over the range picked.
    Switch,
    /// The held second's reading the files read, as after a pick on a chart.
    Hold,
    /// The readings of every chart a scroll brought into view.
    Scroll,
    /// The list has to draw its rebuilt rows before it can take the wheel.
    WheelHeld,
    /// Where the list stood when the rebuilt rows were drawn, before applying the wheel.
    WheelReleased(ListOffset),
}

impl FreshCause {
    /// Whether a page the files draw is fresh only once a frame drew every chart in view from
    /// the files, since which charts are in view is known only once a frame drew them, as after
    /// a scroll, on a page moved to and over a range picked.
    fn fresh_at_files_frame(self) -> bool {
        matches!(
            self,
            FreshCause::Scroll
                | FreshCause::WheelReleased(_)
                | FreshCause::Navigation
                | FreshCause::Switch
        )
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
            Ok(started) => self.begin_started(started),
            Err(error) => eprintln!("Resume measurement start: {error}"),
        }
    }

    fn begin_started(&mut self, started: Started) {
        self.started = Some(started);
        self.frame_pending = false;
        self.result = None;
        self.count += 1;
    }

    pub(crate) fn wheel_released(&mut self, from: ListOffset) {
        if let Some(started) = &mut self.started
            && matches!(started.fresh_cause, FreshCause::WheelHeld)
        {
            started.fresh_cause = FreshCause::WheelReleased(from);
            started.render_ms = None;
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

    pub(crate) fn after(&self, count: u64) -> Result<Option<Value>, ScrollUnmoved> {
        if self.count <= count || self.started.is_some() {
            return Ok(None);
        }
        if self.result.is_none() {
            return Err(ScrollUnmoved);
        }
        Ok(Some(self.result()))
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
        self.result = Some(json!({
            "fresh_render_start_ms":started.render_ms,
            "fresh_cpu_frame_ms":elapsed.as_secs_f64() * 1000.0,
            "cpu_ms":Duration::from_nanos(after.user_ns + after.system_ns
                - started.usage.user_ns - started.usage.system_ns).as_secs_f64() * 1000.0,
            "disk_read_bytes":after.disk_read_bytes - started.usage.disk_read_bytes,
            "footprint_bytes":footprint.current_bytes,
            "footprint_peak_bytes":footprint.lifetime_bytes_max,
            "frames":dashboard.renders - started.renders,
            "second":dashboard.second,
            "route":dashboard.route, "hold_failure":dashboard.hold_failure,
            "files_failure":dashboard.files_failure,
            "scope":"Visibility or navigation through CPU frame completion; excludes GPU display",
        }));
        self.started = None;
        Ok(())
    }
}

struct Frame {
    epoch: u64,
    renders: u64,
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
        self.resume_begin(FreshCause::Reading)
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

    /// Starts a measurement epoch for a page about to open, whose frame is fresh once a frame
    /// drew every chart in view from the files, and answers the epoch count before it.
    pub(crate) fn resume_begin_navigation(&mut self) -> u64 {
        self.resume_begin(FreshCause::Navigation)
    }

    /// Starts a measurement epoch for a range about to be picked, whose frame is fresh once a
    /// frame drew every chart in view over that range from the files, since the frames before it
    /// draw the range the page showed, and answers the epoch count before it.
    pub(crate) fn resume_begin_switch(&mut self) -> u64 {
        self.resume_begin(FreshCause::Switch)
    }

    /// Starts a measurement epoch for a second about to be held, whose frame is fresh once the
    /// hold has that second's complete reading or its read failed, and answers the epoch count
    /// before it.
    pub(crate) fn resume_begin_hold(&mut self) -> u64 {
        self.resume_begin(FreshCause::Hold)
    }

    /// Takes the counters before dispatch, so the sample includes the cost of the wheel itself.
    pub(crate) fn resume_scroll_start(&self) -> std::io::Result<Started> {
        ResumeMetrics::begin_read(&Checkpoint {
            renders: self.renders,
            fresh_cause: FreshCause::Scroll,
        })
    }

    /// Keeps the sample only where the wheel moved the list or was held for the next frame.
    pub(crate) fn resume_begin_scroll(&mut self, mut started: Started) -> u64 {
        let before = self.resume_metrics.count();
        if self.wheel_hold.distance() != gpui::px(0.0) {
            started.fresh_cause = FreshCause::WheelHeld;
        }

        self.resume_metrics.begin_started(started);
        before
    }

    fn resume_begin(&mut self, fresh_cause: FreshCause) -> u64 {
        let before = self.resume_metrics.count();

        self.resume_metrics.begin(&Checkpoint {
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

        // Opposite wheel inputs can cancel before paint. Zero distance schedules
        // no release callback, so the first frame settles the refusal itself.
        if matches!(started.fresh_cause, FreshCause::WheelHeld)
            && self.wheel_hold.distance() == gpui::px(0.0)
        {
            self.resume_metrics.started = None;
            return;
        }
        started.render_ms = Some(started.clock.elapsed().as_secs_f64() * 1000.0);
        if self.incident_loading() || !self.resume_frame_ready() {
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

    /// Ends the epoch pending of a scroll, a page moved to or a range picked, on a page the files
    /// draw, as the frame that just ended ends, which drew every chart in view from the files.
    pub(crate) fn measure_files_frame_drawn(&mut self) {
        let Some(started) = &self.resume_metrics.started else {
            return;
        };
        if started.render_ms.is_none() {
            return;
        }
        // GPUI clamps scroll_by at the bottom during layout, after the wheel was released.
        if let FreshCause::WheelReleased(from) = started.fresh_cause {
            let top = self.list.logical_scroll_top();
            if from.item_ix == top.item_ix && from.offset_in_item == top.offset_in_item {
                self.resume_metrics.started = None;
                return;
            }
        }
        if self.incident_loading() || !started.fresh_cause.fresh_at_files_frame() {
            return;
        }
        if matches!(started.fresh_cause, FreshCause::Switch) && !self.files_range_read() {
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
            renders: self.renders,
            second: self.shown_second(),
            route: self.request.route.clone(),
            hold_failure: self
                .held_reading()
                .and_then(|reading| reading.failure.clone()),
            files_failure: self
                .files_read_failure()
                .or_else(|| self.incident_failure()),
        };
        if let Err(error) = self.resume_metrics.finish(&frame) {
            eprintln!("Resume measurement finish: {error}");
        }
    }

    fn resume_frame_ready(&self) -> bool {
        let Some(started) = &self.resume_metrics.started else {
            return false;
        };
        match started.fresh_cause {
            // These epochs end as a frame ends, in `measure_files_frame_drawn`.
            FreshCause::Navigation
            | FreshCause::Switch
            | FreshCause::Scroll
            | FreshCause::WheelHeld
            | FreshCause::WheelReleased(_) => false,
            FreshCause::Hold => self.held_reading().is_some_and(|reading| reading.complete),
            // The page reads the files in the first frame after a show.
            FreshCause::Reading => self.files_chart_read_since_hidden(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Checkpoint, Frame, FreshCause, ResumeMetrics};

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
            renders: 1,
            fresh_cause: FreshCause::Reading,
        });
        metrics.started.as_mut().unwrap().pid = pid;

        let result = metrics.finish(&Frame {
            epoch: metrics.count(),
            renders: 1,
            second: Some(100),
            route: "overview".into(),
            hold_failure: None,
            files_failure: None,
        });

        assert!(result.is_err());
        assert!(metrics.after(previous).unwrap().is_none());
    }

    #[test]
    fn a_previous_frames_callback_cannot_finish_the_new_visibility_epoch() {
        // Goal: a hidden frame's delayed callback cannot report the next restore complete.
        // Method: start two real measurement epochs, then finish the first frame after the second.
        let mut metrics = ResumeMetrics::default();
        assert!(metrics.enable());
        let checkpoint = Checkpoint {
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
                renders: 1,
                second: Some(100),
                route: "overview".into(),
                hold_failure: None,
                files_failure: None,
            })
            .unwrap();

        assert!(metrics.started.is_some());
        assert!(metrics.after(first).unwrap().is_none());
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
            renders: 1,
            fresh_cause: FreshCause::Hold,
        });

        metrics
            .finish(&Frame {
                epoch: metrics.count(),
                renders: 1,
                second: Some(100),
                route: "cpu".into(),
                hold_failure: Some("the second's minute is gone".into()),
                files_failure: None,
            })
            .unwrap();

        assert_eq!(
            metrics.after(previous).unwrap().unwrap()["sample"]["hold_failure"],
            "the second's minute is gone"
        );
    }
}
