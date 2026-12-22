//! Where it went as it draws: a band from what the whole Mac used to each App.
use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, Path, PathBuilder, Pixels, Size, canvas, div,
    fill, point, prelude::*, px, rgb, rgba, size,
};

use super::super::board_view::{board_notice, module_heading};
use crate::charts;
use crate::live_board::{Format, MODULE_PADDING, Sort, ink};
#[cfg(feature = "automation")]
use crate::live_board::{Module, module_bounds};
use crate::live_dashboard::LiveDashboard;
use crate::live_simple::flow::{self, Band};
use crate::live_simple::flow_note;

const TOP: f32 = 42.0;
/// The bar each end of a band closes with, in the band's full color.
const END_WIDTH: f32 = 5.0;
const NAME_GAP: f32 = 7.0;
const NAME_WIDTH_MAX: f32 = 220.0;
const NAME_LINE: f32 = 18.0;
/// The most of the module its names take.
const NAME_SHARE_MAX: f32 = 0.35;
/// How solid a band draws between its ends.
const BAND_OPACITY: u32 = 0xbf;

/// Where the bands leave from and arrive at, across the module.
#[derive(Clone, Copy)]
struct Reach {
    from: Pixels,
    to: Pixels,
}

impl LiveDashboard {
    /// Where what the picked part used went, over the time the page speaks of.
    pub(in super::super) fn simple_flow(
        &self,
        module: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let part = self.board.part;
        let Some((lines, when)) = self.simple_flow_lines() else {
            return module_heading("Where it went").into_any_element();
        };
        let room = module.height - px(TOP + MODULE_PADDING);
        let whole = lines.last().and_then(|line| line.value);
        let bands = flow::bands(
            flow::shares(&lines, f32::from(room)),
            f32::from(room),
            part.calm(),
        );
        let names = px(NAME_WIDTH_MAX).min(module.width * NAME_SHARE_MAX);
        let reach = Reach {
            from: px(MODULE_PADDING),
            to: module.width - px(MODULE_PADDING) - names,
        };
        let format = Format::of(part.chart());
        let labels: Vec<_> = bands
            .iter()
            .map(|band| flow_name(band, format, (reach.to, names)))
            .collect();
        let notice = whole.is_none().then(|| {
            let area = Bounds::new(point(px(0.0), px(TOP)), size(module.width, room));
            board_notice("No readings", area)
        });

        div()
            .size_full()
            .child(
                module_heading("Where it went")
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(ink::VALUE))
                            .child(flow_note(part, whole, &when)),
                    )
                    .child(see_all(cx)),
            )
            .child(flow_canvas(bands, reach))
            .children(labels)
            .children(notice)
            .into_any_element()
    }

    /// The split the page shows, for a command that reads it, none where it shows none.
    #[cfg(feature = "automation")]
    pub(super) fn simple_flow_report(&self) -> serde_json::Value {
        let modules = self.board_modules();
        let flow = modules.iter().find(|(module, _)| *module == Module::Flow);
        let (Some((_, place)), Some((lines, when))) = (flow, self.simple_flow_lines()) else {
            return serde_json::Value::Null;
        };
        let part = self.board.part;
        let height = module_bounds(*place, self.viewport_size.width).size.height;
        let shares = flow::shares(&lines, f32::from(height) - TOP - MODULE_PADDING);
        let format = Format::of(part.chart());
        let shares = shares.iter().map(|share| {
            serde_json::json!({
                "name": share.name,
                "reading": format.reading(Some(share.value)),
            })
        });
        serde_json::json!({
            "note": flow_note(part, lines.last().and_then(|line| line.value), &when),
            "shares": shares.collect::<Vec<_>>(),
        })
    }

    /// Opens the table of every App, sorted by what the page shows.
    pub(crate) fn simple_see_all(&mut self, cx: &mut Context<Self>) {
        if let Some(column) = self.board.part.column() {
            self.board.sort = Sort {
                column,
                reversed: false,
            };
        }
        self.navigate(crate::live_projection::EVERYTHING_ROUTE, cx);
    }
}

