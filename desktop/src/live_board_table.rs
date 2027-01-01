//! The board's table of Apps, each with the color the charts give it, of programs and of processes.
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, Bounds, Context, Div, Entity, Focusable, IntoElement, Pixels, ScrollHandle,
    ScrollWheelEvent, Window, canvas, div, point, prelude::*, px, rgb, size, uniform_list,
};
use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;
#[cfg(feature = "automation")]
use serde_json::{Value, json};

use crate::charts;
use crate::live_board::{
    COLUMNS_MEASURED_MAX, Column, MODULE_PADDING, MODULE_RADIUS, Module, Sort, ink, text_width,
};
use crate::live_board_bar::{board_span_text, clock_on_day};
use crate::live_board_format::reads_little;
use crate::live_chart_view::board_view::{
    BOARD_TEXT_SIZE, HEADING_GAP, TITLE_SIZE, board_notice, heading_row, module_heading,
    seconds_text,
};
use crate::live_chart_view::edit_view::REMOVE_ROOM;
use crate::live_controls::{Ground, Lit, NameCut};
#[cfg(feature = "automation")]
use crate::live_dashboard::Wanted;
use crate::live_dashboard::{LOADING, LiveDashboard};
use crate::live_dashboards::{DASHBOARDS, Left, Shipped};
use crate::live_graphs::{Dashboard, shipped};
use crate::live_icons::{Icon, icon};
use crate::live_let_go::{PROCESSES_LET_GO, processes_kept_since};
use crate::live_projection::{
    AppKeyed, BoardApp, BoardTable, Opened, TableList, TableListed, owner_name,
};
use crate::live_purpose::view::Explained;
use crate::live_simple::flow::tint;
use crate::native_input::{Field, TextInput};

#[path = "live_board_table_rows.rs"]
mod rows;
#[path = "live_board_table_still.rs"]
mod still;

use rows::{Shows, TableRow, table_rows};
use still::{Ordered, Still};

const HEADINGS_TOP: f32 = 34.0;
const ROW_HEIGHT: f32 = 24.0;
const ROW_PADDING: f32 = 12.0;
/// How far a heading reaches past its text, so that the focus ring doesn't cut into it.
const HEADING_OUTSET: f32 = 4.0;
const METER_HEIGHT: f32 = 5.0;
/// Between the longest bar and the widest reading beside it, which fills its column.
const METER_GAP: f32 = 6.0;
const SWATCH: f32 = 8.0;
/// Between a name and what stands beside it.
const NAME_GAP: f32 = 8.0;
/// The narrowest an App's name stands while a reading can be left out to give it room.
const NAME_WIDTH_MIN: f32 = 96.0;
/// The narrowest an App's name stands beside a bar, which only says again what the reading does.
const NAME_WIDTH_BESIDE_METER_MIN: f32 = 128.0;
const FADE_HEIGHT: f32 = 36.0;
/// What a chevron before a name takes, which every row leaves room for.
const CHEVRON: f32 = 16.0;
/// The room each side of the words of a button in the heading.
const BUTTON_PADDING: f32 = 6.0;
/// Between the lists of the heading.
const LISTS_GAP: f32 = 2.0;
/// The most rows opened, since a read of the charts takes what ran under each.
const OPENED_MAX: usize = 6;

/// The field that keeps only the rows whose name holds its text.
const FIND_FIELD: Field = Field {
    id: "board-find",
    accessibility_id: "flightdeck.board-find",
    label: "Find an app, a program or a process",
    placeholder: "Part of a name",
    hint: "Find",
    width: 84.0,
    height: 22.0,
    background: ink::RAISED,
};
/// The lists the table can show, in the order the heading has them.
const LISTS: [TableList; 3] = [TableList::Apps, TableList::Programs, TableList::Processes];
/// What the readings are over a range rather than at a second.
const AVERAGES: &str = "averages";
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
    /// What each point of every graph says of its seconds.
    pub(crate) condense: crate::charts::condense::Condense,
    /// The part of the Mac the Simple page shows.
    pub(crate) part: crate::live_simple::Part,
    /// Whether the user picked it.
    pub(crate) part_picked: bool,
    /// The part whose use the dashboard shown splits, where it has that module.
    pub(crate) flow: crate::live_simple::Part,
    /// Whose work each band of that split is, on every page that has it.
    pub(crate) flow_by: crate::live_simple::flow::FlowBy,
    /// How far the board is scrolled, as the frame being drawn began.
    pub(crate) scrolled: Pixels,
    /// How tall the part of the board in view is, as the frame before drew it.
    pub(crate) view: Pixels,
    pub(crate) table: TableState,
    /// Where What happened is scrolled to.
    pub(crate) happened: gpui::UniformListScrollHandle,
    pub(crate) repeats: crate::live_dashboard::RepeatsState,
    pub(crate) started: crate::live_dashboard::StartedState,
    /// Where the facts of the Mac are.
    pub(crate) this_mac: gpui::UniformListScrollHandle,
    pub(crate) sensors: gpui::UniformListScrollHandle,
    /// Where the tabs of the pages are scrolled to in a window too narrow for them all.
    pub(crate) tabs: gpui::ScrollHandle,
    /// How wide the tabs stood in the last frame.
    pub(crate) tabs_room: Rc<std::cell::Cell<Pixels>>,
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
            condense: crate::charts::condense::Condense::default(),
            part: crate::live_simple::Part::default(),
            part_picked: false,
            flow: crate::live_simple::Part::default(),
            flow_by: crate::live_simple::flow::FlowBy::default(),
            scrolled: Pixels::default(),
            view: Pixels::default(),
            table: TableState::default(),
            happened: gpui::UniformListScrollHandle::default(),
            repeats: crate::live_dashboard::RepeatsState::default(),
            started: crate::live_dashboard::StartedState::default(),
            this_mac: gpui::UniformListScrollHandle::default(),
            sensors: gpui::UniformListScrollHandle::default(),
            tabs: gpui::ScrollHandle::new(),
            tabs_room: Rc::default(),
            strip: crate::live_dashboard::StripState::default(),
        }
    }
}

