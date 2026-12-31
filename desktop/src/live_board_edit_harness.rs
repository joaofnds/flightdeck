//! What the tests of an edit do to a dashboard and read of it.
use gpui::{Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, px, size};

use super::super::super::tests::{MORNING, window_opened_again};
use super::super::Board;
use crate::live_board::{Grid, Module, Place};
use crate::live_graphs::module_id;

impl Board {
    /// The dashboard being edited, in a window 1320 points wide.
    pub(super) fn editing(cx: &mut TestAppContext, label: &str) -> Self {
        let mut board = Self::wide(cx, label);
        board.keys("e");
        assert!(board.shows("edit-drawer"));
        board
    }

    pub(super) fn wide(cx: &mut TestAppContext, label: &str) -> Self {
        let board = Self::open(cx, label);
        board.context.simulate_resize(size(px(1320.0), px(900.0)));
        board.context.run_until_parked();
        board
    }

    pub(super) fn place(&self, id: &str) -> Option<Place> {
        self.page.read_with(&self.context, |page, _| {
            page.edit_place(&page.board.dashboard.graphs.module(id).unwrap())
        })
    }

    /// The modules on the dashboard, from the top.
    pub(super) fn arranged(&self) -> Vec<(String, Place)> {
        self.page.read_with(&self.context, |page, _| {
            let modules = page.board.dashboard.modules.iter();
            let named = |(module, place): &(Module, Place)| (module_id(module).to_owned(), *place);
            modules.map(named).collect()
        })
    }

    /// Takes every graph off the dashboard being edited.
    pub(super) fn remove_graphs(&mut self) {
        self.page.update_in(&mut self.context, |page, window, cx| {
            let modules = page.board.dashboard.modules.iter();
            let modules: Vec<Module> = modules.map(|(module, _)| module.clone()).collect();
            for module in modules {
                if matches!(module, Module::Chart(_)) {
                    page.edit_remove(&module, window, cx);
                }
            }
        });
        self.context.run_until_parked();
    }

    pub(super) fn focus(&mut self, id: &str) {
        self.page.update_in(&mut self.context, |page, window, cx| {
            let module = page.board.dashboard.graphs.module(id).unwrap();
            page.edit_choose(&module, window, cx);
        });
        self.context.run_until_parked();
    }

    /// The module that has the keyboard.
    pub(super) fn focused(&mut self) -> Option<String> {
        self.page.update_in(&mut self.context, |page, window, _| {
            let edit = page.edit()?;
            let mut modules = edit.modules();
            let focused = modules.find(|module| edit.focus(module).is_focused(window))?;
            Some(module_id(focused).to_owned())
        })
    }

    /// Gives the dashboard shown an arrangement kept before, as the window's launch does.
    pub(super) fn restore(&mut self, kept: serde_json::Value) {
        self.page.update(&mut self.context, |page, cx| {
            let route = page.request.route.clone();
            page.edit_restore(&route, kept);
            cx.notify();
        });
        self.context.run_until_parked();
    }

    pub(super) fn reset(&mut self) {
        self.page.update(
            &mut self.context,
            crate::live_dashboard::LiveDashboard::edit_reset,
        );
        self.context.run_until_parked();
    }

    /// The window opened again from what this one keeps as it closes.
    pub(super) fn opened_again(mut self, cx: &mut TestAppContext) -> Self {
        let state = (self.page).update(&mut self.context, |page, _| page.window_state());
        self.close();
        let (page, context) = window_opened_again(cx, state, MORNING + 6);
        context.run_until_parked();
        Self { page, context }
    }

    pub(super) fn point_in(&mut self, selector: &'static str) -> Point<Pixels> {
        let bounds = self.context.debug_bounds(selector);
        bounds.unwrap_or_else(|| panic!("{selector}")).center()
    }

    pub(super) fn hold(&mut self, at: Point<Pixels>) {
        let (left, keys) = (MouseButton::Left, Modifiers::none());
        self.context.simulate_mouse_down(at, left, keys);
        self.context.run_until_parked();
    }

    /// Moves the pointer that holds a module.
    pub(super) fn pull(&mut self, to: Point<Pixels>) {
        let (left, keys) = (MouseButton::Left, Modifiers::none());
        self.context.simulate_mouse_move(to, Some(left), keys);
        self.context.run_until_parked();
    }

    pub(super) fn release(&mut self, at: Point<Pixels>) {
        let (left, keys) = (MouseButton::Left, Modifiers::none());
        self.context.simulate_mouse_up(at, left, keys);
        self.context.run_until_parked();
    }

    /// Drags what `selector` names by `columns` and `rows`.
    pub(super) fn carry(&mut self, selector: &'static str, columns: f32, rows: f32) {
        let from = self.point_in(selector);
        let to = from + self.cells(columns, rows);
        self.hold(from);
        self.pull(to);
        self.release(to);
    }

    pub(super) fn cells(&self, columns: f32, rows: f32) -> Point<Pixels> {
        let cell = self
            .page
            .read_with(&self.context, |page, _| Grid::of(page.board_width()).cell());
        gpui::point(cell.width * columns, cell.height * rows)
    }

    pub(super) fn left_of(&mut self, selector: &'static str) -> Pixels {
        self.context.debug_bounds(selector).unwrap().left()
    }

    pub(super) fn context(&mut self) -> &mut VisualTestContext {
        &mut self.context
    }
}
