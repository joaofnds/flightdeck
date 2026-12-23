//! The board's table of Apps, each with the color the charts give it, and of their programs.
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Div, Entity, IntoElement, Pixels, ScrollWheelEvent, div, point,
    prelude::*, px, rgb, size, uniform_list,
};
use num_traits::ToPrimitive;
#[cfg(feature = "automation")]
use serde_json::{Value, json};

use crate::charts;
use crate::live_board::{COLUMNS_MEASURED, Column, MODULE_RADIUS, Module, Sort, ink};
use crate::live_chart_view::board_view::{board_notice, module_heading};
use crate::live_chart_view::edit_view::REMOVE_ROOM;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::{DASHBOARDS, Left, Shipped};
use crate::live_graphs::{Dashboard, shipped};
use crate::live_presentation::clock;
use crate::live_projection::{AppKeyed, BoardApp, BoardTable, TableListed};
use crate::live_simple::flow::tint;
use crate::live_views::chrome::{Icon, icon};
use crate::native_input::{Field, TextInput};

#[path = "live_board_table_rows.rs"]
mod rows;

use rows::{TableRow, table_rows};

const HEADINGS_TOP: f32 = 34.0;
const ROW_HEIGHT: f32 = 24.0;
const ROW_PADDING: f32 = 12.0;
const METER_HEIGHT: f32 = 5.0;
const SWATCH: f32 = 8.0;
/// Between a name and what stands beside it.
const NAME_GAP: f32 = 8.0;
/// The narrowest an App's name stands while a reading can be left out to give it room.
const NAME_WIDTH_MIN: f32 = 96.0;
const FADE_HEIGHT: f32 = 36.0;
/// What a chevron before an App's name takes, which every App's row leaves room for.
const CHEVRON: f32 = 16.0;
/// The room each side of the words of a button in the heading.
const BUTTON_PADDING: f32 = 6.0;
/// The most Apps opened into their programs, since a read of the charts takes the programs of each.
const OPENED_MAX: usize = 6;
/// The table's width from which its heading has room for the field that finds an App.
const FIND_TABLE_WIDTH_MIN: f32 = 400.0;

/// The field that keeps only the rows whose name holds its text.
const FIND_FIELD: Field = Field {
    id: "board-find",
    accessibility_id: "flightdeck.board-find",
    label: "Find an app or a program",
    placeholder: "Part of a name",
    hint: "Find",
    width: 84.0,
    height: 22.0,
    background: ink::RAISED,
};
/// The table's width from which its columns stand further apart.
const WIDE: f32 = 780.0;
const WIDE_COLUMN_EXTRA: f32 = 24.0;

/// What the user chose of the board, and where its parts are scrolled to.
pub(crate) struct BoardState {
    /// The graphs the board has and where they stand.
    pub(crate) dashboard: Dashboard,
    /// What the app keeps of where the modules stand, none for the arrangement Flightdeck ships.
    /// It holds an arrangement that could not be read as it was found, until the user edits.
    pub(crate) kept: Option<serde_json::Value>,
    /// The dashboard shown as Flightdeck ships it.
    pub(crate) shipped: &'static Shipped,
    /// How the dashboards of the other pages were left, by their routes.
    pub(crate) left: BTreeMap<&'static str, Left>,
    /// The edit the user makes of the dashboard, while they make one.
    pub(crate) edit: Option<Box<crate::live_dashboard::Edit>>,
    pub(crate) sort: Sort,
    /// The App the graphs color alone, on whichever dashboard is shown.
    pub(crate) singled: Option<AppKeyed>,
    /// The part of the Mac the Simple page shows.
    pub(crate) part: crate::live_simple::Part,
    /// The part whose use the dashboard shown splits, where it has that module.
    pub(crate) flow: crate::live_simple::Part,
    /// How far the board is scrolled, as the frame being drawn began.
    pub(crate) scrolled: Pixels,
    /// How tall the part of the board in view is, as the frame before drew it.
    pub(crate) view: Pixels,
    pub(crate) table: TableState,
    /// Where What happened is scrolled to.
    pub(crate) happened: gpui::UniformListScrollHandle,
    /// Where the facts of the Mac are.
    pub(crate) this_mac: gpui::UniformListScrollHandle,
    pub(crate) sensors: gpui::UniformListScrollHandle,
    /// Where the tabs of the pages are scrolled to in a window too narrow for them all.
    pub(crate) tabs: gpui::ScrollHandle,
    pub(crate) strip: crate::live_dashboard::StripState,
}

