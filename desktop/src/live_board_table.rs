//! The board's table of Apps, each with the color the charts give it.
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, Pixels, ScrollWheelEvent, div, point,
    prelude::*, px, rgb, size, uniform_list,
};
use num_traits::ToPrimitive;
#[cfg(feature = "automation")]
use serde_json::{Value, json};

use crate::charts;
use crate::live_board::{COLUMNS_MEASURED, Column, Sort, ink};
use crate::live_chart_view::board_view::{board_notice, module_heading};
use crate::live_chart_view::edit_view::REMOVE_ROOM;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::{DASHBOARDS, Left, Shipped};
use crate::live_graphs::{Dashboard, shipped};
use crate::live_presentation::clock;
use crate::live_projection::{BoardApp, BoardTable};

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
    /// The part of the Mac the Simple page shows.
    pub(crate) part: crate::live_simple::Part,
    /// The part whose use the dashboard shown splits, where it has that module.
    pub(crate) flow: crate::live_simple::Part,
    /// How far the board is scrolled, as the frame being drawn began.
    pub(crate) scrolled: Pixels,
    /// How tall the part of the board in view is, as the frame before drew it.
    pub(crate) view: Pixels,
    table: gpui::UniformListScrollHandle,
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
            part: crate::live_simple::Part::default(),
            flow: crate::live_simple::Part::default(),
            scrolled: Pixels::default(),
            view: Pixels::default(),
            table: gpui::UniformListScrollHandle::default(),
            tabs: gpui::ScrollHandle::new(),
            strip: crate::live_dashboard::StripState::default(),
        }
    }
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
        table - px(2.0 * ROW_PADDING + SWATCH + 2.0 * NAME_GAP + self.meter) - taken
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
        let order =
            Rc::new(table.map_or_else(Vec::new, |table| self.board.sort.order(&table.apps)));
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
            order.len(),
            cx.processor(move |page, range: Range<usize>, _, cx| {
                page.board_table_rows((&order, range), (widths, biggest), cx)
            }),
        )
        .track_scroll(&self.board.table)
        .size_full();

        div()
            .size_full()
            .child(
                module_heading("Apps")
                    .when(editing, |heading| heading.right(px(REMOVE_ROOM)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(ink::VALUE))
                            .child(self.board_table_note()),
                    ),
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
            .children(self.board_table_goes_on().then(board_table_fade))
            .children(notice)
            .into_any_element()
    }

    /// Whether the table has rows under its last one in view.
    fn board_table_goes_on(&self) -> bool {
        let handle = self.board.table.0.borrow().base_handle.clone();
        handle.offset().y > -handle.max_offset().y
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
        if !table.apps.is_empty() {
            return None;
        }
        Some(table.second.map_or_else(
            || "No readings in this range".into(),
            |second| format!("No readings at {}", clock(second, true)),
        ))
    }

    /// Keeps the wheel from moving the page while the table still has rows to scroll to.
    fn board_table_scrolled(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self.board.table.0.borrow().base_handle.clone();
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
        (order, range): (&[usize], Range<usize>),
        (widths, biggest): (Widths, f64),
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(table) = self.files_board_table() else {
            return Vec::new();
        };
        let meter = self.board_meter();
        let shown = order.get(range).unwrap_or(&[]);
        let editing = self.edit().is_some();
        shown
            .iter()
            .filter_map(|&index| table.apps.get(index))
            .map(|app| {
                let row = board_table_row(app, (meter, biggest), widths, cx);
                row.tab_stop(!editing).into_any_element()
            })
            .collect()
    }

    /// Shows `app` on the page of Apps, over the same range and at the same held second.
    pub(crate) fn board_open_app(&mut self, app: &BoardApp, cx: &mut Context<Self>) {
        self.request.app = Some(app.page_key());
        self.request.executable = None;
        self.picker = None;
        self.navigate(crate::live_projection::APP_LIST_ROUTE, cx);
    }

    #[cfg(feature = "automation")]
    pub(crate) fn board_table_report(&self) -> Value {
        let sort = self.board.sort;
        let apps = self
            .files_board_table()
            .map_or(&[][..], |table| &table.apps);
        let rows: Vec<Value> = sort
            .order(apps)
            .into_iter()
            .map(|index| {
                let app = &apps[index];
                let mut row = json!({
                    "app": crate::control::page::app_key_word(&app.page_key()),
                    "name": app.name,
                    "color": app.color,
                });
                for column in COLUMNS_MEASURED {
                    row[column.title()] = json!(column.reading(app));
                }
                row
            })
            .collect();
        json!({
            "note": self.board_table_note(),
            "notice": self.board_table_notice(),
            "sorted_by": sort.column.title(),
            "ascending": sort.ascending(),
            "rows": rows,
        })
    }
}

/// Fades the last row in view, so a row the module cuts reads as one more to scroll to.
fn board_table_fade() -> Div {
    let module: gpui::Hsla = rgb(ink::MODULE).into();
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(FADE_HEIGHT))
        .bg(gpui::linear_gradient(
            180.0,
            gpui::linear_color_stop(module.opacity(0.0), 0.0),
            gpui::linear_color_stop(module, 1.0),
        ))
}

impl BoardApp {
    /// The App's key as the pages name it.
    pub(crate) fn page_key(&self) -> crate::live_request::AppKey {
        crate::live_dashboard::page_app_key(self.key.0, &self.key.1)
    }
}

fn biggest(table: &BoardTable, column: Column) -> f64 {
    table
        .apps
        .iter()
        .filter_map(|app| column.value(app))
        .fold(0.0, f64::max)
}

fn board_table_row(
    app: &BoardApp,
    (meter, biggest): (Column, f64),
    widths: Widths,
    cx: &mut Context<LiveDashboard>,
) -> gpui::Stateful<Div> {
    let color = app.color.map_or(ink::OTHER_APPS, charts::color);
    let share = match meter.value(app) {
        Some(value) if biggest > 0.0 => (value / biggest).to_f32().unwrap_or(0.0),
        _ => 0.0,
    };
    let measured = widths.columns().map(|column| {
        let reading = column.reading(app);
        let faint = matches!(reading.as_str(), "0" | "–") || reading.starts_with('<');
        div()
            .flex_shrink_0()
            .w(widths.column(column))
            .text_right()
            .whitespace_nowrap()
            .text_color(rgb(if faint { ink::LABEL } else { ink::VALUE }))
            .child(reading)
    });
    let opened = app.clone();
    let name = app.name.clone();

    div()
        .id(gpui::SharedString::from(format!("board-app-{name}")))
        .debug_selector({
            let name = name.clone();
            move || format!("board-app:{name}")
        })
        .role(gpui::Role::Button)
        .aria_label(format!("Open {name}"))
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_PADDING))
        .flex()
        .items_center()
        .focusable()
        .focus(charts::focus_ring)
        .hover(|style| style.bg(rgb(ink::RAISED)))
        .on_click(cx.listener(move |page, _, _, cx| page.board_open_app(&opened, cx)))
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
                .child(name),
        )
        .child(
            div().flex_shrink_0().w(px(widths.meter)).child(
                div()
                    .h(px(METER_HEIGHT))
                    .w(gpui::relative(share))
                    .bg(rgb(color)),
            ),
        )
        .children(measured)
}

#[cfg(test)]
#[path = "live_board_table_tests.rs"]
mod tests;