/// What the user chose of the table, on whichever dashboard it stands.
#[derive(Default)]
pub(crate) struct TableState {
    listed: TableListed,
    /// The field that finds a row, none until the window has one.
    pub(crate) find: Option<Entity<TextInput>>,
    find_text: String,
    scroll: gpui::UniformListScrollHandle,
    pub(crate) still: Still,
}

/// How wide the parts of a table's row are, and the readings it has room for.
#[derive(Clone, Copy)]
struct Widths {
    /// The room of what opens a row, none in a list whose rows hold nothing.
    chevron: f32,
    /// The room of what says the row's color in the charts, none in a list of what they don't draw.
    swatch: f32,
    meter: f32,
    extra: f32,
    measured: [Column; COLUMNS_MEASURED_MAX],
    /// Whether each of `measured` is shown.
    shown: [bool; COLUMNS_MEASURED_MAX],
}

impl Widths {
    /// Leaves out the last readings of a table `table` wide that shows `list` where the names would
    /// stand narrower than they can be read, but never the one the rows are `sorted` by, and then
    /// the bars where the names would still be cut short beside them.
    fn of(table: Pixels, list: TableList, sorted: Column) -> Self {
        let (meter, extra) = if table >= px(WIDE) {
            (92.0, WIDE_COLUMN_EXTRA)
        } else {
            (48.0, 0.0)
        };
        let mut widths = Self {
            chevron: if list == TableList::Processes {
                0.0
            } else {
                CHEVRON
            },
            swatch: if list == TableList::Apps { SWATCH } else { 0.0 },
            meter,
            extra,
            measured: Column::measured(list),
            shown: [true; COLUMNS_MEASURED_MAX],
        };
        for (index, column) in widths.measured.into_iter().enumerate().rev() {
            if widths.name(table) >= px(NAME_WIDTH_MIN) {
                break;
            }
            widths.shown[index] = column == sorted;
        }
        if widths.name(table) < px(NAME_WIDTH_BESIDE_METER_MIN) {
            widths.meter = 0.0;
        }
        widths
    }

    /// The room the readings of a table `table` wide leave a name.
    fn name(self, table: Pixels) -> Pixels {
        let readings = self.columns().map(|column| self.column(column));
        let taken = readings.fold(px(0.0), |taken, width| taken + width);
        table - px(2.0 * ROW_PADDING + self.name_left() + NAME_GAP + self.meter) - taken
    }

    /// How far into a row its name stands, where nothing opened holds it.
    const fn name_left(self) -> f32 {
        let before = self.chevron + self.swatch;
        // With nothing before them the names stand under the names of the lists.
        if before > 0.0 { before + NAME_GAP } else { 0.0 }
    }

    fn columns(self) -> impl Iterator<Item = Column> {
        let columns = self.measured.into_iter().zip(self.shown);
        columns.filter_map(|(column, shown)| shown.then_some(column))
    }

    fn column(self, column: Column) -> Pixels {
        let width = match column {
            Column::Name => unreachable!("the name takes the room the readings leave"),
            Column::Processor => 44.0,
            Column::Memory | Column::Disk => 60.0,
            Column::Power => 64.0,
            Column::Network | Column::Processes | Column::Pid => 66.0,
        };
        px(width + self.extra)
    }
}

impl LiveDashboard {
    pub(crate) fn board_table(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let table = self.files_board_table();
        let list = self.board_table_shows();
        let widths = Widths::of(width, list, self.board_table_sort().column);
        let listed = Rc::new(self.board_table_listed());
        let owners = table.and_then(|table| table.owners(list));
        let biggest = owners.map_or(0.0, |owners| biggest(owners, self.board_meter()));
        let notice = self.board_table_notice().map(|text| {
            let area = Bounds::new(
                point(px(0.0), px(HEADINGS_TOP + ROW_HEIGHT)),
                size(width, px(4.0 * ROW_HEIGHT)),
            );
            board_notice(&text, area)
        });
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
            .child(self.board_table_heading(f32::from(width), cx))
            .child(self.board_table_headings(widths, cx))
            .child(
                div()
                    .absolute()
                    .top(px(HEADINGS_TOP + ROW_HEIGHT))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .id("board-apps-list")
                    .on_scroll_wheel(cx.listener(Self::board_table_scrolled))
                    .on_mouse_move(cx.listener(|page, _: &gpui::MouseMoveEvent, _, _| {
                        page.board_table_pointed();
                    }))
                    .on_hover(cx.listener(|page, hovered: &bool, _, cx| {
                        if !hovered {
                            page.board.table.still.pointer_left();
                            cx.notify();
                        }
                    }))
                    .child(rows),
            )
            .child(rows_fade(rows_scroll(&self.board.table.scroll)))
            .children(notice)
            .into_any_element()
    }