impl Default for BoardState {
    fn default() -> Self {
        Self {
            dashboard: shipped().clone(),
            kept: None,
            shipped: &DASHBOARDS[0],
            left: BTreeMap::new(),
            edit: None,
            sort: Sort::default(),
            singled: None,
            part: crate::live_simple::Part::default(),
            flow: crate::live_simple::Part::default(),
            scrolled: Pixels::default(),
            view: Pixels::default(),
            table: TableState::default(),
            happened: gpui::UniformListScrollHandle::default(),
            this_mac: gpui::UniformListScrollHandle::default(),
            sensors: gpui::UniformListScrollHandle::default(),
            tabs: gpui::ScrollHandle::new(),
            strip: crate::live_dashboard::StripState::default(),
        }
    }
}

/// What the user chose of the table, on whichever dashboard it stands.
#[derive(Default)]
pub(crate) struct TableState {
    listed: TableListed,
    /// The field that finds an App, none until the window has one.
    pub(crate) find: Option<Entity<TextInput>>,
    find_text: String,
    scroll: gpui::UniformListScrollHandle,
}

/// How wide the parts of a table's row are, and the readings it has room for.
#[derive(Clone, Copy)]
struct Widths {
    meter: f32,
    extra: f32,
    /// Whether each of `COLUMNS_MEASURED` is shown.
    shown: [bool; COLUMNS_MEASURED.len()],
}

impl Widths {
    /// Leaves out the last readings of a table `table` wide where the names would stand narrower
    /// than they can be read, but never the one the rows are `sorted` by.
    fn of(table: Pixels, sorted: Column) -> Self {
        let (meter, extra) = if table >= px(WIDE) {
            (92.0, WIDE_COLUMN_EXTRA)
        } else {
            (48.0, 0.0)
        };
        let mut widths = Self {
            meter,
            extra,
            shown: [true; COLUMNS_MEASURED.len()],
        };
        for (index, column) in COLUMNS_MEASURED.into_iter().enumerate().rev() {
            if widths.name(table) >= px(NAME_WIDTH_MIN) {
                break;
            }
            widths.shown[index] = column == sorted;
        }
        widths
    }

    /// The room the readings of a table `table` wide leave a name.
    fn name(self, table: Pixels) -> Pixels {
        let readings = self.columns().map(|column| self.column(column));
        let taken = readings.fold(px(0.0), |taken, width| taken + width);
        table - px(2.0 * ROW_PADDING + CHEVRON + SWATCH + 2.0 * NAME_GAP + self.meter) - taken
    }

    fn columns(self) -> impl Iterator<Item = Column> {
        let columns = COLUMNS_MEASURED.into_iter().zip(self.shown);
        columns.filter_map(|(column, shown)| shown.then_some(column))
    }

    fn column(self, column: Column) -> Pixels {
        let width = match column {
            Column::Name => unreachable!("the name takes the room the readings leave"),
            Column::Processor => 44.0,
            Column::Memory | Column::Disk => 60.0,
            Column::Power => 56.0,
            Column::Processes => 66.0,
        };
        px(width + self.extra)
    }
}

impl LiveDashboard {
    pub(crate) fn board_table(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let table = self.files_board_table();
        let widths = Widths::of(width, self.board_meter());
        let listed = Rc::new(self.board_table_listed());
        let biggest = table.map_or(0.0, |table| biggest(table, self.board_meter()));
        let notice = self.board_table_notice().map(|text| {
            let area = Bounds::new(
                point(px(0.0), px(HEADINGS_TOP + ROW_HEIGHT)),
                size(width, px(4.0 * ROW_HEIGHT)),
            );
            board_notice(&text, area)
        });
        let editing = self.edit().is_some();
        let rows = uniform_list(
            "board-apps-rows",
            listed.len(),
            cx.processor(move |page, range: Range<usize>, _, cx| {
                page.board_table_rows((&listed, range), (widths, biggest), cx)
            }),
        )
        .track_scroll(&self.board.table.scroll)
        .size_full();

        div()
            .size_full()
            .child(
                module_heading(self.board_table_title())
                    .when(editing, |heading| heading.right(px(REMOVE_ROOM)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(ink::VALUE))
                            .child(self.board_table_note()),
                    )
                    .when(!editing, |heading| {
                        heading.child(self.board_table_controls(width, cx))
                    }),
            )
            .child(self.board_table_headings(widths, cx))
            .child(
                div()
                    .absolute()
                    .top(px(HEADINGS_TOP + ROW_HEIGHT))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .on_scroll_wheel(cx.listener(Self::board_table_scrolled))
                    .child(rows),
            )
            .children(rows_go_on(&self.board.table.scroll).then(rows_fade))
            .children(notice)
            .into_any_element()
    }

