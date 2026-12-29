//! Where it went by who started it: a band for each App with the work of everything it started, and
//! from the one that started most a band to each of those Apps.
use std::collections::BTreeMap;

use gpui::{AnyElement, Context, Div, div, prelude::*, px, rgb};
use num_traits::ToPrimitive;

use super::{BUTTON_PADDING, BY_HEIGHT, BY_TOP, Split, flow_button, flow_name};
use crate::charts;
use crate::live_board::{MODULE_PADDING, ink};
use crate::live_board_format::ChartFormat;
use crate::live_controls::{Ground, Lit};
use crate::live_dashboard::{LOADING, LiveDashboard};
use crate::live_let_go::STARTERS_LET_GO;
use crate::live_projection::{BoardApp, BoardStarter, BoardStarters};
use crate::live_simple::flow::{self, Band, FlowBy, Inner, NOT_RECORDED, Share};
use crate::live_simple::{Heard, Part, format_of};

impl LiveDashboard {
    /// Has Where it went give each App its own work or all it started, on every page.
    pub(crate) fn flow_by_pick(&mut self, by: FlowBy, cx: &mut Context<Self>) {
        self.board.flow_by = by;
        self.submit();
        cx.notify();
    }

    /// The measure whose starters the page needs, none where it splits nothing by them.
    pub(crate) fn flow_starters_asked(&self) -> Option<usize> {
        let part = self.flow_part()?;
        (self.board.flow_by == FlowBy::Starter).then(|| part.measure())
    }

    /// What each App started of `part` over the time the module speaks of, none before a read
    /// brought it.
    fn flow_starters(&self, part: Part) -> Option<&BoardStarters> {
        let starters = self.flow_apps()?.starters.as_ref();
        starters.filter(|starters| starters.measure == part.measure())
    }

    /// Whose work the bands of `part` hold while the user picked another choice: the one before it
    /// until the files are read for the new one, unless the user already waits for them.
    pub(super) fn flow_by_drawn(&self, part: Part) -> FlowBy {
        let picked = self.board.flow_by;
        let waits = self.files_work_brief() && self.flow_starters(part).is_none();
        if waits { FlowBy::Program } else { picked }
    }

    /// The App `name` names as one that started what ran.
    pub(super) fn flow_starter(&self, part: Part, name: &str) -> Option<&BoardStarter> {
        let mut starters = self.flow_starters(part)?.each.iter();
        starters.find(|starter| starter.app.name == name)
    }

    /// The App the page singled out, where it started some of `part`.
    fn flow_starter_singled(&self, part: Part) -> Option<&BoardStarter> {
        let singled = self.board_singled_app()?;
        let mut starters = self.flow_starters(part)?.each.iter();
        starters.find(|starter| starter.app.key == *singled && used(part, &starter.app) > 0.0)
    }

    /// The App whose band splits into what it started: the one singled out, or the one that started
    /// most.
    fn flow_starter_split(&self, part: Part) -> Option<&BoardStarter> {
        self.flow_starter_singled(part).or_else(|| {
            let each = self.flow_starters(part)?.each.iter();
            each.max_by(|left, right| used(part, &left.app).total_cmp(&used(part, &right.app)))
        })
    }

    /// Whether the recording has let go of some of the time the module speaks of.
    fn flow_starters_let_go(&self) -> bool {
        let table = self.flow_apps();
        table.is_some_and(|table| table.processes_from.is_some())
    }

