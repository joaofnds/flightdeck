//! The list of what a dashboard can show, beside it while the user arranges it. Each graph draws
//! its own readings small, so the user picks by what it would show.
use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, PathBuilder, Pixels, Stateful, Window, canvas,
    div, point, prelude::*, px, relative, rgb, size,
};

use crate::charts;
use crate::live_board::{Module, ink};
use crate::live_chart_view::simple_view::flow_view::ribbon;
use crate::live_controls::{Ground, Lit};
use crate::live_dashboard::{DRAWER_MARGIN, DRAWER_WIDTH, LiveDashboard};
use crate::live_graphs::{Drawing, Graphs, module_id};

const PADDING: f32 = 12.0;
const TILE_GAP: f32 = 6.0;
const TILE_WIDTH: f32 = (DRAWER_WIDTH - TILE_GAP) / 2.0;
const TILE_HEIGHT: f32 = 70.0;
const TILE_PADDING: f32 = 8.0;
/// How wide the plot of a tile is.
pub(super) const TILE_PLOT_WIDTH: f32 = TILE_WIDTH - 2.0 * TILE_PADDING;
/// Two of these stand over a tile's chart, since a name such as "Processor by program" needs both.
const NAME_LINE: f32 = 14.0;
const TILE_CHART_HEIGHT: f32 = 30.0;
const HEADING_HEIGHT: f32 = 16.0;
const HEADING_ABOVE: f32 = 14.0;
const HEADING_BELOW: f32 = 6.0;
const RESET_HEIGHT: f32 = 30.0;
/// How far past the drawer's edge a tile draws its chart, so one scrolled in is never blank.
const VIEW_MARGIN: f32 = 80.0;
/// The heading of the modules that are no graphs.
const TABLE_GROUP: &str = "Lists";
/// The heading of the graphs whose description gives them none.
const OTHER_GROUP: &str = "Other";
/// How long the meters of the table's tile are, as shares of its width, and how tall the bands of
/// Where it went's.
const SKETCH: [f32; 3] = [1.0, 0.55, 0.3];

/// The drawer's headings and tiles, each with where it stands from the top.
struct Laid {
    headings: Vec<(String, f32)>,
    tiles: Vec<(Module, Bounds<Pixels>)>,
    height: f32,
}

