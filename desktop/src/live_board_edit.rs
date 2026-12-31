//! Arranging a dashboard: what the user adds, removes, moves and resizes while they edit it, how
//! each change is undone, and what the app keeps of it.
use std::sync::Arc;

use gpui::{Context, FocusHandle, Pixels, ScrollHandle, Window, px};
use serde_json::Value;

use super::LiveDashboard;

#[path = "live_board_edit_motion.rs"]
mod motion;

use crate::live_board::{FLOW_WIDTH, Module, Place, Placed};
use crate::live_board_arrange::{Grip, Size, Step, added, least, removed, stepped};
use crate::live_dashboards::{Shipped, place_shipped};
use crate::live_graphs::{arrangement, shipped};
use motion::{Glide, Held};

/// The changes undo goes back through.
const STEPS_MAX: usize = 100;
/// The room beside the page for the graphs to add, and the gap at its right.
pub(crate) const DRAWER_WIDTH: f32 = 292.0;
pub(crate) const DRAWER_MARGIN: f32 = 12.0;
/// What a graph no shipped dashboard gives a place takes.
const ADDED: Size = Size {
    columns: 4,
    rows: 6,
};
/// How the user leaves the edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ending {
    Done,
    Cancel,
}

/// A dashboard being arranged.
pub(crate) struct Edit {
    /// What Cancel puts back: the modules, and what the app kept of them.
    before: (Vec<Placed>, Option<Value>),
    /// The arrangements before each change, the oldest first.
    steps: Vec<Vec<Placed>>,
    held: Option<Held>,
    /// Everything the dashboard can show, each with the focus its module takes.
    modules: Vec<(Module, FocusHandle)>,
    /// The module that has the focus, as the frame being drawn began.
    selected: Option<Module>,
    /// The module the next frame scrolls into view.
    revealed: Option<Module>,
    glide: Option<Glide>,
    /// Why the last change could not be made.
    pub(crate) notice: Option<String>,
    pub(crate) drawer: ScrollHandle,
}

impl Edit {
    pub(crate) fn focus(&self, module: &Module) -> &FocusHandle {
        let mut modules = self.modules.iter();
        let Some((_, focus)) = modules.find(|(other, _)| other == module) else {
            unreachable!("only what the dashboard can show takes the focus");
        };
        focus
    }

    /// Everything the dashboard can show, the table of Apps first.
    pub(crate) fn modules(&self) -> impl Iterator<Item = &Module> {
        self.modules.iter().map(|(module, _)| module)
    }

    pub(crate) fn selects(&self, module: &Module) -> bool {
        self.selected.as_ref() == Some(module)
    }

    /// How the pointer holds `module`, none where it doesn't.
    pub(crate) fn holds(&self, module: &Module) -> Option<Grip> {
        let held = self.held.as_ref().filter(|held| held.module == *module);
        held.map(|held| held.grip)
    }

    /// The module the pointer holds and how.
    pub(crate) fn held(&self) -> Option<(&Module, Grip)> {
        self.held.as_ref().map(|held| (&held.module, held.grip))
    }

    /// How many changes undo can take back.
    #[cfg(feature = "automation")]
    pub(crate) fn undoes(&self) -> usize {
        self.steps.len()
    }

    fn step(&mut self, before: Vec<Placed>) {
        if self.steps.len() == STEPS_MAX {
            self.steps.remove(0);
        }
        self.steps.push(before);
        self.notice = None;
    }
}

impl LiveDashboard {
    /// Whether the page shown is one the user can arrange, in a window wide enough to show its
    /// modules where they stand.
    pub(crate) fn edit_allowed(&self) -> bool {
        self.edit_offered() && self.viewport_size.width >= px(FLOW_WIDTH)
    }

    /// Whether the page shown is one the user can arrange.
    pub(crate) fn edit_offered(&self) -> bool {
        !self.simple_shown() && self.board_shown()
    }

    pub(crate) fn edit(&self) -> Option<&Edit> {
        self.board.edit.as_deref()
    }

    /// The graphs the drawer offers, none while no edit is open.
    pub(crate) fn edit_charts(&self) -> impl Iterator<Item = String> {
        let modules = self.edit().into_iter().flat_map(Edit::modules);
        modules.filter_map(|module| match module {
            Module::Chart(id) => Some(id.to_string()),
            Module::Apps
            | Module::Parts
            | Module::Answer
            | Module::Flow
            | Module::Happened
            | Module::ThisMac
            | Module::Sensors
            | Module::Repeats => None,
        })
    }

