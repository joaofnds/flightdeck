//! Where the modules of a dashboard being edited are drawn: under the pointer that holds one, on
//! their way to their places, and scrolled into view.
use std::time::{Duration, Instant};

use gpui::{Bounds, Context, Pixels, Point, Window, point, px};
use num_traits::ToPrimitive;

use super::super::{LiveDashboard, Row};
use super::{Edit, Ending};
use crate::live_board::{FLOW_WIDTH, Module, Placed, cell, module_bounds};
use crate::live_board_arrange::{Cells, Grip, least, pulled};

const GLIDE: Duration = Duration::from_millis(140);
/// How near the page's edge the pointer pulls it along, and by how much a frame at most.
const EDGE: f32 = 36.0;
const EDGE_STEP: f32 = 12.0;

/// A module the pointer holds.
pub(super) struct Held {
    pub(super) module: Module,
    pub(super) grip: Grip,
    /// Where the pointer pressed, from the top left of the page's content.
    pressed: Point<Pixels>,
    /// Where the pointer is in the window.
    pointer: Point<Pixels>,
    /// The arrangement the pointer pulls the module out of.
    pub(super) modules: Vec<Placed>,
}

/// The modules on their way to where the last change put them.
pub(super) struct Glide {
    from: Vec<(Module, Point<Pixels>)>,
    /// The page's width they started on. On another they stand where they belong at once.
    width: Pixels,
    began: Instant,
}

impl LiveDashboard {
    /// Takes hold of `module` where the pointer pressed it.
    pub(crate) fn edit_press(
        &mut self,
        (module, grip): (&Module, Grip),
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A frame can outlive what it draws, so the press can come after a key took the module off.
        if self.edit().is_none() || self.edit_place(module).is_none() {
            return;
        }
        let pressed = self.edit_content(pointer);
        let modules = self.board.dashboard.modules.clone();
        let edit = self.edited();
        window.focus(&edit.focus(module).clone(), cx);
        edit.held = Some(Held {
            module: module.clone(),
            grip,
            pressed,
            pointer,
            modules,
        });
        cx.notify();
    }

    /// Follows the pointer with the module it holds.
    pub(crate) fn edit_pull(&mut self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        // The pointer can move once more after a key ended the edit.
        let edit = self.board.edit.as_mut();
        let Some(held) = edit.and_then(|edit| edit.held.as_mut()) else {
            return;
        };
        held.pointer = pointer;
        self.edit_pull_land(cx);
        cx.notify();
    }

    /// Lays the modules out around where the one held would land now.
    fn edit_pull_land(&mut self, cx: &mut Context<Self>) {
        let Some(held) = self.edit().and_then(|edit| edit.held.as_ref()) else {
            return;
        };
        let away = self.edit_pulled(held);
        let cell = cell(self.board_width());
        let cells = |distance: Pixels, cell: Pixels| (distance / cell).round().to_i32();
        let by = Cells {
            columns: cells(away.x, cell.width).unwrap_or(0),
            rows: cells(away.y, cell.height).unwrap_or(0),
        };
        let least = least(&held.module, &self.board.dashboard.graphs);
        let landed = pulled(&held.modules, &held.module, (held.grip, by), least);
        if let Some(modules) = landed.filter(|modules| *modules != self.board.dashboard.modules) {
            self.edit_glide(cx);
            self.board.dashboard.modules = modules;
        }
    }

    /// Leaves the module held where it landed.
    pub(crate) fn edit_release(&mut self, cx: &mut Context<Self>) {
        if self.edit().and_then(Edit::held).is_none() {
            return;
        }
        self.edit_glide(cx);
        let Some(held) = self.edited().held.take() else {
            unreachable!("the pointer held a module just now");
        };
        if held.modules != self.board.dashboard.modules {
            self.edited().step(held.modules);
            self.edit_keep();
        }
        cx.notify();
    }

    /// How far the pointer pulled the module it holds, over what the page scrolled meanwhile.
    fn edit_pulled(&self, held: &Held) -> Point<Pixels> {
        self.edit_content(held.pointer) - held.pressed
    }

    fn edit_content(&self, pointer: Point<Pixels>) -> Point<Pixels> {
        point(pointer.x, pointer.y + self.board.scrolled)
    }

    /// Has the modules glide from where they are drawn now to where the change about to be made
    /// puts them.
    pub(super) fn edit_glide(&mut self, cx: &mut Context<Self>) {
        let still = cx.reduce_motion() || self.hardware_state.reduce_motion();
        let began = cx.background_executor().now();
        let width = self.board_width();
        let modules = self.board.dashboard.modules.iter();
        let from = modules
            .map(|(module, _)| (module.clone(), self.edit_bounds(module, began).origin))
            .collect();
        self.edited().glide = (!still).then_some(Glide { from, width, began });
    }

    /// Has the modules stand where they belong at once, for a command that presses one there.
    #[cfg(feature = "automation")]
    pub(crate) fn edit_glide_end(&mut self) {
        self.edited().glide = None;
    }