impl LiveDashboard {
    pub(crate) fn edit_drawer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.edit().filter(|_| self.board_shown())?;
        let laid = laid(&self.board.dashboard.graphs, edit.modules());
        let top = -edit.drawer.offset().y - px(VIEW_MARGIN);
        let bottom = top + self.viewport_size.height + px(2.0 * VIEW_MARGIN);
        let headings = laid.headings.into_iter().map(|(name, top)| {
            let heading = div().absolute().left_0().top(px(top)).h(px(HEADING_HEIGHT));
            heading
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(ink::VALUE))
                .child(name)
        });
        let tiles = laid.tiles.into_iter().map(|(module, bounds)| {
            let drawn = bounds.bottom() > top && bounds.top() < bottom;
            self.edit_tile(&module, (bounds, drawn), cx)
        });
        let notice = edit.notice.clone().map(|notice| {
            div()
                .id("edit-notice")
                .debug_selector(|| "edit-notice".into())
                .role(gpui::Role::Alert)
                .aria_label(notice.clone())
                .flex_shrink_0()
                .pb(px(10.0))
                .text_color(rgb(charts::ORANGE))
                .child(notice)
        });
        let list = div()
            .relative()
            .flex_shrink_0()
            .h(px(laid.height))
            .children(headings)
            .children(tiles);

        Some(
            div()
                .id("edit-drawer")
                .debug_selector(|| "edit-drawer".into())
                .role(gpui::Role::Group)
                .aria_label("Graphs to add")
                .flex_shrink_0()
                .w(px(DRAWER_WIDTH))
                .mr(px(DRAWER_MARGIN))
                .py(px(PADDING))
                .flex()
                .flex_col()
                .text_size(px(12.0))
                .line_height(px(HEADING_HEIGHT))
                .overflow_y_scroll()
                .track_scroll(&edit.drawer)
                .children(notice)
                .child(list)
                .child(self.edit_reset_button(cx))
                .into_any_element(),
        )
    }

    /// Adds what the tile names, or leads to it where the dashboard shows it already.
    fn edit_tile(
        &self,
        module: &Module,
        (bounds, drawn): (Bounds<Pixels>, bool),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let placed = self.edit_place(module).is_some();
        let id = module_id(module).to_owned();
        let title = self.edit_title(module);
        let (mark, label, name_ink) = if placed {
            ("✓", format!("Show {title}, on the dashboard"), ink::LABEL)
        } else {
            ("+", format!("Add {title}"), ink::TEXT)
        };
        let sketch = drawn.then(|| match self.board_panel(&id) {
            Some(panel) if self.board_chart_notice(panel).is_some() => {
                let notice = self.board_chart_notice(panel).unwrap_or_default();
                tile_notice(notice).into_any_element()
            }
            Some(panel) => {
                let plot = size(px(TILE_PLOT_WIDTH), px(TILE_CHART_HEIGHT - 4.0));
                let corner = point(px(TILE_PADDING), px(TILE_HEIGHT - TILE_CHART_HEIGHT));
                self.mini_chart(panel, Bounds::new(corner, plot), cx)
                    .into_any_element()
            }
            None if *module == Module::Flow => flow_sketch().into_any_element(),
            None if *module == Module::Happened => happened_sketch().into_any_element(),
            None if *module == Module::Repeats => repeats_sketch().into_any_element(),
            None if [Module::ThisMac, Module::Sensors].contains(module) => {
                facts_sketch().into_any_element()
            }
            None => table_sketch().into_any_element(),
        });
        let added = module.clone();

        div()
            .id(gpui::SharedString::from(format!("edit-add-{id}")))
            .debug_selector(move || format!("edit-add:{id}"))
            .role(gpui::Role::Button)
            .aria_label(label)
            .absolute()
            .left(bounds.left())
            .top(bounds.top())
            .w(bounds.size.width)
            .h(bounds.size.height)
            .rounded(px(6.0))
            .overflow_hidden()
            // The chart lies under the window's own drawing, which must let it through.
            .bg(ink::over_window(ink::MODULE))
            .hover(|style| style.bg(ink::over_window(ink::RAISED)))
            .active(|style| style.bg(ink::over_window(ink::SELECTED)))
            .focusable()
            .tab_stop(true)
            .focus_visible(charts::focus_ring)
            .on_click(cx.listener(move |page, _, window, cx| page.edit_add(&added, window, cx)))
            .child(
                div()
                    .px(px(TILE_PADDING))
                    .pt(px(6.0))
                    .flex()
                    .gap(px(4.0))
                    .line_height(px(NAME_LINE))
                    .text_color(rgb(name_ink))
                    .child(div().flex_1().min_w_0().line_clamp(2).child(title))
                    .child(div().text_color(rgb(ink::LABEL)).child(mark)),
            )
            .children(sketch)
    }

    fn edit_reset_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let differs = self.board.dashboard.modules != self.board.shipped.modules();
        let button = div()
            .id("edit-reset")
            .debug_selector(|| "edit-reset".into())
            .role(gpui::Role::Button)
            .aria_label("Put back the first arrangement")
            .flex_shrink_0()
            .mt(px(HEADING_ABOVE))
            .h(px(RESET_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(rgb(ink::RAISED))
            .text_color(rgb(ink::TEXT))
            .focusable()
            .tab_stop(differs)
            .focus_visible(charts::focus_ring)
            .child("Put back the first arrangement");
        if !differs {
            return button.opacity(0.35);
        }
        button
            .lit(Ground::Raised)
            .on_click(cx.listener(|page, _, _, cx| page.edit_reset(cx)))
    }
}

/// The table of Apps and where what they used went first, then the graphs under their groups.
/// Those split among Apps or programs lead both, since they say who as well as how much.
fn laid<'a>(graphs: &Graphs, modules: impl Iterator<Item = &'a Module>) -> Laid {
    let graph = |module: &Module| graphs.graph(module_id(module));
    let mut modules: Vec<&Module> = modules.collect();
    modules.sort_by_key(|module| {
        graph(module).is_some_and(|graph| !matches!(graph.drawing, Drawing::Split(_)))
    });

    let mut groups: Vec<(&str, Vec<&Module>)> = Vec::new();
    for module in modules {
        let group = graph(module).map_or(TABLE_GROUP, |graph| {
            graph.group.as_deref().unwrap_or(OTHER_GROUP)
        });
        match groups.iter_mut().find(|(name, _)| *name == group) {
            Some((_, tiles)) => tiles.push(module),
            None => groups.push((group, vec![module])),
        }
    }
    groups.sort_by_key(|(name, _)| *name == OTHER_GROUP);
    laid_groups(&groups)
}

fn laid_groups(groups: &[(&str, Vec<&Module>)]) -> Laid {
    let mut laid = Laid {
        headings: Vec::with_capacity(groups.len()),
        tiles: Vec::new(),
        height: 0.0,
    };
    for (name, tiles) in groups {
        if laid.height > 0.0 {
            laid.height += HEADING_ABOVE;
        }
        laid.headings.push(((*name).to_owned(), laid.height));
        laid.height += HEADING_HEIGHT + HEADING_BELOW;
        for pair in tiles.chunks(2) {
            for (module, left) in pair.iter().zip([0.0, TILE_WIDTH + TILE_GAP]) {
                let corner = point(px(left), px(laid.height));
                let bounds = Bounds::new(corner, size(px(TILE_WIDTH), px(TILE_HEIGHT)));
                laid.tiles.push(((*module).clone(), bounds));
            }
            laid.height += TILE_HEIGHT + TILE_GAP;
        }
        laid.height -= TILE_GAP;
    }
    laid
}