    fn board_table_title(&self) -> &'static str {
        if self.board.table.listed.programs {
            "Programs"
        } else {
            "Apps"
        }
    }

    /// The field that finds an App and the choice of what the table lists.
    fn board_table_controls(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let find = self.board.table.find.clone();
        let programs = self.board.table.listed.programs;
        let choice = [("Apps", false), ("Programs", true)].map(|(name, wanted)| {
            let picked = programs == wanted;
            div()
                .id(name)
                .debug_selector(move || format!("board-lists:{name}"))
                .role(gpui::Role::Tab)
                .aria_label(name)
                .aria_selected(picked)
                .flex_shrink_0()
                .px(px(BUTTON_PADDING))
                .rounded(px(5.0))
                .focusable()
                .tab_stop(true)
                .focus(charts::focus_ring)
                .text_color(rgb(ink::LABEL))
                .hover(|style| style.bg(rgb(ink::RAISED)).text_color(rgb(ink::TEXT)))
                .when(picked, |tab| {
                    tab.bg(rgb(ink::SELECTED)).text_color(rgb(ink::TEXT))
                })
                .on_click(cx.listener(move |page, _, _, cx| page.board_list(wanted, cx)))
                .child(name)
        });
        div()
            .ml_auto()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(2.0))
            .mr(px(-BUTTON_PADDING))
            .children(find.filter(|_| width >= px(FIND_TABLE_WIDTH_MIN)))
            .child(div().w(px(4.0)))
            .children(choice)
    }

    /// Has the table list every program, or the Apps.
    pub(crate) fn board_list(&mut self, programs: bool, cx: &mut Context<Self>) {
        self.board.table.listed.programs = programs;
        self.board.table.scroll = gpui::UniformListScrollHandle::default();
        self.submit();
        cx.notify();
    }

    /// What the table on the page lists beside its Apps, for a read to take, nothing where the page
    /// has no table.
    pub(crate) fn table_listed(&self) -> TableListed {
        let mut modules = self.board.dashboard.modules.iter();
        let stands = self.board_shown()
            && !self.simple_shown()
            && modules.any(|(module, _)| *module == Module::Apps);
        if stands {
            self.board.table.listed.clone()
        } else {
            TableListed::default()
        }
    }

    fn board_table_listed(&self) -> Vec<TableRow> {
        let state = &self.board.table;
        self.files_board_table().map_or_else(Vec::new, |table| {
            table_rows(
                table,
                self.board.sort,
                &state.find_text,
                &state.listed.opened,
            )
        })
    }

    /// Gives the table its field that finds an App.
    pub(crate) fn board_find_begin(&mut self, cx: &mut Context<Self>) {
        let find = cx.new(|cx| TextInput::new(FIND_FIELD, cx));
        cx.observe(&find, |page, find, cx| page.board_find_changed(&find, cx))
            .detach();
        self.board.table.find = Some(find);
    }

    /// Follows the text of the field that finds an App.
    fn board_find_changed(&mut self, find: &Entity<TextInput>, cx: &mut Context<Self>) {
        let text = &find.read(cx).text.content;
        if *text != self.board.table.find_text {
            self.board.table.find_text.clone_from(text);
            cx.notify();
        }
    }

    /// The column the meters show, which is the processor's while the names are sorted.
    fn board_meter(&self) -> Column {
        match self.board.sort.column {
            Column::Name => Column::Processor,
            column => column,
        }
    }

    /// What the readings of the table are of.
    fn board_table_note(&self) -> String {
        match self.files_board_table().and_then(|table| table.second) {
            Some(second) => format!("at {}", clock(second, true)),
            None => self
                .board_range_text()
                .map_or_else(|| "average".into(), |range| format!("average, {range}")),
        }
    }

    /// Why the table lists no App, none where it lists some.
    fn board_table_notice(&self) -> Option<String> {
        let Some(table) = self.files_board_table() else {
            return Some("Loading".into());
        };
        let state = &self.board.table;
        let owners = if state.listed.programs {
            // The Apps' rows stay out of a table that waits for its programs.
            match &table.programs {
                Some(programs) => programs,
                None => return Some("Loading".into()),
            }
        } else {
            &table.apps
        };
        if !owners.is_empty() {
            let found = state.find_text.is_empty() || !self.board_table_listed().is_empty();
            return (!found).then(|| format!("Nothing here is named “{}”", state.find_text));
        }
        Some(table.second.map_or_else(
            || "No readings in this range".into(),
            |second| format!("No readings at {}", clock(second, true)),
        ))
    }

    fn board_table_scrolled(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        rows_keep_wheel(&self.board.table.scroll, event, window, cx);
    }

    fn board_table_headings(&self, widths: Widths, cx: &mut Context<Self>) -> Div {
        let editing = self.edit().is_some();
        let heading = |column: Column, cx: &mut Context<Self>| {
            let sort = self.board.sort;
            let sorted = sort.column == column;
            let arrow = if sort.ascending() { "↑" } else { "↓" };
            div()
                .id(column.title())
                .debug_selector(move || format!("board-sort:{}", column.title()))
                .role(gpui::Role::Button)
                .aria_label(format!("Sort by {}", column.title()))
                .aria_selected(sorted)
                .flex()
                .items_center()
                .gap(px(3.0))
                .h_full()
                .rounded(px(4.0))
                .focusable()
                .tab_stop(!editing)
                .focus(charts::focus_ring)
                .text_color(rgb(if sorted { ink::TEXT } else { ink::LABEL }))
                .hover(|style| style.text_color(rgb(ink::TEXT)))
                .on_click(cx.listener(move |page, _, _, cx| page.board_sort(column, cx)))
                .children(sorted.then_some(arrow))
                .child(column.title())
        };
        let name = heading(Column::Name, cx);
        let measured = widths.columns().map(|column| {
            heading(column, cx)
                .justify_end()
                .w(widths.column(column))
                .flex_shrink_0()
        });

        div()
            .absolute()
            .top(px(HEADINGS_TOP))
            .left_0()
            .right_0()
            .h(px(ROW_HEIGHT))
            .px(px(ROW_PADDING))
            .flex()
            .items_center()
            .bg(rgb(ink::RAISED))
            .text_size(px(11.0))
            .child(div().w(px(CHEVRON)).flex_shrink_0())
            .child(div().flex_1().min_w_0().h_full().flex().child(name))
            .child(div().w(px(widths.meter)).flex_shrink_0())
            .children(measured)
    }

    pub(crate) fn board_sort(&mut self, column: Column, cx: &mut Context<Self>) {
        self.board.sort = self.board.sort.pressed(column);
        cx.notify();
    }

    fn board_table_rows(
        &self,
        (listed, range): (&[TableRow], Range<usize>),
        (widths, biggest): (Widths, f64),
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(table) = self.files_board_table() else {
            return Vec::new();
        };
        let meter = self.board_meter();
        let shown = listed.get(range).unwrap_or(&[]);
        shown
            .iter()
            .filter_map(|row| {
                if let TableRow::Awaited { .. } = row {
                    return Some(board_table_awaited().into_any_element());
                }
                let look = RowLook::of(row, table)?;
                let TableRow::App { opened, .. } = row else {
                    let drawn = board_table_row(&look, None, (meter, biggest), widths);
                    return Some(drawn.into_any_element());
                };
                let drawn =
                    |chevron| board_table_row(&look, Some(chevron), (meter, biggest), widths);
                Some(self.board_table_app((look.owner, *opened), drawn, cx))
            })
            .collect()
    }

    /// The row of `app`, `drawn` around what opens it into its programs. The rest of it singles the
    /// App out.
    fn board_table_app(
        &self,
        (app, opened): (&BoardApp, bool),
        drawn: impl FnOnce(gpui::Stateful<Div>) -> gpui::Stateful<Div>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let editing = self.edit().is_some();
        let singled = self.board_singled() == Some(&app.key);
        let key = app.key.clone();
        drawn(board_table_chevron(app, opened, cx).tab_stop(!editing))
            .role(gpui::Role::Button)
            .aria_selected(singled)
            .aria_label(format!("Only {} in color", app.name))
            .focusable()
            .tab_stop(!editing)
            .focus(charts::focus_ring)
            .when(singled, |row| row.bg(rgb(ink::SELECTED)))
            .when(!singled, |row| {
                row.hover(|style| style.bg(rgb(ink::RAISED)))
            })
            .on_click(cx.listener(move |page, _, _, cx| page.board_single_out(&key, cx)))
            .into_any_element()
    }

    /// Opens the App of key `app` into its programs, or closes it. The one opened first closes
    /// where one more would be too many.
    pub(crate) fn board_open_app(&mut self, app: &AppKeyed, cx: &mut Context<Self>) {
        let opened = &mut self.board.table.listed.opened;
        if let Some(place) = opened.iter().position(|open| open == app) {
            opened.remove(place);
        } else {
            if opened.len() == OPENED_MAX {
                opened.remove(0);
            }
            opened.push(app.clone());
        }
        assert!(opened.len() <= OPENED_MAX);
        self.submit();
        cx.notify();
    }

    /// The names of the table's rows, those of an App's programs after a dash.
    #[cfg(test)]
    pub(crate) fn board_table_names(&self) -> Vec<String> {
        let Some(table) = self.files_board_table() else {
            return Vec::new();
        };
        let listed = self.board_table_listed();
        let names = listed.iter().map(|row| {
            let name = row.owner(table).map_or("Loading", |owner| &owner.name);
            match row {
                TableRow::App { .. } | TableRow::Program(_) => name.to_owned(),
                TableRow::Part { .. } | TableRow::Rest { .. } | TableRow::Awaited { .. } => {
                    format!("- {name}")
                }
            }
        });
        names.collect()
    }

    #[cfg(feature = "automation")]
    pub(crate) fn board_table_report(&self) -> Value {
        let sort = self.board.sort;
        let table = self.files_board_table();
        let rows: Vec<Value> = table.map_or_else(Vec::new, |table| {
            let listed = self.board_table_listed();
            let rows = listed.iter().map(|row| table_row_report(row, table));
            rows.collect()
        });
        json!({
            "lists": self.board_table_title(),
            "find": self.board.table.find_text,
            "note": self.board_table_note(),
            "notice": self.board_table_notice(),
            "sorted_by": sort.column.title(),
            "ascending": sort.ascending(),
            "rows": rows,
        })
    }
}