    /// How wide the page draws its modules, beside the graphs to add while the user edits it.
    pub(crate) fn board_width(&self) -> Pixels {
        if self.edit().is_none() {
            return self.viewport_size.width;
        }
        self.viewport_size.width - px(DRAWER_WIDTH + DRAWER_MARGIN)
    }

    /// Gives the dashboard of the page `route` the arrangement the app `kept`, and says so in the
    /// window where it can't be read.
    pub(crate) fn edit_restore(&mut self, route: &str, kept: Value) {
        let Some(dashboard) = Shipped::of(route) else {
            unreachable!("only the page of a dashboard keeps an arrangement");
        };
        if let Err(error) = self.board.restore(dashboard, kept) {
            self.native.notice = Some(format!(
                "Your arrangement of the {} page could not be read, so it shows the first one. \
                 {error}",
                dashboard.title
            ));
        }
    }

    pub(crate) fn edit_begin(&mut self, cx: &mut Context<Self>) {
        if !self.edit_allowed() || self.edit().is_some() {
            return;
        }
        self.end_reading_preview(cx);
        self.drag = None;
        let graphs = self.board.dashboard.graphs.iter();
        let charts = graphs.map(|graph| Module::Chart(graph.id.clone().into()));
        let modules = [
            Module::Apps,
            Module::Flow,
            Module::Happened,
            Module::Repeats,
            Module::ThisMac,
            Module::Sensors,
        ];
        let modules = modules.into_iter().chain(charts);
        self.board.edit = Some(Box::new(Edit {
            before: (
                self.board.dashboard.modules.clone(),
                self.board.kept.clone(),
            ),
            steps: Vec::new(),
            held: None,
            modules: modules.map(|module| (module, cx.focus_handle())).collect(),
            selected: None,
            revealed: None,
            glide: None,
            notice: None,
            drawer: ScrollHandle::new(),
        }));
        self.files_chart_relaid();
        cx.notify();
    }

    /// Ends the edit. What the pointer still holds goes back first.
    pub(crate) fn edit_finish(&mut self, ending: Ending) {
        self.edit_let_go();
        let Some(edit) = self.board.edit.take() else {
            return;
        };
        if ending == Ending::Cancel {
            (self.board.dashboard.modules, self.board.kept) = edit.before;
        }
        self.files_chart_relaid();
    }

    /// Puts back the module the pointer holds. False where it holds none.
    pub(crate) fn edit_let_go(&mut self) -> bool {
        let Some(held) = self.board.edit.as_mut().and_then(|edit| edit.held.take()) else {
            return false;
        };
        self.board.dashboard.modules = held.modules;
        true
    }

    /// The module the user chose, which the arrow keys move.
    pub(crate) fn edit_chosen(&self, window: &Window) -> Option<&Module> {
        let mut modules = self.edit()?.modules.iter();
        let chosen = modules.find(|(_, focus)| focus.is_focused(window));
        chosen.map(|(module, _)| module)
    }