fn tile_notice(text: &str) -> Div {
    div()
        .absolute()
        .left(px(TILE_PADDING))
        .right(px(TILE_PADDING))
        .bottom(px(TILE_PADDING))
        .truncate()
        .text_size(px(11.0))
        .text_color(rgb(ink::LABEL))
        .child(text.to_owned())
}

/// Bands that part from one bar, as Where it went draws them.
fn flow_sketch() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, (), window, _| flow_sketch_paint(bounds, window),
    )
    .absolute()
    .left(px(TILE_PADDING))
    .right(px(TILE_PADDING))
    .bottom(px(TILE_PADDING))
    .h(px(TILE_CHART_HEIGHT - TILE_PADDING))
}

fn flow_sketch_paint(bounds: Bounds<Pixels>, window: &mut Window) {
    const GAP: f32 = 3.0;
    let bands = bounds.size.height - px(2.0 * GAP);
    let whole = SKETCH.iter().sum::<f32>();
    let (mut leaves, mut arrives) = (bounds.top() + px(GAP), bounds.top());
    for (share, color) in SKETCH.iter().zip([ink::VALUE, ink::LABEL, ink::OTHER_APPS]) {
        let height = bands * (share / whole);
        let mut path = PathBuilder::fill();
        let ends = (leaves..leaves + height, arrives..arrives + height);
        ribbon(&mut path, bounds.left()..bounds.right(), ends);
        match path.build() {
            Ok(path) => window.paint_path(path, rgb(color)),
            Err(error) => eprintln!("Sketch of Where it went: {error}"),
        }
        leaves += height;
        arrives += height + px(GAP);
    }
}

/// Rows of times and words, as What happened draws them.
fn happened_sketch() -> Div {
    let row = |share: f32| {
        let time = div().w(relative(0.15)).h(px(3.0)).bg(rgb(ink::OTHER_APPS));
        let words = div().h(px(3.0)).w(relative(share)).bg(rgb(ink::VALUE));
        div()
            .flex()
            .gap(px(8.0))
            .child(time)
            .child(div().flex_1().child(words))
    };
    div()
        .absolute()
        .left(px(TILE_PADDING))
        .right(px(TILE_PADDING))
        .bottom(px(TILE_PADDING + 2.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .children([0.7, 0.9, 0.5].map(row))
}

/// Two lanes with a bar for each time, as What keeps coming back draws them.
fn repeats_sketch() -> Div {
    let lane = |bars: [(f32, f32); 3]| {
        let bars = bars.map(|(start, share)| {
            div()
                .absolute()
                .left(relative(start))
                .w(relative(share))
                .h_full()
                .rounded(px(1.0))
                .bg(rgb(ink::VALUE))
        });
        div()
            .relative()
            .h(px(7.0))
            .rounded(px(2.0))
            .bg(rgb(ink::RAISED))
            .children(bars)
    };
    div()
        .absolute()
        .left(px(TILE_PADDING))
        .right(px(TILE_PADDING))
        .bottom(px(TILE_PADDING + 2.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(lane([(0.08, 0.05), (0.38, 0.12), (0.8, 0.04)]))
        .child(lane([(0.2, 0.03), (0.42, 0.06), (0.66, 0.2)]))
}

/// Two columns of names and readings, as This Mac draws them. Its rows end below a name of two
/// lines, as both modules drawn so have.
fn facts_sketch() -> Div {
    let fact = |share: f32| {
        let name = div().w(relative(share)).h(px(3.0)).bg(rgb(ink::OTHER_APPS));
        let reading = div().w(relative(0.25)).h(px(3.0)).bg(rgb(ink::VALUE));
        div().flex().justify_between().child(name).child(reading)
    };
    let column = || {
        let facts = [0.5, 0.35, 0.45].map(fact);
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(5.0))
            .children(facts)
    };
    div()
        .absolute()
        .left(px(TILE_PADDING))
        .right(px(TILE_PADDING))
        .bottom(px(TILE_PADDING + 2.0))
        .flex()
        .gap(px(12.0))
        .child(column())
        .child(column())
}

/// Rows of names and meters, as the table of Apps draws them.
fn table_sketch() -> Div {
    let row = |share: f32| {
        let name = div().w(relative(0.3)).h(px(3.0)).bg(rgb(ink::OTHER_APPS));
        let meter = div().h(px(3.0)).w(relative(share)).bg(rgb(ink::VALUE));
        div()
            .flex()
            .gap(px(10.0))
            .child(name)
            .child(div().flex_1().child(meter))
    };
    div()
        .absolute()
        .left(px(TILE_PADDING))
        .right(px(TILE_PADDING))
        .bottom(px(TILE_PADDING + 2.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .children(SKETCH.map(row))
}

#[cfg(test)]
#[path = "live_board_drawer_tests.rs"]
mod tests;