    fn board_table_title(&self) -> &'static str {
        list_title(self.board.table.listed.list)
    }

    /// The lists the table can show, whose names are its title, what its readings are of and the
    /// field that finds a row, in a table `width` wide.
    fn board_table_heading(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let note = |room: f32| {
            let note = note_fits(self.board_table_note(), room).unwrap_or_default();
            div().text_color(rgb(ink::LABEL)).child(note)
        };
        if self.edit().is_some() {
            let title = self.board_table_title();
            let taken = MODULE_PADDING + text_width(title, TITLE_SIZE) + HEADING_GAP;
            return module_heading(title)
                .right(px(REMOVE_ROOM))
                .child(note(width - REMOVE_ROOM - taken));
        }
        let lists = LISTS.map(|list| {
            text_width(list_title(list), TITLE_SIZE) + 2.0 * BUTTON_PADDING + LISTS_GAP
        });
        let find = self
            .board
            .table
            .find
            .as_ref()
            .map_or(0.0, |_| FIND_FIELD.width);
        let taken = lists.iter().sum::<f32>() - BUTTON_PADDING + find;
        let room = width - 2.0 * (MODULE_PADDING + HEADING_GAP) - taken;

        heading_row()
            .child(self.board_table_lists(cx))
            // Beside the lists it would read as one more of them.
            .child(note(room).ml_auto())
            .children(self.board.table.find.clone())
    }

    fn board_table_lists(&self, cx: &Context<Self>) -> Div {
        let list = self.board.table.listed.list;
        let choice = LISTS.map(|wanted| {
            let name = list_title(wanted);
            let picked = list == wanted;
            div()
                .id(name)
                .debug_selector(move || format!("board-lists:{name}"))
                .role(gpui::Role::Tab)
                .aria_label(name)
                .aria_selected(picked)
                .px(px(BUTTON_PADDING))
                .rounded(px(5.0))
                .focusable()
                .tab_stop(true)
                .focus_visible(charts::focus_ring)
                .text_color(rgb(ink::LABEL))
                .map(|tab| {
                    if picked {
                        tab.bg(rgb(ink::SELECTED)).text_color(rgb(ink::TEXT))
                    } else {
                        tab.lit_words(Ground::Module)
                    }
                })
                .child(name)
                .on_click(cx.listener(move |page, _, _, cx| page.board_list(wanted, cx)))
        });
        div()
            .flex_shrink_0()
            .flex()
            .gap(px(LISTS_GAP))
            // The first name starts where the title of every other module does.
            .ml(px(-BUTTON_PADDING))
            .text_size(px(TITLE_SIZE))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .children(choice)
    }

    /// Has the table list the Apps, every program or every process.
    pub(crate) fn board_list(&mut self, list: TableList, cx: &mut Context<Self>) {
        self.board.table.listed.list = list;
        self.board.table.scroll = gpui::UniformListScrollHandle::default();
        self.submit();
        cx.notify();
    }

    pub(crate) fn board_lists(&self) -> TableList {
        self.board.table.listed.list
    }

    /// The list whose rows the table shows. Those of the one before stay under the one just picked
    /// until its own are read, or until that takes long enough to say so.
    pub(crate) fn board_table_shows(&self) -> TableList {
        let picked = self.board_lists();
        // Every read brings the Apps.
        if picked == TableList::Apps || self.board_waits_long() {
            return picked;
        }
        self.files_board_list().unwrap_or(picked)
    }

    /// How the rows are sorted, which is by the first reading where the page was left sorted by one
    /// that the list shown has not.
    fn board_table_sort(&self) -> Sort {
        let sort = self.board.sort;
        if self.board_table_sorts_by(sort.column) {
            sort
        } else {
            Sort::default()
        }
    }

    pub(crate) fn board_table_sorts_by(&self, column: Column) -> bool {
        let measured = Column::measured(self.board_table_shows());
        column == Column::Name || measured.contains(&column)
    }

    /// Whether the page shows the table.
    pub(crate) fn board_table_stands(&self) -> bool {
        let mut modules = self.board.dashboard.modules.iter();
        self.board_shown()
            && !self.simple_shown()
            && modules.any(|(module, _)| *module == Module::Apps)
    }

    /// What the table on the page lists beside its Apps, for a read to take, nothing where the page
    /// has no table, and what Where it went tells of who started it.
    pub(crate) fn table_listed(&self) -> TableListed {
        let listed = if self.board_table_stands() {
            self.board.table.listed.clone()
        } else {
            TableListed::default()
        };
        TableListed {
            starters: self.flow_starters_asked(),
            ..listed
        }
    }

    fn board_table_listed(&self) -> Vec<TableRow> {
        let Some(table) = self.files_board_table() else {
            return Vec::new();
        };
        let state = &self.board.table;
        let listed = TableListed {
            list: self.board_table_shows(),
            opened: state.listed.opened.clone(),
            starters: None,
        };
        let order = (self.board_table_sort(), &state.still);
        let mut rows = table_rows(table, order, &state.find_text, &listed);
        if !self.board_waits_long() {
            rows.retain(|row| row.shows != Shows::Awaited);
        }
        rows
    }

    /// Settles where each row stands: where it stood while the pointer is among them, whatever it
    /// reads by now, but for another range or second. A pointer that comes from a graph finds those
    /// of the second it left, which make way for those of the range.
    pub(crate) fn board_table_keep(&mut self) {
        if !self.board_table_stands() {
            return;
        }
        let ordered = Ordered {
            list: self.board_table_shows(),
            sort: self.board_table_sort(),
            range: self.displayed_range(),
            second: self.files_board_table().and_then(|table| table.second),
        };
        let mut still = std::mem::take(&mut self.board.table.still);
        still.settle(Instant::now(), ordered);
        if let Some(table) = self.files_board_table() {
            let opened = table.opened.values().map(Vec::as_slice);
            let mut rows = Vec::new();
            for owners in table.owners(ordered.list).into_iter().chain(opened) {
                let order = still.order(ordered.sort, owners);
                rows.extend(order.into_iter().map(|index| &owners[index].key));
            }
            still.keep(rows);
        }
        self.board.table.still = still;
    }

    /// Gives the table its field that finds a row.
    pub(crate) fn board_find_begin(&mut self, cx: &mut Context<Self>) {
        let find = cx.new(|cx| TextInput::new(FIND_FIELD, cx));
        cx.observe(&find, |page, find, cx| page.board_find_changed(&find, cx))
            .detach();
        self.board.table.find = Some(find);
    }

    /// Gives the keyboard to the field that finds a row, with its text selected so that typing
    /// starts a new one, where the page has the table.
    pub(crate) fn board_find_focus(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let find = self.board.table.find.as_ref();
        let Some(find) = find.filter(|_| self.board_table_stands() && self.edit().is_none()) else {
            return false;
        };
        find.update(cx, |find, cx| find.select_all(window, cx));
        true
    }

    /// Empties the field that finds a row where it has the keyboard, or gives the keyboard back to
    /// the page where it is empty.
    pub(crate) fn board_find_escape(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let focused = self.board_find_focused(window, cx);
        let Some(find) = self.board.table.find.as_ref().filter(|_| focused) else {
            return false;
        };
        if find.read(cx).text.content.is_empty() {
            window.blur(cx);
        } else {
            find.update(cx, |find, cx| find.replace("", window, cx));
        }
        true
    }

    /// Whether what the user types goes to the field that finds a row.
    pub(crate) fn board_find_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        let find = self.board.table.find.as_ref();
        find.is_some_and(|find| find.focus_handle(cx).is_focused(window))
    }

    /// Follows the text of the field that finds a row.
    fn board_find_changed(&mut self, find: &Entity<TextInput>, cx: &mut Context<Self>) {
        let text = &find.read(cx).text.content;
        if *text != self.board.table.find_text {
            self.board.table.find_text.clone_from(text);
            cx.notify();
        }
    }

    /// The column the meters show, which is the processor's while the rows are sorted by what no
    /// meter can show.
    fn board_meter(&self) -> Column {
        match self.board_table_sort().column {
            Column::Name | Column::Pid => Column::Processor,
            column => column,
        }
    }

    /// What the readings of the table are of.
    pub(crate) fn board_table_note(&self) -> String {
        if self.board_waits_long() && self.files_board_processes_awaited() {
            return LOADING.to_lowercase();
        }
        let table = self.files_board_table();
        if let Some((table, span)) = table.and_then(|table| Some((table, table.span.as_ref()?))) {
            let when = board_span_text(span);
            // A held second has those of the seconds the recording keeps together with it, and a
            // range those of the part of it that has rows, which may be of any length.
            return if table.second.is_some() {
                let kept = seconds_text(span.end - span.start);
                format!("{kept} {AVERAGES}, {when}")
            } else {
                format!("{AVERAGES}, {when}")
            };
        }

        // A second held stands there even where the recording keeps no row of it.
        let named = || self.shown_second().filter(|_| self.board_second_named());
        match table.map_or_else(named, |table| table.second) {
            Some(second) => format!("at {}", clock_on_day(second)),
            // The bar over it gives the range.
            None => format!("range {AVERAGES}"),
        }
    }

    /// Why the table has no row, none where it has some.
    pub(crate) fn board_table_notice(&self) -> Option<String> {
        if let Some(unlisted) = self.files_board_processes_unlisted() {
            return Some(unlisted.words().into());
        }
        let state = &self.board.table;
        let listed = self.files_board_table().and_then(|table| {
            let owners = table.owners(self.board_table_shows())?;
            Some((table, owners))
        });
        let Some((table, owners)) = listed else {
            return self.board_waits_long().then(|| LOADING.into());
        };
        if !owners.is_empty() {
            let found = state.find_text.is_empty() || !self.board_table_listed().is_empty();
            return (!found).then(|| format!("Nothing here is named “{}”", state.find_text));
        }
        Some(table.second.map_or_else(
            || "No readings in this range".into(),
            |second| format!("No readings at {}", clock_on_day(second)),
        ))
    }

    fn board_table_scrolled(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.board_table_pointed();
        rows_keep_wheel(&self.board.table.scroll, event, window, cx);
    }

    /// Keeps the rows where they are, since the pointer is in use among them.
    fn board_table_pointed(&mut self) {
        self.board.table.still.pointer_moved(Instant::now());
        self.board_table_keep();
    }

    fn board_table_headings(&self, widths: Widths, cx: &mut Context<Self>) -> Div {
        let editing = self.edit().is_some();
        let heading = |column: Column, cx: &mut Context<Self>| {
            let sort = self.board_table_sort();
            let sorted = sort.column == column;
            let arrow = if sort.ascending() { "↑" } else { "↓" };
            div()
                // The table has a tab called Processes too.
                .id(format!("board-sort-{}", column.title()))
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
                .focus_visible(charts::focus_ring)
                .text_color(rgb(if sorted { ink::TEXT } else { ink::LABEL }))
                .hover(|style| style.text_color(rgb(ink::TEXT)))
                .on_click(cx.listener(move |page, _, _, cx| page.board_sort(column, cx)))
                .children(sorted.then_some(arrow))
                .child(column.title())
        };
        let name = heading(Column::Name, cx)
            .ml(px(-HEADING_OUTSET))
            .px(px(HEADING_OUTSET));
        let measured = widths.columns().map(|column| {
            heading(column, cx)
                .justify_end()
                .w(widths.column(column) + px(HEADING_OUTSET))
                .mr(px(-HEADING_OUTSET))
                .pr(px(HEADING_OUTSET))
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
            // The heading stands over the names.
            .child(div().w(px(widths.name_left())).flex_shrink_0())
            .child(div().flex_1().min_w_0().h_full().flex().child(name))
            .child(div().w(px(widths.meter)).flex_shrink_0())
            .children(measured)
    }

    pub(crate) fn board_sort(&mut self, column: Column, cx: &mut Context<Self>) {
        self.board.sort = self.board_table_sort().pressed(column);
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
        let list = self.board_table_shows();
        let shown = listed.get(range).unwrap_or(&[]);
        let singled = self.board_singled_color();
        shown
            .iter()
            .filter_map(|row| {
                match row.shows {
                    Shows::Awaited => {
                        return Some(board_table_words(row.depth, LOADING).into_any_element());
                    }
                    Shows::LetGo(first) => {
                        let words = let_go_words(first);
                        return Some(board_table_words(row.depth, words).into_any_element());
                    }
                    Shows::Search => return Some(self.board_table_search(widths, cx)),
                    Shows::App | Shows::Every(..) | Shows::Under(..) | Shows::Rest(_) => {}
                }
                let look = RowLook::of(row, (list, table))?.singled(singled);
                let id = board_table_row_id(row, table);
                let opens = row.opens(table);
                let chevron = opens
                    .as_ref()
                    .map(|opens| self.board_table_chevron(opens, look.owner, cx));
                let drawn = board_table_row(&look, chevron, (meter, biggest), widths).id(id);
                let named = (&look.owner.key, row.subject(look.owner));
                let drawn = drawn.explained_as(named, cx.weak_entity());
                Some(if row.shows == Shows::App {
                    self.board_table_single(look.owner, drawn, cx)
                } else if let Some(opens) = opens {
                    self.board_table_program(look.owner, opens, drawn, cx)
                } else if row.process(table).is_some() {
                    self.board_table_single(look.owner, drawn, cx)
                } else {
                    drawn.into_any_element()
                })
            })
            .collect()
    }

    /// What opens the row of `owner`, or closes it, before its name.
    fn board_table_chevron(
        &self,
        opens: &Opened,
        owner: &BoardApp,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let selector = format!("board-open:{}", owner.name);
        let opened = self.board.table.listed.opened.contains(opens);
        let opens = opens.clone();
        div()
            .id("board-open")
            .debug_selector(move || selector)
            .role(gpui::Role::Button)
            .aria_expanded(opened)
            .aria_label(format!("What ran in {}", owner.name))
            .rounded(px(4.0))
            .focusable()
            .tab_stop(self.edit().is_none())
            .focus_visible(charts::focus_ring)
            .text_color(rgb(ink::LABEL))
            .hover(|style| style.text_color(rgb(ink::TEXT)))
            // The press is not one on the row, which singles an App out.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |page, _, _, cx| {
                cx.stop_propagation();
                page.board_open(&opens, cx);
            }))
            .child(icon(if opened { Icon::Chevron } else { Icon::Later }))
    }

    /// The row `drawn` of `app`, an App or a process, whose press singles it out.
    fn board_table_single(
        &self,
        app: &BoardApp,
        drawn: gpui::Stateful<Div>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let singled = self.board_singled() == Some(&app.key);
        let key = app.key.clone();
        // The rows of one program's processes differ by their PIDs alone.
        let name = owner_name(key.0, &key.1);
        self.board_table_button(drawn, singled)
            .aria_selected(singled)
            .aria_label(format!("Only {name} in the graphs"))
            .on_click(cx.listener(move |page, _, _, cx| page.board_single_out(&key, cx)))
            .into_any_element()
    }

    /// The row `drawn` of a program, whose press opens it into its processes. No graph colors a
    /// program, so there is nothing to single out.
    fn board_table_program(
        &self,
        program: &BoardApp,
        opens: Opened,
        drawn: gpui::Stateful<Div>,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.board_table_button(drawn, false)
            .aria_expanded(self.board.table.listed.opened.contains(&opens))
            .aria_label(format!("Processes of {}", program.name))
            .on_click(cx.listener(move |page, _, _, cx| page.board_open(&opens, cx)))
            .into_any_element()
    }

    /// The row that leads to the search of every process the recording holds, with what the user
    /// looks for in the table already in its field.
    fn board_table_search(&self, widths: Widths, cx: &Context<Self>) -> AnyElement {
        let text = self.board.table.find_text.trim().to_owned();
        let words = search_words(&text);
        let row = div()
            .id("board-search")
            .debug_selector(|| "board-search".into())
            .aria_label(words.clone())
            .w_full()
            .h(px(ROW_HEIGHT))
            .pr(px(ROW_PADDING))
            // It stands under the names.
            .pl(px(ROW_PADDING + widths.name_left()))
            .flex()
            .items_center()
            .text_color(rgb(ink::LABEL))
            .child(div().min_w_0().truncate().child(words))
            .child(icon(Icon::Later));
        self.board_table_button(row, false)
            .on_click(cx.listener(move |page, _, window, cx| {
                page.search_processes(&text, window, cx);
            }))
            .into_any_element()
    }

    /// The row `drawn` as a button, marked where it is `selected`.
    fn board_table_button(
        &self,
        drawn: gpui::Stateful<Div>,
        selected: bool,
    ) -> gpui::Stateful<Div> {
        drawn
            .role(gpui::Role::Button)
            .focusable()
            .tab_stop(self.edit().is_none())
            .focus_visible(charts::focus_ring)
            .map(|row| {
                if selected {
                    row.bg(rgb(ink::SELECTED))
                } else {
                    row.lit(Ground::Module)
                }
            })
    }

    /// Opens a row into what ran under it, or closes it. The one opened first closes where one more
    /// would be too many.
    pub(crate) fn board_open(&mut self, row: &Opened, cx: &mut Context<Self>) {
        let opened = &mut self.board.table.listed.opened;
        if let Some(place) = opened.iter().position(|open| open == row) {
            opened_close(opened, place);
        } else {
            if opened.len() == OPENED_MAX {
                opened_close(opened, 0);
            }
            opened.push(row.clone());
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
            let name = match row.shows {
                Shows::Search => "Search".into(),
                Shows::LetGo(first) => let_go_words(first),
                _ => row.owner(table).map_or(LOADING, |owner| &owner.name).into(),
            };
            format!("{}{name}", "- ".repeat(row.depth))
        });
        names.collect()
    }

    /// What the table's row of the program with `key` opens.
    #[cfg(feature = "automation")]
    pub(crate) fn board_program(&self, key: &str) -> Option<Opened> {
        let table = self.files_board_table()?;
        let rows = self.board_table_listed();
        let mut opens = rows.iter().filter_map(|row| row.opens(table));
        opens.find(|opens| program_word(opens).as_deref() == Some(key))
    }

    /// The process with `key` that the table lists.
    #[cfg(feature = "automation")]
    pub(crate) fn board_process(&self, key: &str) -> Option<AppKeyed> {
        let table = self.files_board_table()?;
        let rows = self.board_table_listed();
        let mut owners = rows.iter().filter_map(|row| row.owner(table));
        let process = owners.find(|owner| {
            let process = Wanted::of(&owner.key);
            process.is_some_and(|process| process.word() == key)
        })?;
        Some(process.key.clone())
    }

    #[cfg(feature = "automation")]
    pub(crate) fn board_table_report(&self) -> Value {
        let sort = self.board_table_sort();
        let table = self.files_board_table();
        let rows: Vec<Value> = table.map_or_else(Vec::new, |table| {
            let listed = self.board_table_listed();
            let asked = &self.board.table.listed;
            let singled = self.board_singled_color();
            let rows = listed.iter().map(|row| {
                let mut said = table_row_report(row, table, asked);
                let owner = row.owner(table);
                if let Some((_, color)) =
                    singled.filter(|(key, _)| owner.is_some_and(|owner| owner.key == **key))
                {
                    said["color"] = json!(format!("#{color:06x}"));
                }
                said
            });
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

/// How far a module's list is scrolled.
pub(crate) fn rows_scroll(list: &gpui::UniformListScrollHandle) -> ScrollHandle {
    list.0.borrow().base_handle.clone()
}

/// Whether a list scrolled to `offset` ends below its module, where `offset_max` is how far it
/// scrolls. `Pixels` orders minus zero before zero, so an `offset` compared with minus
/// `offset_max` would find more rows in a list that fits.
fn rows_end_below(offset: Pixels, offset_max: Pixels) -> bool {
    offset + offset_max > px(0.0)
}

/// Keeps the wheel from moving the page while a module's list still has rows to scroll to.
pub(crate) fn rows_keep_wheel(
    scroll: &gpui::UniformListScrollHandle,
    event: &ScrollWheelEvent,
    window: &gpui::Window,
    cx: &mut gpui::App,
) {
    scroll_keeps_wheel(&rows_scroll(scroll), event, window, cx);
}

/// As `rows_keep_wheel`, for what `handle` scrolls.
pub(crate) fn scroll_keeps_wheel(
    handle: &ScrollHandle,
    event: &ScrollWheelEvent,
    window: &gpui::Window,
    cx: &mut gpui::App,
) {
    let distance = event.delta.pixel_delta(window.line_height()).y;
    let after = handle.offset().y;
    let before = after - distance;
    let moved = if distance > px(0.0) {
        before < px(0.0)
    } else {
        rows_end_below(before, handle.max_offset().y)
    };
    if moved {
        cx.stop_propagation();
    }
}

/// Fades the last row in view of the list `rows` scrolls while more stand under it, so a row the
/// module cuts reads as one to scroll to. Only the frame that has placed the rows can tell.
pub(crate) fn rows_fade(rows: ScrollHandle) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let goes_on = rows_end_below(rows.offset().y, rows.max_offset().y);
            let mut fade = goes_on.then(|| rows_fade_drawn().into_any_element());
            if let Some(fade) = &mut fade {
                fade.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
            }
            fade
        },
        |_, fade, window, cx| {
            if let Some(mut fade) = fade {
                fade.paint(window, cx);
            }
        },
    )
    .absolute()
    .left_0()
    .right_0()
    .bottom_0()
    .h(px(FADE_HEIGHT))
}

