//! What the page asks of its charts at each frame: whether they glide with the clock, step with the
//! frames, or stand where the user reads them.
use std::time::UNIX_EPOCH;

use gpui::{Context, Window};

use super::LiveDashboard;
use crate::live_hover::Origin;
use crate::live_plot::{Begin, Cover, Motion, motion_reduced};

impl LiveDashboard {
    /// Says of the charts what the frame about to be drawn needs of them.
    pub(super) fn charts_begin_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.reading_viewport(window.viewport_size());
        self.charts_stand();
        let visible = window.is_visible();
        let motion = if !self.following_live_charts() {
            Motion::Stands
        } else if visible && !motion_reduced(cx) {
            Motion::Glides
        } else {
            Motion::Steps
        };

        let begin = Begin {
            now: cx.background_executor().now(),
            wall: self.files_wall_seconds(),
            window: self.view_window(),
            read: self.files_reach(),
            stride_seconds: self.files_stride_seconds(),
            motion,
            picked: self.displayed_pin().or(self.chart_stepped_second()),
            widths: self.board_plot_widths(),
            layered: visible && !self.edit_moving() && !Cover::raised(cx),
            scale: window.scale_factor(),
        };
        self.plots.begin_frame(&begin);
    }

    /// Keeps the seconds the charts show from where they are when the user begins to select a
    /// stretch or to step, since the files would otherwise go on to the newest and leave the
    /// charts without what they show.
    fn charts_stand(&mut self) {
        let steps = self.reading_origin() == Some(Origin::Keyboard);
        if self.hold.is_some() || !(self.drag.is_some() || steps) {
            self.stands = None;
        } else if self.stands.is_none() {
            self.stands = self.files_anchor();
        }
    }
}

impl LiveDashboard {
    /// What the clock the page follows reads now, in seconds.
    fn files_wall_seconds(&self) -> f64 {
        let clock = self.files_clock();
        // A clock set before 1970 has no second the recording could name.
        clock.map_or(0.0, |now| {
            now.duration_since(UNIX_EPOCH)
                .map_or(0.0, |since| since.as_secs_f64())
        })
    }
}