fn see_all(cx: &mut Context<LiveDashboard>) -> impl IntoElement {
    div()
        .id("simple-see-all")
        .debug_selector(|| "simple-see-all".into())
        .role(gpui::Role::Button)
        .aria_label("See all apps")
        .ml_auto()
        .flex_shrink_0()
        .px(px(6.0))
        // Its text ends where the notes of the other modules do.
        .mr(px(-6.0))
        .rounded(px(5.0))
        .focusable()
        .tab_stop(true)
        .focus(charts::focus_ring)
        .text_color(rgb(ink::LABEL))
        .hover(|style| style.bg(rgb(ink::RAISED)).text_color(rgb(ink::TEXT)))
        .on_click(cx.listener(|page, _, _, cx| page.simple_see_all(cx)))
        .child("See all apps")
}

/// An App's name and reading beside the end of its band.
fn flow_name(band: &Band, format: Format, (left, width): (Pixels, Pixels)) -> Div {
    let reading = format.reading(Some(band.share.value));
    let selector = format!("simple-flow:{}:{reading}", band.share.name);
    let middle = f32::midpoint(band.arrives.start, band.arrives.end);
    div()
        .debug_selector(move || selector)
        .absolute()
        .left(left + px(END_WIDTH + NAME_GAP))
        .top(px(TOP + middle - NAME_LINE / 2.0))
        .w(width - px(END_WIDTH + NAME_GAP))
        .h(px(NAME_LINE))
        .flex()
        .items_center()
        .gap(px(8.0))
        .whitespace_nowrap()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(ink::TEXT))
                .child(band.share.name.clone()),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_color(rgb(ink::VALUE))
                .child(reading),
        )
}

fn flow_canvas(bands: Vec<Band>, reach: Reach) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            for band in &bands {
                let color = band.share.color;
                if let Some(path) = band_path(PathBuilder::fill(), band, (bounds, reach)) {
                    window.paint_path(path, rgba(color << 8 | BAND_OPACITY));
                }
                // A gray band needs an outline to be found on the module's own dark.
                if [ink::OTHER_APPS, ink::NO_APP].contains(&color)
                    && let Some(path) =
                        band_path(PathBuilder::stroke(px(0.75)), band, (bounds, reach))
                {
                    window.paint_path(path, rgb(ink::LABEL));
                }
                for (left, end) in [(reach.from, &band.leaves), (reach.to, &band.arrives)] {
                    let origin = point(bounds.left() + left, bounds.top() + px(TOP + end.start));
                    let height = px((end.end - end.start).max(1.0));
                    let bar = Bounds::new(origin, size(px(END_WIDTH), height));
                    window.paint_quad(fill(bar, rgb(color)));
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// The outline of `band`, level where it leaves and where it arrives.
fn band_path(
    mut path: PathBuilder,
    band: &Band,
    (bounds, reach): (Bounds<Pixels>, Reach),
) -> Option<Path<Pixels>> {
    let place = |x: Pixels, y: f32| point(bounds.left() + x, bounds.top() + px(TOP + y));
    let (from, to) = (reach.from + px(END_WIDTH), reach.to);
    let middle = (from + to) / 2.0;
    path.move_to(place(from, band.leaves.start));
    path.cubic_bezier_to(
        place(to, band.arrives.start),
        place(middle, band.leaves.start),
        place(middle, band.arrives.start),
    );
    path.line_to(place(to, band.arrives.end));
    path.cubic_bezier_to(
        place(from, band.leaves.end),
        place(middle, band.arrives.end),
        place(middle, band.leaves.end),
    );
    path.close();
    match path.build() {
        Ok(path) => Some(path),
        Err(error) => {
            eprintln!("Band of an App: {error}");
            None
        }
    }
}