fn rows_fade_drawn() -> Div {
    let module: gpui::Hsla = rgb(ink::MODULE).into();
    div()
        .debug_selector(|| "rows-fade".into())
        .w_full()
        .h(px(FADE_HEIGHT))
        // A module does not clip what it holds to its round corners.
        .rounded_b(px(MODULE_RADIUS))
        .bg(gpui::linear_gradient(
            180.0,
            gpui::linear_color_stop(module.opacity(0.0), 0.0),
            gpui::linear_color_stop(module, 1.0),
        ))
}

/// What of `note` fits in `room`: all of it, else what it says before the time, which the bar over
/// the page gives too, else that it is averages, else nothing, since a note cut short says nothing.
fn note_fits(note: String, room: f32) -> Option<String> {
    let fits = |said: &str| text_width(said, BOARD_TEXT_SIZE) <= room;
    if fits(&note) {
        return Some(note);
    }
    let untimed = note
        .split(", ")
        .next()
        .filter(|_| note.contains(AVERAGES))?;
    let said = [untimed, AVERAGES].into_iter().find(|said| fits(said))?;
    Some(said.to_owned())
}

fn list_title(list: TableList) -> &'static str {
    match list {
        TableList::Apps => "Apps",
        TableList::Programs => "Programs",
        TableList::Processes => "Processes",
    }
}