    /// Where `module` is drawn at `now`: under the pointer that moves it, on its way to its place,
    /// or in it.
    pub(crate) fn edit_bounds(&self, module: &Module, now: Instant) -> Bounds<Pixels> {
        let width = self.board_width();
        let place = |modules: &[Placed]| {
            let mut modules = modules.iter();
            let Some((_, place)) = modules.find(|(other, _)| other == module) else {
                unreachable!("only a module on the page is drawn");
            };
            module_bounds(*place, width)
        };
        let mut bounds = place(&self.board.dashboard.modules);
        let Some(edit) = self.edit() else {
            return bounds;
        };
        if let Some(held) = &edit.held {
            if held.module == *module && held.grip == Grip::Move {
                bounds.origin = place(&held.modules).origin + self.edit_pulled(held);
                return bounds;
            }
        }
        if let Some(glide) = &edit.glide {
            let mut from = glide.from.iter();
            let from = from.find(|(other, _)| other == module);
            if let (Some((_, from)), Some(ahead)) = (from, glide.ahead(now, width)) {
                bounds.origin += (*from - bounds.origin) * ahead;
            }
        }
        bounds
    }

    /// Where the pointer presses `module` and where it lets go to leave it at the column and row
    /// `to`, or as many columns and rows large.
    #[cfg(feature = "automation")]
    pub(crate) fn edit_path(
        &self,
        module: &Module,
        (grip, to): (Grip, [u16; 2]),
    ) -> [Point<Pixels>; 2] {
        // Inside the corner that sizes, and clear of the button that removes.
        const INSIDE: f32 = 10.0;
        let Some(place) = self.edit_place(module) else {
            unreachable!("only a module on the page is pulled");
        };
        let width = self.board_width();
        let bounds = module_bounds(place, width);
        let inside = point(px(INSIDE), px(INSIDE));
        let (from, [columns, rows]) = match grip {
            Grip::Move => (bounds.origin + inside, [place.column, place.row]),
            Grip::Size => (bounds.bottom_right() - inside, [place.columns, place.rows]),
        };
        let cell = cell(width);
        let away = |from: u16, to: u16| f32::from(to) - f32::from(from);
        let by = point(
            cell.width * away(columns, to[0]),
            cell.height * away(rows, to[1]),
        );
        let corner = self.list.viewport_bounds().origin - point(px(0.0), self.board.scrolled);
        [corner + from, corner + from + by]
    }

    /// Settles what the frame about to be drawn shows of the edit: the module chosen, how far the
    /// page is scrolled to it or along with the pointer, and where the module held lands.
    pub(crate) fn edit_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Settings can stand over a page being edited, whose modules no frame then draws.
        if self.edit().is_none() || !self.board_shown() {
            return;
        }
        // A window made too narrow for the modules and the graphs to add keeps what was done.
        if self.viewport_size.width < px(FLOW_WIDTH) {
            self.edit_finish(Ending::Done);
            return;
        }
        let now = cx.background_executor().now();
        let width = self.board_width();
        let edit = self.edited();
        let mut modules = edit.modules.iter();
        let focused = modules.find(|(_, focus)| focus.is_focused(window));
        let selected = focused.map(|(module, _)| module.clone());
        if edit.selected != selected {
            edit.selected.clone_from(&selected);
            edit.revealed = selected;
        }
        let gliding = edit
            .glide
            .as_ref()
            .is_some_and(|glide| glide.ahead(now, width).is_some());
        if !gliding {
            edit.glide = None;
        }

        let scrolled = if edit.held.is_some() {
            edit.revealed = None;
            self.edit_scroll_along()
        } else {
            self.edit_reveal();
            false
        };
        if scrolled {
            self.board_measure_scroll();
        }
        self.edit_pull_land(cx);
        if gliding || scrolled {
            window.request_animation_frame();
        }
    }

    /// Scrolls the page while the pointer holds a module near its top or bottom edge. Whether it
    /// moved.
    fn edit_scroll_along(&self) -> bool {
        let Some(held) = self.edit().and_then(|edit| edit.held.as_ref()) else {
            return false;
        };
        let view = self.list.viewport_bounds();
        let over = px(EDGE) - (held.pointer.y - view.top());
        let under = px(EDGE) - (view.bottom() - held.pointer.y);
        let step = |near: Pixels| px(EDGE_STEP) * (near / px(EDGE)).clamp(0.0, 1.0);
        let by = step(under) - step(over);
        let end = (self.list.max_offset_for_scrollbar().y - self.board.scrolled).max(px(0.0));
        let by = by.clamp(-self.board.scrolled, end);
        self.list.scroll_by(by);
        by != px(0.0)
    }

    /// Scrolls the page by the least that shows the module to reveal, its top where it is taller
    /// than the page.
    fn edit_reveal(&mut self) {
        let Some(module) = self.edited().revealed.take() else {
            return;
        };
        let width = self.board_width();
        let Some(place) = self.edit_place(&module) else {
            return;
        };
        let bounds = module_bounds(place, width);
        let (top, view) = (self.board.scrolled, self.board.view);
        let shown = if bounds.top() < top || bounds.size.height > view {
            bounds.top()
        } else if bounds.bottom() > top + view {
            bounds.bottom() - view
        } else {
            return;
        };
        let board = self.rows.iter().position(|row| matches!(row, Row::Board));
        let Some(board) = board else {
            unreachable!("a page being edited has its board");
        };
        // The list ends where the frame before did, so scrolling by a distance would stop short of
        // a module just added under it.
        self.list.scroll_to(gpui::ListOffset {
            item_ix: board,
            offset_in_item: shown,
        });
        self.board_measure_scroll();
    }
}

impl Glide {
    /// The share of the way the modules still have ahead, none once they arrived.
    fn ahead(&self, now: Instant, width: Pixels) -> Option<f32> {
        let gone = now.saturating_duration_since(self.began);
        if gone >= GLIDE || width != self.width {
            return None;
        }
        let ahead = 1.0 - gone.as_secs_f32() / GLIDE.as_secs_f32();
        Some(ahead.powi(3))
    }
}
