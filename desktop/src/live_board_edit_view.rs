//! What a dashboard draws while the user arranges it: the columns behind its modules, where the
//! module held would land, and over each module what moves, sizes and removes it.
use gpui::{
    AnyElement, Bounds, Context, CursorStyle, Div, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Stateful, WeakEntity, Window, canvas, div, prelude::*,
    px, rgb, rgba,
};

use crate::live_board::{COLUMNS, Grid, MODULE_RADIUS, Module, Place, ink, place};
use crate::live_board_arrange::Grip;
use crate::live_chart_view::happened_view::HAPPENED_TITLE;
use crate::live_chart_view::repeats_view::REPEATS_TITLE;
use crate::live_chart_view::sensors_view::SENSORS_TITLE;
use crate::live_chart_view::simple_view::flow_view::FLOW_TITLE;
use crate::live_controls::{Ground, Lit};
use crate::live_dashboard::LiveDashboard;
use crate::live_graphs::module_id;

const COLUMN_LINE: u32 = 0xffff_ff0b;
const LANDING: u32 = 0xffff_ff14;
const REMOVE_SIZE: f32 = 24.0;
/// What the parts over one module share the pointer by.
const OVER: &str = "edit-module";
const GRIP_SIZE: f32 = 26.0;
const GRIP_MARK: f32 = 14.0;
/// The room at the right of a module's heading that its remove button takes.
pub(crate) const REMOVE_ROOM: f32 = 36.0;
/// The room under the last module for one to be put there.
const ROOM_BELOW: f32 = 120.0;

impl LiveDashboard {
    /// How tall the board is, which fills the window while the user arranges it.
    pub(super) fn edit_height(&self) -> Pixels {
        let modules = self.board_modules();
        let height = self.board_grid(&modules).height(&modules);
        if self.edit().is_none() && !self.board.dashboard.modules.is_empty() {
            return height;
        }
        (height + px(ROOM_BELOW)).max(self.board.view)
    }

    /// What stands behind the modules.
    pub(super) fn edit_behind(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(edit) = self.edit() else {
            return Vec::new();
        };
        let grid = Grid::of(self.board_width());
        let mut behind: Vec<AnyElement> = (0..COLUMNS)
            .map(|column| {
                let left = grid.bounds(place(column, 0, 1, 1)).left();
                let line = div().absolute().top_0().bottom_0().left(left).w(px(1.0));
                line.bg(rgba(COLUMN_LINE)).into_any_element()
            })
            .collect();
        if let Some((module, grip)) = edit.held() {
            if let Some(place) = self.edit_place(module) {
                behind.push(landing_box(grid.bounds(place)).into_any_element());
            }
            behind.push(edit_pointer(cx.weak_entity(), grip).into_any_element());
        }
        behind
    }

    /// What moves, sizes and removes `module`, over what it shows. It takes the pointer from the
    /// module under it.
    pub(super) fn edit_over(&self, module: &Module, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.edit()?;
        let selected = edit.selects(module);
        let place = self.edit_place(module)?;
        let id = module_id(module).to_owned();
        let label = format!("{}, {}", self.edit_title(module), place_words(place));

        let over = div()
            .id(gpui::SharedString::from(format!("edit-{id}")))
            .group(OVER)
            .debug_selector(move || format!("edit-module:{id}"))
            .role(gpui::Role::Group)
            .aria_label(label)
            .aria_description(
                "The arrow keys move it, with Shift they size it, and Delete removes it",
            )
            .aria_selected(selected)
            .absolute()
            .inset_0()
            .rounded(px(8.0))
            .block_mouse_except_scroll()
            .cursor(CursorStyle::OpenHand)
            .track_focus(&edit.focus(module).clone().tab_stop(true))
            .on_mouse_down(MouseButton::Left, press(module, Grip::Move, cx))
            .child(remove_button(module, &self.edit_title(module), cx))
            .child(size_grip(module, cx))
            .children(selected.then(outline));
        Some(over.into_any_element())
    }

    /// Marks `shell`, the module the pointer moves, as lifted from the page.
    pub(super) fn edit_lifted(&self, shell: Stateful<Div>, module: &Module) -> Stateful<Div> {
        shell.when(self.edit_moves(module), gpui::Styled::shadow_lg)
    }

    /// Whether the pointer moves a module over the others.
    pub(crate) fn edit_moving(&self) -> bool {
        let held = self.edit().and_then(|edit| edit.held());
        held.is_some_and(|(_, grip)| grip == Grip::Move)
    }

    /// Whether the pointer moves `module`, which then stands over the others.
    pub(super) fn edit_moves(&self, module: &Module) -> bool {
        self.edit().and_then(|edit| edit.holds(module)) == Some(Grip::Move)
    }