    /// What the module splits `part` into, whose chart has `lines`, with `room` for its bands.
    pub(super) fn flow_split_started(&self, part: Part, lines: &[Heard], room: f32) -> Split {
        let singled = self.flow_starter_singled(part);
        let whole = match (self.board_singled(), lines) {
            // The chart then draws the one singled out alone.
            (Some(_), _) => self.flow_whole(part),
            (None, [.., whole]) => whole.value,
            (None, []) => None,
        };
        let mut split = Split {
            shares: Vec::new(),
            inner: Inner::default(),
            whole,
            format: ChartFormat {
                format: format_of(part),
                alone: false,
            },
            calm: part.calm(),
        };
        if let Some(singled) = singled {
            split.whole = used(part, &singled.app).to_f32();
            split.format.alone = true;
            split.calm = 0.0;
        }
        let (Some(starters), Some(table), Some(whole_mac)) =
            (self.flow_starters(part), self.flow_apps(), whole)
        else {
            return split;
        };
        if self.flow_starters_let_go() {
            return split;
        }

        let apps: f32 = table.apps.iter().map(|app| used(part, app)).sum();
        split.shares = if let Some(singled) = singled {
            vec![share(part, singled)]
        } else {
            let each = starters.each.iter().map(|starter| share(part, starter));
            flow::shares_started(each.collect(), (apps, whole_mac), room)
        };
        let largest = split.shares.first().map(|share| share.name.as_str());
        let first = self.flow_starter_split(part);
        let Some(first) = first.filter(|first| largest == Some(first.app.name.as_str())) else {
            // Nobody the recording names started enough for a band.
            return split;
        };
        let parts = parts(part, first);
        split.inner = flow::inner(&split.shares, (FlowBy::Starter, &parts), (room, split.calm));
        if singled.is_some() && split.inner.of(0).is_empty() {
            let others = starters
                .each
                .iter()
                .filter(|other| other.app.key != first.app.key);
            let others = others.map(|other| (other.app.name.clone(), used(part, &other.app)));
            let known: f32 = starters.each.iter().map(|each| used(part, &each.app)).sum();
            let unknown = (NOT_RECORDED.to_owned(), (apps - known).max(0.0));
            let others = (others.chain([unknown]).collect(), flow::REST);
            let beside = flow::beside(&split.shares, others, whole);
            split.shares.extend(beside);
        }
        split
    }

    /// What the module says instead of its bands, where a read of them takes long, or where the
    /// recording has let go of some of the time asked about, since the bands of what is left would
    /// not add up to the Mac's.
    pub(crate) fn flow_started_notice(&self, part: Part) -> Option<&'static str> {
        if self.flow_starters(part).is_none() {
            return self.board_waits_long().then_some(LOADING);
        }
        self.flow_starters_let_go().then_some(STARTERS_LET_GO)
    }

    /// The name and reading of `band`, an App that the one of `part` that splits started.
    pub(super) fn flow_started(
        &self,
        part: Part,
        (band, format): (&Band, ChartFormat),
        cx: &Context<Self>,
    ) -> AnyElement {
        let name = &band.share.name;
        let app = self.flow_starter_split(part).and_then(|starter| {
            let mut started = starter.started.iter();
            Some(started.find(|app| app.name == *name)?.key.clone())
        });
        let pressed = (format!("flow-started-{name}"), name.as_str(), app);
        self.board_single_press(flow_name(band, format), pressed, cx)
    }

    /// The choice of whose work each band holds.
    pub(super) fn flow_choice(&self, cx: &mut Context<Self>) -> Div {
        let editing = self.edit().is_some();
        let choices = FlowBy::ALL.map(|by| {
            let words = by.words();
            flow_button(format!("flow-by:{words}"), words)
                .role(gpui::Role::Tab)
                .aria_selected(by == self.board.flow_by)
                .tab_stop(!editing)
                .map(|tab| {
                    if by == self.board.flow_by {
                        tab.bg(rgb(ink::SELECTED)).text_color(rgb(ink::TEXT))
                    } else {
                        tab.lit_words(Ground::Module)
                    }
                })
                .on_click(cx.listener(move |page, _, _, cx| page.flow_by_pick(by, cx)))
        });
        div()
            .absolute()
            .top(px(BY_TOP))
            // Its first name begins where the title does.
            .left(px(MODULE_PADDING - BUTTON_PADDING))
            .h(px(BY_HEIGHT))
            .flex()
            .items_center()
            .gap(px(2.0))
            .children(choices)
    }
}

/// What `app` used of `part`, in the unit of its graph.
fn used(part: Part, app: &BoardApp) -> f32 {
    let value = part.column().and_then(|column| column.graphed(app));
    value.and_then(|value| value.to_f32()).unwrap_or(0.0)
}

fn share(part: Part, starter: &BoardStarter) -> Share {
    Share {
        name: starter.app.name.clone(),
        color: starter.app.color.map_or(ink::OTHER_APPS, charts::color),
        value: used(part, &starter.app),
    }
}

/// Each App `starter` started and its part of what they all used of `part`, the largest first.
/// Those of one name are one, since nothing tells them apart where their names stand.
fn parts(part: Part, starter: &BoardStarter) -> Vec<(String, f32)> {
    let whole = used(part, &starter.app);
    let mut by_name = BTreeMap::<&str, f32>::new();
    for app in &starter.started {
        *by_name.entry(&app.name).or_default() += used(part, app) / whole;
    }
    let parts = by_name.into_iter().filter(|(_, share)| *share > 0.0);
    let mut parts: Vec<(String, f32)> = parts
        .map(|(name, share)| (name.to_owned(), share))
        .collect();
    parts.sort_by(|(_, left), (_, right)| right.total_cmp(left));
    parts
}