/// Whether a module's list has rows under its last one in view.
pub(crate) fn rows_go_on(scroll: &gpui::UniformListScrollHandle) -> bool {
    let handle = scroll.0.borrow().base_handle.clone();
    handle.offset().y > -handle.max_offset().y
}

/// Keeps the wheel from moving the page while a module's list still has rows to scroll to.
pub(crate) fn rows_keep_wheel(
    scroll: &gpui::UniformListScrollHandle,
    event: &ScrollWheelEvent,
    window: &gpui::Window,
    cx: &mut gpui::App,
) {
    let handle = scroll.0.borrow().base_handle.clone();
    let distance = event.delta.pixel_delta(window.line_height()).y;
    let after = handle.offset().y;
    let before = after - distance;
    let end = -handle.max_offset().y;
    let moved = if distance > px(0.0) {
        before < px(0.0)
    } else {
        before > end
    };
    if moved {
        cx.stop_propagation();
    }
}

/// Fades the last row in view, so a row the module cuts reads as one more to scroll to.
pub(crate) fn rows_fade() -> Div {
    let module: gpui::Hsla = rgb(ink::MODULE).into();
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(FADE_HEIGHT))
        // A module does not clip what it holds to its round corners.
        .rounded_b(px(MODULE_RADIUS))
        .bg(gpui::linear_gradient(
            180.0,
            gpui::linear_color_stop(module.opacity(0.0), 0.0),
            gpui::linear_color_stop(module, 1.0),
        ))
}