/// What the row that leads to the search of every process says while the user looks for `text` in
/// the table.
fn search_words(text: &str) -> String {
    if text.is_empty() {
        "Search every process by name or PID".into()
    } else {
        format!("Look for “{text}” among every process")
    }
}

/// The biggest reading in `column` that one of `owners` has. Those kept together are no owner, so
/// their sum shortens no bar.
fn biggest(owners: &[BoardApp], column: Column) -> f64 {
    let owners = owners.iter();
    owners
        .filter(|owner| owner.key.0 != KeyKind::Ungrouped)
        .filter_map(|owner| column.value(owner))
        .fold(0.0, f64::max)
}

/// The key `page` gives the row of a program: the bytes of its name, after its App's key where it
/// stands under one. None for an App's.
#[cfg(feature = "automation")]
fn program_word(opens: &Opened) -> Option<String> {
    let Opened::Program { app, executable } = opens else {
        return None;
    };
    let executable = crate::live_request::app_key_bytes_hex(executable);
    Some(match app {
        Some(app) => format!("{}/{executable}", crate::control::page::app_key_word(app)),
        None => executable,
    })
}

#[cfg(feature = "automation")]
fn table_row_report(row: &TableRow, table: &BoardTable, asked: &TableListed) -> Value {
    let app = row.app(table);
    let opens = row.opens(table);
    let mut said = json!({
        "app": app.map(|app| crate::control::page::app_key_word(&app.key)),
        "depth": row.depth,
        "opened": opens.as_ref().map(|opens| asked.opened.contains(opens)),
        "program": opens.as_ref().and_then(program_word),
        "process": row.process(table).as_ref().map(Wanted::word),
        "awaited": row.shows == Shows::Awaited,
        "searches": row.shows == Shows::Search,
        "let_go": match row.shows {
            Shows::LetGo(first) => Some(let_go_words(first)),
            _ => None,
        },
    });
    let Some(owner) = row.owner(table) else {
        return said;
    };
    said["name"] = json!(owner.name);
    said["color"] = json!(owner.color);
    for column in Column::measured(asked.list) {
        said[column.title()] = json!(column.reading(owner));
    }
    said
}

