//! The live app keeps collecting once its window closes, so no reading is missed while the
//! window is shut. The Dock icon goes with the window, and the menu bar item, or opening the
//! app again, brings the window back over everything collected meanwhile.

use std::path::PathBuf;

use gpui::{ActivationPolicy, App, Context, Entity, Global, Window, WindowHandle};

use super::popover;
use crate::live_dashboard::LiveDashboard;
use crate::menu_bar::{Command, MenuBarItem};

#[cfg(test)]
#[path = "live_background_tests.rs"]
mod tests;

/// What a live window needs to open again after the user closed it.
pub(super) struct Reopening {
    /// The files the window draws from.
    pub files: PathBuf,
    /// Whether the app takes the control socket's commands, so the window opened again reads
    /// its pages while hidden, as the first did.
    pub controlled: bool,
}

struct Background {
    reopening: Reopening,
    /// What the live window the user closed showed, which the window opened again shows.
    kept: Option<crate::live_dashboard::WindowState>,
    quitting: bool,
}

impl Global for Background {}

/// Holds the item in the menu bar for as long as the app runs.
impl Global for MenuBarItem {}

pub(super) fn install(reopening: Reopening, cx: &mut App) {
    cx.set_global(Background {
        reopening,
        kept: None,
        quitting: false,
    });
    cx.on_app_quit(|cx| {
        let background = cx.global_mut::<Background>();
        background.quitting = true;
        drop(background.kept.take());
        async {}
    })
    .detach();
    cx.on_window_closed(|cx, _window_id| {
        if live_window(cx).is_none() {
            super::menu_bar::pick_color_end(cx);
            cx.set_activation_policy(ActivationPolicy::Accessory);
        }
    })
    .detach();
}

/// The live window, none while the user has it closed. The popover is a window of its own.
pub fn live_window(cx: &App) -> Option<WindowHandle<LiveDashboard>> {
    let windows = cx.windows();
    let mut live = windows.iter().filter_map(gpui::AnyWindowHandle::downcast);
    live.next()
}

/// What a live window needs to open again, and the popover to read the same recording.
pub(super) fn reopening(cx: &App) -> &Reopening {
    &cx.global::<Background>().reopening
}

/// Whether the app takes commands, and so stays out of the way of whoever sits at the Mac.
pub(super) fn controlled(cx: &App) -> bool {
    let background = cx.try_global::<Background>();
    background.is_some_and(|background| background.reopening.controlled)
}

/// Puts Flightdeck in the menu bar, where a click opens the popover and its menu quits.
pub(super) fn install_menu_bar(cx: &mut App) {
    if let Err(error) = install_menu_bar_item(cx) {
        eprintln!("Flightdeck menu bar item failed: {error}");
    }
}

fn install_menu_bar_item(cx: &mut App) -> Result<(), String> {
    let application = cx.to_async();
    let (item, studios) = MenuBarItem::new(&super::menu_bar::choice(cx), move |command| {
        application.update(|cx| match command {
            Command::Popover => popover::toggle(cx),
            Command::Show => {
                popover::close(cx);
                show(cx);
            }
            Command::Quit => cx.quit(),
        });
    })?;

    let recording = reopening(cx).files.clone();
    super::menu_bar::install(recording, studios, cx);
    cx.set_global(item);
    Ok(())
}

/// The menu bar item for a command, put in the menu bar first where a controlled app left it
/// out, so the command drives the item a user clicks.
#[cfg(feature = "automation")]
pub fn menu_bar_controls(cx: &mut App) -> Result<crate::menu_bar::Controls, String> {
    if !cx.has_global::<MenuBarItem>() {
        install_menu_bar_item(cx)?;
    }

    Ok(cx.global::<MenuBarItem>().controls())
}

/// Keeps what a live window showed when the user closes it, so the window opened again shows it.
pub(super) fn keep_state(dashboard: &Entity<LiveDashboard>, cx: &mut App) {
    if !cx.has_global::<Background>() {
        return;
    }

    cx.observe_release(dashboard, |dashboard, cx| {
        let background = cx.global_mut::<Background>();
        // Quitting opens no window again.
        if background.quitting {
            return;
        }
        background.kept = Some(dashboard.window_state());
    })
    .detach();
}

/// Brings the live window forward, and opens it again when the user closed it.
pub fn show(cx: &mut App) {
    if let Err(error) = shown(cx) {
        eprintln!("{error}");
    }
}

/// Brings the live window forward as `show` does, and says why where it could not.
pub fn shown(cx: &mut App) -> Result<(), String> {
    let Some(window) = live_window(cx) else {
        cx.set_activation_policy(ActivationPolicy::Regular);
        let reopened = reopen(cx).map_err(|error| format!("Reopen Flightdeck window: {error}"));
        cx.activate(true);
        return reopened;
    };

    let shown = window.update(cx, |dashboard, window, cx| {
        dashboard.window_show(window, cx);
    });
    shown.map_err(|error| format!("Show Flightdeck window: {error}"))
}

/// Brings the live window forward as `show` does, and has it hold `second`.
pub(super) fn show_second(second: u64, cx: &mut App) {
    show(cx);
    act(|page, _, cx| page.show_second(second, cx), cx);
}

/// Brings the live window forward as `show` does, and has its page `act`. The window of a
/// controlled app stays hidden, out of the way of whoever sits at the Mac.
pub(crate) fn show_and(
    act_there: impl FnOnce(&mut LiveDashboard, &mut Window, &mut Context<LiveDashboard>) + 'static,
    cx: &mut App,
) {
    // A key sent to the window itself comes here inside an update of it, and GPUI takes no other
    // until that one ends.
    cx.defer(move |cx| {
        if !controlled(cx) || live_window(cx).is_none() {
            show(cx);
        }
        act(act_there, cx);
    });
}

/// Has the page of the live window `act_there`, where there is a window.
fn act(
    act_there: impl FnOnce(&mut LiveDashboard, &mut Window, &mut Context<LiveDashboard>),
    cx: &mut App,
) {
    let window = live_window(cx);
    let acted = window.map(|window| window.update(cx, act_there));
    if let Some(Err(error)) = acted {
        eprintln!("Act in the Flightdeck window: {error}");
    }
}

fn reopen(cx: &mut App) -> Result<(), String> {
    let background = cx.global_mut::<Background>();
    let state = background.kept.take();
    let reopening = &background.reopening;
    let controlled = reopening.controlled;
    let start = super::Start {
        named_page: None,
        named_range: None,
        seconds: None,
        files: reopening.files.clone(),
    };
    super::open_window(
        super::Opening {
            state,
            start,
            control: None,
            controlled,
        },
        cx,
    )
}