#[cfg(feature = "automation")]
impl BoardApp {
    /// The App's key as the pages name it.
    pub(crate) fn page_key(&self) -> crate::live_request::AppKey {
        crate::live_dashboard::page_app_key(self.key.0, &self.key.1)
    }
}

fn biggest(table: &BoardTable, column: Column) -> f64 {
    let owners = table.programs.as_ref().unwrap_or(&table.apps).iter();
    owners
        .filter_map(|owner| column.value(owner))
        .fold(0.0, f64::max)
}

#[cfg(feature = "automation")]
fn table_row_report(row: &TableRow, table: &BoardTable) -> Value {
    let app = row.app(table).map(BoardApp::page_key);
    let mut said = json!({ "app": app.map(|key| crate::control::page::app_key_word(&key)) });
    match row {
        TableRow::App { opened, .. } => said["opened"] = json!(opened),
        TableRow::Part { .. } | TableRow::Rest { .. } => said["part"] = json!(true),
        TableRow::Awaited { .. } => said["awaited"] = json!(true),
        TableRow::Program(_) => {}
    }
    let Some(owner) = row.owner(table) else {
        return said;
    };
    said["name"] = json!(owner.name);
    said["color"] = json!(owner.color);
    for column in COLUMNS_MEASURED {
        said[column.title()] = json!(column.reading(owner));
    }
    said
}