/// Closes the row at `place`, and those opened under it, which it no longer lists.
fn opened_close(opened: &mut Vec<Opened>, place: usize) {
    if let Opened::App(app) = opened.remove(place) {
        opened.retain(|open| !open.under(&app));
    }
}

/// How a row looks beside its readings.
struct RowLook<'a> {
    owner: &'a BoardApp,
    color: u32,
    /// Whether the charts may draw it, so its color says which band of them it is.
    keyed: bool,
    depth: usize,
}

impl<'a> RowLook<'a> {
    /// The look of `row` of `list`, none for one whose owner the `table` no longer holds.
    fn of(row: &'a TableRow, (list, table): (TableList, &'a BoardTable)) -> Option<Self> {
        let owner = row.owner(table)?;
        let color = |owner: &BoardApp| row_color(list, owner);
        Some(Self {
            owner,
            // The darker half of the tints Where it went gives an App's programs.
            color: match row.app(table) {
                Some(app) if row.depth > 0 => tint(color(app), 1, 2),
                _ => color(owner),
            },
            keyed: row.app(table).is_some(),
            depth: row.depth,
        })
    }

    /// The look in the color of what the graphs single out, `singled` with its color, where this
    /// is its row. The other rows are gray from the press on, since the table was read before it
    /// and still gives each App the color it had.
    fn singled(self, singled: Option<(&AppKeyed, u32)>) -> Self {
        let Some((key, color)) = singled else {
            return self;
        };
        if *key == self.owner.key {
            return Self {
                color,
                keyed: true,
                ..self
            };
        }
        let color = if self.depth == 0 {
            ink::OTHER_APPS
        } else {
            self.color
        };
        Self { color, ..self }
    }
}

