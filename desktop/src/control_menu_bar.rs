//! `menu-bar`, which drives the app's item in the menu bar and the popover a click on it opens.
use gpui::{AnyWindowHandle, AsyncApp};
use serde_json::{Value, json};

use super::{
    READING_POLL, READING_POLLS_MAX, SETTLE, WORDS_MAX, aside, capture, execute_key, failure,
    install_shown, pointer, window_park, word,
};
use crate::live_launch::{
    menu_bar_choice, menu_bar_choose, menu_bar_controls, menu_bar_graphs_inked, menu_bar_report,
    popover_report, popover_window,
};
use crate::menu_bar::{Bar, Command, Controls};
use crate::menu_bar_choice::{Choice, Paint};
use crate::menu_bar_color_panel::ColorPanel;

const POPOVER_CLOSED: &str = "the popover is closed; open it with menu-bar click";

/// What a `menu-bar` command asks of the item.
enum Request {
    /// Whether the item stands in the menu bar, its menu's items, and what it shows.
    Report,
    Click,
    /// The menu's item with this title.
    Pick(String),
    /// What the user chose for the item to show.
    Choice,
    /// To pick this color in the panel of colors that Settings opened.
    PickColor(u32),
    /// To show what this says instead, in the words of `Choice`.
    Choose(Value),
    /// A picture of the item as it stands in this menu bar, saved at this path.
    Capture(Bar, String),
    Popover(Vec<String>),
}

/// The reply to the `menu-bar` command in `line`. The item is put in the menu bar first where the
/// app left it out. macOS calls the item's actions outside any GPUI update, and they update the
/// app, so they run here, between updates.
pub(super) async fn answer(line: &str, cx: &mut AsyncApp) -> String {
    let words: Vec<&str> = line.split_whitespace().take(WORDS_MAX).collect();
    let request = match request(line, &words) {
        Ok(request) => request,
        Err(error) => return failure(&error),
    };
    if let Request::Popover(words) = &request {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        return super::answer(popover(&words, cx).await);
    }
    let controls = match cx.update(menu_bar_controls) {
        Ok(controls) => controls,
        Err(error) => return failure(&error),
    };

    super::answer(match request {
        Request::Report => Ok(report(&controls, cx)),
        Request::Choice => Ok(cx.update(|cx| menu_bar_choice(cx).kept())),
        Request::PickColor(color) => {
            let panel = cx.update(|cx| Some(cx.try_global::<ColorPanel>()?.picks(color)));
            match panel {
                Some(picks) => {
                    picks();
                    Ok(cx.update(|cx| menu_bar_choice(cx).kept()))
                }
                None => {
                    Err("the panel of colors is closed; open it with Other… in Settings".into())
                }
            }
        }
        Request::Choose(kept) => Ok(cx.update(|cx| {
            menu_bar_choose(Choice::of_kept(&kept), cx);
            menu_bar_choice(cx).kept()
        })),
        Request::Capture(bar, path) => capture_item(&controls, bar, &path, cx).await,
        Request::Click => {
            controls.click();
            clicked(cx).await
        }
        Request::Pick(title) => match controls.pick(&title) {
            Ok(Command::Show) => install_shown(cx).await,
            Ok(Command::Quit) => Ok(Value::Null),
            Ok(Command::Popover) => unreachable!("no item of the menu opens the popover"),
            Err(error) => Err(error),
        },
        Request::Popover(_) => unreachable!("the popover was asked above"),
    })
}

fn request(line: &str, words: &[&str]) -> Result<Request, String> {
    let rest = words.get(2..).unwrap_or_default();
    match words.get(1).copied() {
        None => Ok(Request::Report),
        Some("click") => Ok(Request::Click),
        Some("pick") if rest.is_empty() => Err("menu-bar pick needs an item's title".to_owned()),
        Some("pick") => Ok(Request::Pick(rest.join(" "))),
        Some("choice") => Ok(Request::Choice),
        Some("color") => match rest.join(" ").try_into() {
            Ok(Paint::Fixed(color)) => Ok(Request::PickColor(color)),
            _ => Err("menu-bar color needs a color such as #5b9bff".to_owned()),
        },
        Some("choose") => {
            let kept = line.split_once("choose").map_or("", |(_, kept)| kept);
            let kept = serde_json::from_str(kept);
            let kept = kept.map_err(|error| format!("menu-bar choose needs JSON: {error}"))?;
            Ok(Request::Choose(kept))
        }
        Some("capture") => {
            let (bar, path) = match rest {
                ["dark", path @ ..] => (Bar::Dark, path),
                ["light", path @ ..] => (Bar::Light, path),
                path => (Bar::Own, path),
            };
            if path.is_empty() {
                return Err("menu-bar capture needs a path".to_owned());
            }
            Ok(Request::Capture(bar, path.join(" ")))
        }
        Some("popover") => {
            let words = rest.iter().map(|word| (*word).to_owned());
            Ok(Request::Popover(words.collect()))
        }
        Some(other) => Err(format!(
            "menu-bar takes click, pick TITLE, choice, choose JSON, color #RRGGBB, \
             capture [dark|light] PATH or popover, not {other:?}"
        )),
    }
}