/// How a row of an App or a program looks beside its readings.
struct RowLook<'a> {
    owner: &'a BoardApp,
    color: u32,
    /// Whether it stands under its App.
    part: bool,
}

impl<'a> RowLook<'a> {
    /// The look of `row`, none for one whose owner the `table` no longer holds.
    fn of(row: &'a TableRow, table: &'a BoardTable) -> Option<Self> {
        let owner = row.owner(table)?;
        let color = |owner: &BoardApp| owner.color.map_or(ink::OTHER_APPS, charts::color);
        let part = matches!(row, TableRow::Part { .. } | TableRow::Rest { .. });
        Some(Self {
            owner,
            color: if part {
                // The darker half of the tints Where it went gives an App's programs.
                tint(color(row.app(table)?), 1, 2)
            } else {
                color(owner)
            },
            part,
        })
    }
}

/// The row under an App whose programs are still being read.
fn board_table_awaited() -> Div {
    div()
        .w_full()
        .h(px(ROW_HEIGHT))
        .pl(px(ROW_PADDING + 2.0 * CHEVRON))
        .flex()
        .items_center()
        .text_color(rgb(ink::LABEL))
        .child("Loading")
}

/// What opens the App `app` into its programs, before its name.
fn board_table_chevron(
    app: &BoardApp,
    opened: bool,
    cx: &Context<LiveDashboard>,
) -> gpui::Stateful<Div> {
    let selector = format!("board-open:{}", app.name);
    let key = app.key.clone();
    div()
        .id("board-open")
        .debug_selector(move || selector)
        .role(gpui::Role::Button)
        .aria_expanded(opened)
        .aria_label(format!("Programs of {}", app.name))
        .rounded(px(4.0))
        .focusable()
        .focus(charts::focus_ring)
        .text_color(rgb(ink::LABEL))
        .hover(|style| style.text_color(rgb(ink::TEXT)))
        // The press is not one on the row, which singles the App out.
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |page, _, _, cx| page.board_open_app(&key, cx)))
        .child(icon(if opened { Icon::Chevron } else { Icon::Later }))
}

fn board_table_row(
    look: &RowLook<'_>,
    chevron: Option<gpui::Stateful<Div>>,
    (meter, biggest): (Column, f64),
    widths: Widths,
) -> gpui::Stateful<Div> {
    let RowLook { owner, color, .. } = *look;
    let share = match meter.value(owner) {
        Some(value) if biggest > 0.0 => (value / biggest).to_f32().unwrap_or(0.0).min(1.0),
        _ => 0.0,
    };
    let kind = if look.part { "board-part" } else { "board-app" };
    let selector = format!("{kind}:{}", owner.name);
    let name_ink = if look.part { ink::VALUE } else { ink::TEXT };

    div()
        .id(gpui::SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_PADDING))
        .flex()
        .items_center()
        .child(
            div()
                .flex_shrink_0()
                .w(px(if look.part { 2.0 * CHEVRON } else { CHEVRON }))
                // The chevron stands closer to the edge than a name would.
                .ml(px(-CHEVRON / 4.0))
                .mr(px(CHEVRON / 4.0))
                .children(chevron),
        )
        .child(
            div()
                .flex_shrink_0()
                .size(px(SWATCH))
                .rounded(px(2.0))
                .bg(rgb(color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(NAME_GAP))
                .truncate()
                .text_color(rgb(name_ink))
                .child(owner.name.clone()),
        )
        .child(
            div().flex_shrink_0().w(px(widths.meter)).child(
                div()
                    .h(px(METER_HEIGHT))
                    .w(gpui::relative(share))
                    .bg(rgb(color)),
            ),
        )
        .children(
            widths
                .columns()
                .map(|column| board_table_row_reading(column, owner, widths)),
        )
}

fn board_table_row_reading(column: Column, owner: &BoardApp, widths: Widths) -> Div {
    let reading = column.reading(owner);
    let faint = matches!(reading.as_str(), "0" | "–") || reading.starts_with('<');
    div()
        .flex_shrink_0()
        .w(widths.column(column))
        .text_right()
        .whitespace_nowrap()
        .text_color(rgb(if faint { ink::LABEL } else { ink::VALUE }))
        .child(reading)
}

#[cfg(test)]
#[path = "live_board_table_tests.rs"]
mod tests;