/// The color of `owner` in `list`. The charts give no process a color, so the kernel's time, which
/// stands among the processes as its App, has none there either.
fn row_color(list: TableList, owner: &BoardApp) -> u32 {
    let color = owner.color.filter(|_| list != TableList::Processes);
    color.map_or(ink::OTHER_APPS, charts::color)
}

/// The row under one opened that says `words` in place of what ran in it.
fn board_table_words(depth: usize, words: impl Into<gpui::SharedString>) -> Div {
    div()
        .w_full()
        .h(px(ROW_HEIGHT))
        .pl(px(ROW_PADDING) + indent(depth))
        .flex()
        .items_center()
        .text_color(rgb(ink::LABEL))
        .child(words.into())
}

/// What the row says under one opened whose processes the recording keeps from `first` on, or none
/// of.
fn let_go_words(first: Option<u64>) -> String {
    first.map_or_else(|| PROCESSES_LET_GO.into(), processes_kept_since)
}

/// The room before the name of a row, which grows with the rows opened over it.
fn indent(depth: usize) -> Pixels {
    px(CHEVRON) * depth.strict_add(1).to_f32().unwrap_or(1.0)
}

/// What tells a row from every other, which its name does not, since two Apps can share one and a
/// program can run under several.
fn board_table_row_id(row: &TableRow, table: &BoardTable) -> gpui::SharedString {
    let key = |owner: Option<&BoardApp>| owner.map(|owner| owner.key.clone());
    let (app, owner) = (key(row.app(table)), key(row.owner(table)));
    format!("board-row:{}:{app:?}:{owner:?}", row.depth).into()
}

