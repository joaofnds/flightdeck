//! What a person does in the module of what keeps coming back, by name.
use gpui::{App, Entity, point, px};
use serde_json::Value;

use super::word;
use crate::live_dashboard::{LaneOf, LiveDashboard, Pointed, Span, Told};
use crate::live_projection::app_name;
use crate::live_repeats::{Kind, KindTimes};

pub(super) fn execute(
    words: &[&str],
    dashboard: &Entity<LiveDashboard>,
    cx: &mut App,
) -> Result<Value, String> {
    let page = dashboard.read(cx);
    if !page.repeats_stand() {
        return Err("the page shown does not say what keeps coming back".into());
    }
    let action = word(words, 1)?;
    let shown = page.board.repeats.shown();
    let shown = shown.ok_or("the page still counts what came back");

    match action {
        "day" => dashboard.update(cx, |page, cx| page.repeats_span(Span::Day, cx)),
        "week" => dashboard.update(cx, |page, cx| page.repeats_span(Span::Week, cx)),
        "kinds" => dashboard.update(cx, |page, cx| page.repeats_told(Told::Kinds, cx)),
        "apps" => dashboard.update(cx, |page, cx| page.repeats_told(Told::Apps, cx)),
        "open" => {
            let kind = kind(word(words, 2)?)?;
            dashboard.update(cx, |page, cx| page.repeats_open(kind, cx));
        }
        "apart" => {
            let wanted = words[2..].join(" ");
            let mut leaders = shown?.kinds.iter().flat_map(KindTimes::leaders);
            let app = leaders.find(|((kind, key), _)| app_name(*kind, key) == wanted);
            let (app, _) = app.ok_or_else(|| format!("no time was led by {wanted}"))?;
            dashboard.update(cx, |page, cx| page.repeats_apart(&app, cx));
        }
        "point" if words.get(2).copied() == Some("none") => {
            dashboard.update(cx, |page, cx| page.repeats_point(None, cx));
        }
        "point" => {
            let kind = kind(word(words, 2)?)?;
            let second = number(word(words, 3)?)?;
            let pointed = Pointed {
                lane: LaneOf::Kind(kind),
                second,
                reach: 0,
                position: point(px(40.0), px(200.0)),
            };
            dashboard.update(cx, |page, cx| page.repeats_point(Some(pointed), cx));
        }
        "show" => {
            let kind = kind(word(words, 2)?)?;
            let place = number(word(words, 3)?)?;
            let own = shown?.kinds.iter().find(|own| own.kind == kind);
            let times = own.map_or_else(Vec::new, |own| page.repeats_listed(own));
            let place = usize::try_from(place).unwrap_or(usize::MAX);
            let time = times.get(place);
            let time = time.ok_or_else(|| format!("it came back {} times", times.len()))?;
            let seconds = time.seconds.clone();
            dashboard.update(cx, |page, cx| page.repeats_show(&seconds, cx));
        }
        other => return Err(format!("repeats does not take {other}")),
    }
    Ok(Value::Null)
}

fn kind(name: &str) -> Result<Kind, String> {
    let kind = Kind::ALL.into_iter().find(|kind| kind.word() == name);
    kind.ok_or_else(|| {
        let kinds = Kind::ALL.map(Kind::word).join(", ");
        format!("the page counts {kinds}, not {name}")
    })
}

fn number(text: &str) -> Result<u64, String> {
    text.parse()
        .map_err(|_| format!("{text} is no whole number"))
}