    /// Steps out of what the user is in the midst of: a module held, then one chosen, then the
    /// edit itself. False where nothing is edited.
    pub(crate) fn edit_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.edit().is_none() || !self.board_shown() {
            return false;
        }
        let selected = self.edit_chosen(window).is_some();
        if !self.edit_let_go() {
            if selected {
                self.focus_root(window, cx);
            } else {
                self.edit_finish(Ending::Done);
            }
        }
        cx.notify();
        true
    }

    /// Shows `modules` in place of those the page shows, as one change undo takes back.
    fn edit_arrange(&mut self, modules: Vec<Placed>, cx: &mut Context<Self>) {
        if modules == self.board.dashboard.modules {
            return;
        }
        self.edit_glide(cx);
        let before = std::mem::replace(&mut self.board.dashboard.modules, modules);
        self.edited().step(before);
        self.edit_keep();
        cx.notify();
    }

    /// Takes back the last change.
    pub(crate) fn edit_undo(&mut self, cx: &mut Context<Self>) {
        self.edit_let_go();
        let Some(before) = self.edited().steps.pop() else {
            return;
        };
        self.edit_glide(cx);
        self.board.dashboard.modules = before;
        self.edited().notice = None;
        self.edit_keep();
        cx.notify();
    }

    /// Puts back the arrangement Flightdeck ships.
    pub(crate) fn edit_reset(&mut self, cx: &mut Context<Self>) {
        if self.edit().is_some() {
            self.edit_arrange(self.board.shipped.modules().to_vec(), cx);
        }
    }

    /// Chooses `module`, which gets a place first where it has none.
    pub(crate) fn edit_add(
        &mut self,
        module: &Module,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit().is_none() {
            return;
        }
        if self.edit_place(module).is_none() {
            let place = place_shipped(module, self.board.shipped);
            let size = place.map_or(ADDED, |place| Size {
                columns: place.columns,
                rows: place.rows,
            });
            let Some(modules) = added(&self.board.dashboard.modules, module.clone(), size) else {
                self.edited().notice = Some("The dashboard has no room for more.".into());
                cx.notify();
                return;
            };
            self.edit_arrange(modules, cx);
        }
        self.edit_choose(module, window, cx);
    }

    /// Takes `module` off the dashboard and chooses the one that stood after it.
    pub(crate) fn edit_remove(
        &mut self,
        module: &Module,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit().is_none() {
            return;
        }
        let placed = &self.board.dashboard.modules;
        let Some(index) = placed.iter().position(|(other, _)| other == module) else {
            return;
        };
        let after = placed.get(index + 1);
        let before = index.checked_sub(1).and_then(|index| placed.get(index));
        let neighbor = after.or(before).map(|(module, _)| module.clone());
        self.edit_arrange(removed(placed, module), cx);
        match neighbor {
            Some(neighbor) => self.edit_choose(&neighbor, window, cx),
            None => self.focus_root(window, cx),
        }
    }

    /// Gives `module` the focus and scrolls it into view.
    pub(crate) fn edit_choose(
        &mut self,
        module: &Module,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edit = self.edited();
        let focus = edit.focus(module).clone();
        edit.revealed = Some(module.clone());
        window.focus(&focus, cx);
        cx.notify();
    }

    fn edit_step(&mut self, module: &Module, step: (Grip, Step), cx: &mut Context<Self>) {
        let dashboard = &self.board.dashboard;
        let least = least(module, &dashboard.graphs);
        if let Some(modules) = stepped(&dashboard.modules, module, step, least) {
            self.edit_arrange(modules, cx);
        }
        self.edited().revealed = Some(module.clone());
    }

    /// Takes the keys that arrange the dashboard. False where the page's own keys have the event.
    pub(crate) fn edit_keyboard(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        if self.edit().is_none() {
            let begins = key == "e" && !modifiers.modified() && self.edit_allowed();
            if begins {
                self.edit_begin(cx);
            }
            return begins;
        }
        if modifiers.platform {
            if key == "z" && !modifiers.shift {
                self.edit_undo(cx);
            }
            return key == "z";
        }
        if key == "e" && !modifiers.shift {
            self.edit_finish(Ending::Done);
            cx.notify();
            return true;
        }

        let Some(module) = self.edit_chosen(window).cloned() else {
            return false;
        };
        let step = match key {
            "left" => Step::Left,
            "right" => Step::Right,
            "up" => Step::Up,
            "down" => Step::Down,
            "backspace" | "delete" => {
                self.edit_remove(&module, window, cx);
                return true;
            }
            _ => return false,
        };
        let grip = if modifiers.shift {
            Grip::Size
        } else {
            Grip::Move
        };
        self.edit_step(&module, (grip, step), cx);
        true
    }

    /// Keeps the arrangement for the next launch, and nothing where it is the shipped one. One
    /// that a command shows to try it out names graphs of its own, so none of it is kept.
    fn edit_keep(&mut self) {
        let dashboard = &self.board.dashboard;
        if !Arc::ptr_eq(&dashboard.graphs, &shipped().graphs) {
            return;
        }
        let differs = dashboard.modules != self.board.shipped.modules();
        self.board.kept = differs.then(|| arrangement(&dashboard.modules));
    }

    fn edited(&mut self) -> &mut Edit {
        let Some(edit) = &mut self.board.edit else {
            unreachable!("only a dashboard being edited is arranged");
        };
        edit
    }

    /// Where `module` stands on the dashboard, none where it isn't on it.
    pub(crate) fn edit_place(&self, module: &Module) -> Option<Place> {
        let mut modules = self.board.dashboard.modules.iter();
        modules
            .find(|(other, _)| other == module)
            .map(|(_, place)| *place)
    }
}