fn board_table_row(
    look: &RowLook<'_>,
    chevron: Option<gpui::Stateful<Div>>,
    (meter, biggest): (Column, f64),
    widths: Widths,
) -> Div {
    let RowLook { owner, color, .. } = *look;
    let share = match meter.value(owner) {
        // Many small owners together would fill a bar beside those of the biggest alone.
        _ if look.depth == 0 && owner.key.0 == KeyKind::Ungrouped => 0.0,
        Some(value) if biggest > 0.0 => (value / biggest).to_f32().unwrap_or(0.0).min(1.0),
        _ => 0.0,
    };
    let kind = if look.depth > 0 {
        "board-part"
    } else {
        "board-app"
    };
    let selector = format!("{kind}:{}", owner.name);
    let name_ink = if look.depth > 0 {
        ink::VALUE
    } else {
        ink::TEXT
    };

    div()
        .debug_selector(move || selector)
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(ROW_PADDING))
        .flex()
        .items_center()
        .children((widths.chevron > 0.0).then(|| {
            div()
                .flex_shrink_0()
                .flex()
                .justify_end()
                .w(indent(look.depth))
                // The chevron stands closer to the edge than a name would.
                .ml(px(-CHEVRON / 4.0))
                .mr(px(CHEVRON / 4.0))
                .children(chevron)
        }))
        .children((widths.swatch > 0.0).then(|| {
            div()
                .flex_shrink_0()
                .size(px(widths.swatch))
                .rounded(px(2.0))
                .when(look.keyed, |swatch| swatch.bg(rgb(color)))
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(widths.name_left() > 0.0, |name| name.pl(px(NAME_GAP)))
                .pr(px(NAME_GAP))
                .name_cut()
                .text_color(rgb(name_ink))
                .child(owner.name.clone()),
        )
        .child(board_table_row_meter(share, color, widths))
        .children(
            widths
                .columns()
                .map(|column| board_table_row_reading(column, owner, widths)),
        )
}

/// The bar that sets the row's reading beside the biggest, `share` of its room long.
fn board_table_row_meter(share: f32, color: u32, widths: Widths) -> Div {
    let bar = div()
        .h(px(METER_HEIGHT))
        .w(gpui::relative(share))
        .bg(rgb(color));
    div()
        .flex_shrink_0()
        .w(px(widths.meter))
        .when(widths.meter > 0.0, |room| room.pr(px(METER_GAP)))
        .child(bar)
}

fn board_table_row_reading(column: Column, owner: &BoardApp, widths: Widths) -> Div {
    let reading = column.reading(owner);
    let faint = reads_little(&reading);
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
