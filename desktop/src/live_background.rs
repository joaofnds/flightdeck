//! The live app keeps collecting once its window closes, so no reading is missed while the
//! window is shut. The Dock icon goes with the window, and the menu bar item, or opening the
//! app again, brings the window back over everything collected meanwhile.

use std::path::PathBuf;

use gpui::{ActivationPolicy, App, Entity, Global};

use crate::live_dashboard::LiveDashboard;
use crate::live_source::Worker;
use crate::menu_bar::{Command, MenuBarItem};

#[cfg(test)]
#[path = "live_background_tests.rs"]
mod tests;

/// What a live window needs to open again after the user closed it.
pub(super) struct Reopening {
    pub root: PathBuf,
    pub hardware: bool,
}

struct Background {
    reopening: Reopening,
    /// The reader of the live window the user closed, which the window opened again reads
    /// through.
    kept: Option<Kept>,
    quitting: bool,
}

struct Kept {
    worker: Option<Worker>,
    state: crate::live_dashboard::WindowState,
}

impl Global for Background {}

/// Holds the item in the menu bar for as long as the app runs.
struct MenuBar {
    _item: MenuBarItem,
}

impl Global for MenuBar {}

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
        if cx.windows().is_empty() {
            crate::live_dashboard::set_store_active(false, cx);
            cx.set_activation_policy(ActivationPolicy::Accessory);
        }
    })
    .detach();
}

/// Puts Flightdeck in the menu bar, where a click shows the window and its menu quits.
pub(super) fn install_menu_bar(cx: &mut App) {
    let application = cx.to_async();
    let item = MenuBarItem::new(move |command| {
        application.update(|cx| match command {
            Command::Show => show(cx),
            Command::Quit => cx.quit(),
        });
    });
    match item {
        Ok(item) => cx.set_global(MenuBar { _item: item }),
        Err(error) => eprintln!("Flightdeck menu bar item failed: {error}"),
    }
}

/// Keeps the reader of a live window when the user closes it, so the window opened again reads
/// through it and shows its readings at once.
pub(super) fn keep_reader(dashboard: &Entity<LiveDashboard>, cx: &mut App) {
    if !cx.has_global::<Background>() {
        return;
    }

    cx.observe_release(dashboard, |dashboard, cx| {
        let background = cx.global_mut::<Background>();
        // Quitting stops the reader with its window, since no window opens again.
        if background.quitting {
            return;
        }
        if dashboard.worker.mode() != crate::live_source_mode::SourceMode::Live {
            return;
        }
        let worker = match dashboard.worker.hand_over() {
            Ok(worker) => worker,
            Err(error) => {
                eprintln!("Keep Flightdeck reader: {error}");
                None
            }
        };
        background.kept = Some(Kept {
            worker,
            state: dashboard.window_state(),
        });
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
    cx.set_activation_policy(ActivationPolicy::Regular);
    let shown = if let Some(window) = cx.windows().first() {
        match window.downcast::<LiveDashboard>() {
            Some(window) => window
                .update(cx, |dashboard, window, _| {
                    dashboard.window_show(window);
                })
                .map_err(|error| format!("Show Flightdeck window: {error}")),
            None => Err("Show Flightdeck window: the window is not the live window".to_owned()),
        }
    } else {
        reopen(cx).map_err(|error| format!("Reopen Flightdeck window: {error}"))
    };
    cx.activate(true);
    shown
}

/// A reader of the app's one Store.
fn reopen_worker(root: std::path::PathBuf, cx: &App) -> Result<Worker, String> {
    let handle = crate::live_dashboard::store_query_handle(cx)
        .ok_or_else(|| "This Flightdeck runs no live Store".to_owned())?;

    Worker::start_from_store(root, handle).map_err(|error| error.to_string())
}

fn reopen(cx: &mut App) -> Result<(), String> {
    let background = cx.global_mut::<Background>();
    let kept = background.kept.take();
    let root = background.reopening.root.clone();
    let reopening = &background.reopening;
    let start = super::Start {
        named_page: None,
        named_range: None,
        seconds: None,
        hardware: reopening.hardware,
        // Only the user's own window reopens, and a window over recording files is not theirs.
        #[cfg(debug_assertions)]
        files: None,
    };
    let (worker, state) = match kept {
        Some(kept) => {
            let mut state = kept.state;
            let worker = if let Some(worker) = kept.worker.filter(Worker::running) {
                worker
            } else {
                state.reader_stopped();
                reopen_worker(root, cx)?
            };
            (worker, Some(state))
        }
        None => (reopen_worker(root, cx)?, None),
    };
    super::open_window(
        super::Opening {
            worker,
            state,
            start,
            control: None,
        },
        cx,
    )
}