fn report(controls: &Controls, cx: &AsyncApp) -> Value {
    let (shows, popover) = cx.update(|cx| (menu_bar_report(cx), popover_report(cx)));
    json!({
        "shown": controls.shown(),
        "items": controls.titles(),
        "width": controls.width(),
        "says": controls.says(),
        "shows": shows,
        "popover": popover,
    })
}

async fn capture_item(
    controls: &Controls,
    bar: Bar,
    path: &str,
    cx: &AsyncApp,
) -> Result<Value, String> {
    controls.stand_in(bar);
    let inked = graphs_inked(cx).await;
    // macOS shows what the layers were given once this turn of the run loop ends.
    cx.background_executor().timer(SETTLE).await;
    let picture = inked.and_then(|()| capture::save_view(controls.view(), path));
    controls.stand_in(Bar::Own);
    let picture = picture?;
    Ok(json!({"path": path, "width": picture.width(), "height": picture.height()}))
}

/// Waits until the graphs stand in the ink of the menu bar the item stands in.
async fn graphs_inked(cx: &AsyncApp) -> Result<(), String> {
    for _ in 0..READING_POLLS_MAX {
        if cx.update(|cx| menu_bar_graphs_inked(cx)) {
            return Ok(());
        }
        cx.background_executor().timer(READING_POLL).await;
    }
    Err("the item's graphs were not drawn in that menu bar's ink".into())
}

/// What the popover a click opened shows, null where the click closed it. The popover of a
/// controlled app opens hidden, so it is stood out of the user's way first.
async fn clicked(cx: &mut AsyncApp) -> Result<Value, String> {
    let Some(window) = cx.update(|cx| popover_window(cx)) else {
        return Ok(Value::Null);
    };
    // macOS tells a window at once that it moved, which GPUI hears only outside its updates.
    let shown = update(window, cx, |window, _| aside::platform_window(window))?;
    aside::stand_hidden(&shown)?;
    update(window, cx, |window, cx| {
        // macOS tells a window that comes on the screen where the real pointer is.
        window_park(window, cx);
        Ok(())
    })?;

    for _ in 0..READING_POLLS_MAX {
        if update(window, cx, |window, _| Ok(window.is_visible()))? {
            return popover_settled(cx).await;
        }
        cx.background_executor().timer(READING_POLL).await;
    }
    Err("macOS did not show the popover".into())
}

/// Carries out `words` in the popover, and answers what it shows then, null where they closed it.
async fn popover(words: &[&str], cx: &mut AsyncApp) -> Result<Value, String> {
    let window = cx.update(|cx| popover_window(cx)).ok_or(POPOVER_CLOSED)?;
    match words {
        [] => {}
        ["capture"] => return Err("menu-bar popover capture needs a path".into()),
        ["capture", path @ ..] => {
            let path = path.join(" ");
            return update(window, cx, |window, _| {
                let picture = capture::window_picture(capture::window_number(window)?);
                let picture = picture.ok_or("macOS gave no picture of the popover")?;
                let picture = capture::saved(capture::pixels(&picture, 1)?, &path)?;
                let (width, height) = (picture.width(), picture.height());
                Ok(json!({"path": path, "width": width, "height": height}))
            });
        }
        ["key", ..] => {
            update(window, cx, |window, cx| {
                execute_key(word(words, 1)?, window, cx)
            })?;
        }
        _ => {
            update(window, cx, |window, cx| pointer(words, window, cx))?;
        }
    }
    popover_settled(cx).await
}

/// What the popover shows once it has drawn what it was last told, null where it closed.
async fn popover_settled(cx: &mut AsyncApp) -> Result<Value, String> {
    cx.background_executor().timer(SETTLE).await;
    Ok(cx.update(|cx| popover_report(cx)).unwrap_or(Value::Null))
}

fn update<T>(
    window: AnyWindowHandle,
    cx: &mut AsyncApp,
    change: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> Result<T, String>,
) -> Result<T, String> {
    let changed = window.update(cx, |_, window, cx| change(window, cx));
    changed.map_err(|_| POPOVER_CLOSED.to_owned())?
}
