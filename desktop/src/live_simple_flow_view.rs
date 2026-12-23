//! Where it went as it draws: a band from what the whole Mac used to each App, and from the App
//! that used most to each of its programs.
use std::ops::Range;

use gpui::{
    AnyElement, Bounds, Context, Div, IntoElement, Path, PathBuilder, Pixels, Size, Window, canvas,
    div, fill, point, prelude::*, px, rgb, rgba, size,
};

use super::super::board_view::{board_notice, module_heading};
use crate::charts;
use crate::live_board::{MODULE_PADDING, Sort, ink};
#[cfg(feature = "automation")]
use crate::live_board::{Module, module_bounds};
use crate::live_board_format::Format;
use crate::live_dashboard::LiveDashboard;
use crate::live_simple::flow::{self, Band, Inner, Share};
use crate::live_simple::{Heard, flow_note, format_of};

const TOP: f32 = 42.0;
/// The bar each end of a band closes with, in the band's full color.
const END_WIDTH: f32 = 5.0;
const NAME_GAP: f32 = 7.0;
const SPLIT_GAP: f32 = 9.0;
const NAME_WIDTH_MAX: f32 = 220.0;
/// The widest beside a split App, whose names stand in the way of its programs' bands.
const NAME_WIDTH_SPLIT_MAX: f32 = 196.0;
const NAME_LINE: f32 = 18.0;
/// The least height of a split App's band that holds its name within.
const BLOCK_HEIGHT_MIN: f32 = 24.0;
/// How much of the room the bands have goes to those of the Apps, where one splits further.
const APPS_SHARE: f32 = 0.43;
/// The most of the module its names take.
const NAME_SHARE_MAX: f32 = 0.35;
/// How solid a band draws between its ends.
const BAND_OPACITY: u32 = 0xbf;

/// Where bands leave from and arrive at, across the module.
#[derive(Clone, Copy)]
struct Reach {
    from: Pixels,
    to: Pixels,
}

/// Where the bands of the Apps reach, those of one App's programs, and how wide each's names are.
#[derive(Clone, Copy)]
struct Reaches {
    apps: Reach,
    programs: Reach,
    names: Pixels,
}

impl Reaches {
    /// Those in a module `width` wide, whose programs have a place where one of its Apps `splits`.
    fn of(width: Pixels, splits: bool) -> Self {
        let from = px(MODULE_PADDING);
        let most = if splits {
            NAME_WIDTH_SPLIT_MAX
        } else {
            NAME_WIDTH_MAX
        };
        let names = px(most).min(width * NAME_SHARE_MAX);
        let end = width - px(MODULE_PADDING) - names;
        let apps_end = if splits {
            from + (end - names - from) * APPS_SHARE
        } else {
            end
        };
        Self {
            apps: Reach { from, to: apps_end },
            programs: Reach {
                from: apps_end + names,
                to: end,
            },
            names,
        }
    }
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
        let (shares, inner) = self.simple_flow_shares(&lines, f32::from(room));
        let bands = flow::bands(shares, &inner, (f32::from(room), part.calm()));
        let splits = bands.iter().any(|band| !band.inner.is_empty());
        let reaches = Reaches::of(module.width, splits);
        let format = format_of(part);
        let programs = bands.iter().flat_map(|band| &band.inner);
        // The bands of a split App's programs leave where its reading ends.
        let gap = if splits { px(SPLIT_GAP) } else { px(0.0) };
        let labels: Vec<_> = bands
            .iter()
            .map(|band| flow_name(band, format, (reaches.apps.to, reaches.names - gap)))
            .chain(
                programs.map(|band| flow_name(band, format, (reaches.programs.to, reaches.names))),
            )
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
            .child(flow_canvas(bands, reaches))
            .children(labels)
            .children(notice)
            .into_any_element()
    }

    /// The Apps of the picked part's chart, `lines`, that a module `room` tall names, and the
    /// programs of the one that used most.
    fn simple_flow_shares(&self, lines: &[Heard], room: f32) -> (Vec<Share>, Inner) {
        let shares = flow::shares(lines, room);
        let inner = flow::busiest(&shares, lines).and_then(|(index, app)| {
            let programs = self.board_programs()?;
            let parts = &programs.parts;
            (programs.app_name().as_ref() == Some(&app.name))
                .then(|| flow::inner(&shares, index, parts, (room, self.board.part.calm())))
        });
        (shares, inner.unwrap_or_default())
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
        let room = f32::from(height) - TOP - MODULE_PADDING;
        let (shares, inner) = self.simple_flow_shares(&lines, room);
        let format = format_of(part);
        let said = |share: &Share| {
            serde_json::json!({
                "name": share.name,
                "reading": format.reading(Some(share.value)),
            })
        };
        let shares = shares.iter().enumerate().map(|(index, share)| {
            let mut said_share = said(share);
            let programs = inner.of(index);
            if !programs.is_empty() {
                said_share["programs"] = programs.iter().map(said).collect();
            }
            said_share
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
    let (name_ink, reading_ink) = if within(band) {
        (ink::WINDOW, ink::WINDOW)
    } else {
        (ink::TEXT, ink::VALUE)
    };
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
                .text_color(rgb(name_ink))
                .when(within(band), |name| {
                    name.font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .child(band.share.name.clone()),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_color(rgb(reading_ink))
                .child(reading),
        )
}

/// Whether the band's name stands on it, between where it arrives and where its programs leave.
fn within(band: &Band) -> bool {
    !band.inner.is_empty() && band.arrives.end - band.arrives.start >= BLOCK_HEIGHT_MIN
}

fn flow_canvas(bands: Vec<Band>, reaches: Reaches) -> impl IntoElement {
    let Reaches { apps, programs, .. } = reaches;
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            for band in &bands {
                band_paint(band, (bounds, apps), window);
                if within(band) {
                    let across = apps.to..programs.from;
                    bar_paint(band, (bounds, &band.arrives), across, window);
                }
                for program in &band.inner {
                    band_paint(program, (bounds, programs), window);
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

fn band_paint(band: &Band, (bounds, reach): (Bounds<Pixels>, Reach), window: &mut Window) {
    let color = band.share.color;
    if let Some(path) = band_path(PathBuilder::fill(), band, (bounds, reach)) {
        window.paint_path(path, rgba(color << 8 | BAND_OPACITY));
    }
    // A gray band needs an outline to be found on the module's own dark.
    if [ink::OTHER_APPS, ink::NO_APP].contains(&color)
        && let Some(path) = band_path(PathBuilder::stroke(px(0.75)), band, (bounds, reach))
    {
        window.paint_path(path, rgb(ink::LABEL));
    }
    for (left, end) in [(reach.from, &band.leaves), (reach.to, &band.arrives)] {
        bar_paint(band, (bounds, end), left..left + px(END_WIDTH), window);
    }
}

/// Fills `across` the module, as tall as the band is at `end`, in the band's own color.
fn bar_paint(
    band: &Band,
    (bounds, end): (Bounds<Pixels>, &Range<f32>),
    across: Range<Pixels>,
    window: &mut Window,
) {
    let origin = point(
        bounds.left() + across.start,
        bounds.top() + px(TOP + end.start),
    );
    let height = px((end.end - end.start).max(1.0));
    let bar = Bounds::new(origin, size(across.end - across.start, height));
    window.paint_quad(fill(bar, rgb(band.share.color)));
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
