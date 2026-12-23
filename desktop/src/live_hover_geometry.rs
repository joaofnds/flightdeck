use std::rc::Rc;

use gpui::{Pixels, SharedString};

use super::Origin;
use crate::live_dashboard::LiveDashboard;

impl LiveDashboard {
    pub(crate) fn reading_keyboard_hover_retained(
        &self,
        bounds: gpui::Bounds<Pixels>,
        window: &gpui::Window,
    ) -> bool {
        if !window.last_input_was_keyboard() {
            return false;
        }

        self.list
            .viewport_bounds()
            .intersect(&bounds)
            .contains(&window.mouse_position())
    }

    /// Measure the shared cursor against the fixed hitbox before paint.
    /// After paint the moving axis can tell us which reading crossed it.
    pub(crate) fn reading_membership_observer(
        &self,
        source: SharedString,
        cx: &mut gpui::Context<Self>,
        retarget: impl FnOnce(
            &mut Self,
            gpui::Bounds<Pixels>,
            gpui::Point<Pixels>,
            &mut gpui::Context<Self>,
        ) + 'static,
    ) -> Option<impl gpui::IntoElement> {
        use gpui::prelude::*;
        let preview = self.preview.as_ref()?;
        if preview.origin != Origin::Pointer {
            return None;
        }

        if preview.source != source {
            return None;
        }

        let hover = self.chart_hover.clone()?;
        let view = cx.weak_entity();
        Some(
            gpui::canvas(
                move |bounds, window, cx| {
                    let pointer = window.mouse_position();
                    hover.fraction.set(
                        bounds
                            .contains(&pointer)
                            .then(|| (pointer.x - bounds.left()) / bounds.size.width),
                    );
                    let hitbox = window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal);
                    window.defer(cx, move |window, cx| {
                        match view.update(cx, |this, cx| {
                            if !this
                                .chart_hover
                                .as_ref()
                                .is_some_and(|current| Rc::ptr_eq(current, &hover))
                            {
                                return;
                            }

                            let position = window.mouse_position();
                            if !hitbox.is_hovered_at(position, window) {
                                this.clear_reading_target(&source, cx);
                                return;
                            }

                            let resized = this.reading_geometry_ready(cx);
                            if resized
                                || (this.pointer_inside_window() && this.charts_follow_newest())
                            {
                                retarget(this, bounds, position, cx);
                            }
                        }) {
                            Ok(()) => {}
                            Err(error) => eprintln!("Hover layout observer: {error}"),
                        }
                    });
                },
                |_, (), _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    }

    pub(crate) fn reading_viewport(&mut self, size: gpui::Size<Pixels>) {
        if self.viewport_size == size {
            return;
        }

        self.viewport_size = size;
        if let Some(preview) = &mut self.preview {
            preview.retarget_geometry = preview.origin == Origin::Pointer;
        }
    }

    /// Whether the plot under the pointer has just been drawn at a new size, so the pointer names
    /// another second.
    fn reading_geometry_ready(&mut self, cx: &mut gpui::Context<Self>) -> bool {
        let Some(preview) = &mut self.preview else {
            return false;
        };
        if !preview.retarget_geometry {
            return false;
        }

        preview.retarget_geometry = false;
        // The tooltip needs the freshly painted width to pick its mean interval,
        // even if the resize left the pointer on the very same second.
        cx.notify();
        true
    }
}