    /// The title `module` has.
    pub(crate) fn edit_title(&self, module: &Module) -> String {
        let graph = self.board.dashboard.graphs.graph(module_id(module));
        match (graph, module) {
            (Some(graph), _) => (self.board_panel(&graph.id))
                .map_or_else(|| graph.title_on(None), |panel| panel.title.clone()),
            (None, Module::Flow) => FLOW_TITLE.into(),
            (None, Module::Happened) => HAPPENED_TITLE.into(),
            (None, Module::ThisMac) => self.this_mac_title().into(),
            (None, Module::Sensors) => SENSORS_TITLE.into(),
            (None, Module::Repeats) => REPEATS_TITLE.into(),
            (None, _) => "Table of Apps".into(),
        }
    }
}

/// The outline of the module that has the keyboard, apart from it so that it moves nothing in it.
fn outline() -> Div {
    let outline = div().absolute().inset_0().rounded(px(8.0));
    outline.border_2().border_color(rgb(ink::TEXT))
}

fn landing_box(bounds: Bounds<Pixels>) -> Div {
    div()
        .absolute()
        .left(bounds.left())
        .top(bounds.top())
        .w(bounds.size.width)
        .h(bounds.size.height)
        .rounded(px(8.0))
        .bg(rgba(LANDING))
}

fn place_words(place: Place) -> String {
    format!(
        "{} columns wide and {} rows high, at column {}, row {}",
        place.columns,
        place.rows,
        place.column + 1,
        place.row + 1
    )
}

fn press(
    module: &Module,
    grip: Grip,
    cx: &Context<LiveDashboard>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
    let module = module.clone();
    cx.listener(move |page, event: &MouseDownEvent, window, cx| {
        page.edit_press((&module, grip), event.position, window, cx);
        // The module would otherwise hand the focus on to what holds the page.
        window.prevent_default();
        cx.stop_propagation();
    })
}

fn remove_button(module: &Module, title: &str, cx: &Context<LiveDashboard>) -> Stateful<Div> {
    let id = module_id(module).to_owned();
    let module = module.clone();
    div()
        .id("edit-remove")
        .debug_selector(move || format!("edit-remove:{id}"))
        .role(gpui::Role::Button)
        .aria_label(format!("Remove {title}"))
        .absolute()
        .right(px(6.0))
        .top(px(5.0))
        .size(px(REMOVE_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        // Opaque, since a reading beside the title may run under it, and quiet, since every module
        // carries one.
        .bg(rgb(ink::MODULE))
        .lit_words(Ground::Raised)
        .cursor(CursorStyle::Arrow)
        .text_size(px(15.0))
        .text_color(rgb(ink::LABEL))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |page, _, window, cx| page.edit_remove(&module, window, cx)))
        .child("×")
}

fn size_grip(module: &Module, cx: &Context<LiveDashboard>) -> Div {
    let id = module_id(module).to_owned();
    div()
        .debug_selector(move || format!("edit-size:{id}"))
        .absolute()
        .right_0()
        .bottom_0()
        .size(px(GRIP_SIZE))
        .cursor(CursorStyle::ResizeUpLeftDownRight)
        .on_mouse_down(MouseButton::Left, press(module, Grip::Size, cx))
        // It traces the corner itself, since the last time label of a graph ends right beside it,
        // and stays faint but on the module under the pointer, since every module carries one.
        .child(
            div()
                .absolute()
                .right_0()
                .bottom_0()
                .size(px(GRIP_MARK))
                .border_r_2()
                .border_b_2()
                .rounded_br(px(MODULE_RADIUS))
                .border_color(rgb(ink::EDGE))
                .group_hover(OVER, |mark| mark.border_color(rgb(ink::VALUE))),
        )
}

/// Follows the pointer wherever it goes until it lets go of the module it holds by `grip`.
fn edit_pointer(view: WeakEntity<LiveDashboard>, grip: Grip) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            window.set_window_cursor_style(match grip {
                Grip::Move => CursorStyle::ClosedHand,
                Grip::Size => CursorStyle::ResizeUpLeftDownRight,
            });
            let page = view.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                let Some(page) = page.upgrade().filter(|_| phase.capture()) else {
                    return;
                };
                page.update(cx, |page, cx| {
                    page.edit_pull(event.position, cx);
                    // The button can come up over another app, which tells this one nothing.
                    if event.pressed_button != Some(MouseButton::Left) {
                        page.edit_release(cx);
                    }
                });
                cx.stop_propagation();
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                let left = event.button == MouseButton::Left;
                let Some(page) = view.upgrade().filter(|_| phase.capture() && left) else {
                    return;
                };
                page.update(cx, |page, cx| {
                    page.edit_pull(event.position, cx);
                    page.edit_release(cx);
                });
                cx.stop_propagation();
            });
        },
    )
    .absolute()
    .size(px(0.0))
}
