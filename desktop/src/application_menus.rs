//! The menus at the top of the screen, with the keys and the actions behind them.
use gpui::prelude::*;
use gpui::{Context, Div, KeyBinding, Menu, MenuItem, Stateful};
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;

use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::{DASHBOARDS, pages};

gpui::actions!(
    flightdeck_native,
    [
        About,
        CloseWindow,
        Hide,
        HideOthers,
        Minimize,
        OpenRecording,
        OpenSettings,
        Quit,
        ShowAll,
        Zoom,
    ]
);

/// Turns the window to the page `route`.
#[derive(Clone, PartialEq, Eq, gpui::Action)]
#[action(namespace = flightdeck_native, no_json)]
pub(crate) struct OpenPage {
    pub(crate) route: &'static str,
}

// Simple and each dashboard have a digit of their own for a key.
const _: () = assert!(DASHBOARDS.len() < 9);

/// Marks that the menus are installed, which happens once, since GPUI keeps every listener and
/// key binding it is given and a window may open again after it closed.
struct Installed;

impl gpui::Global for Installed {}

/// Puts the menus at the top of the screen, and has them and their keys act.
pub(crate) fn install(cx: &mut gpui::App) {
    if !cx.has_global::<Installed>() {
        cx.set_global(Installed);
        install_application_actions(cx);
        install_live_actions(cx);
    }
}

fn install_application_actions(cx: &mut gpui::App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-o", OpenRecording, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
    ]);
    cx.bind_keys(pages().zip(1..).map(|((_, route), place)| {
        KeyBinding::new(&format!("cmd-{place}"), OpenPage { route }, None)
    }));
    cx.on_action(|_: &About, cx| cx.spawn(async |_| about()).detach());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(application_menus());
}

/// Opens macOS's own panel with the app's name and version, outside any GPUI update, since the
/// panel takes the keyboard from the window as it opens.
fn about() {
    let Some(main) = MainThreadMarker::new() else {
        unreachable!("GPUI runs what the app spawns on the main thread");
    };
    NSApplication::sharedApplication(main).orderFrontStandardAboutPanel(None);
}

fn application_menus() -> Vec<Menu> {
    let pages = pages().map(|(title, route)| MenuItem::action(title, OpenPage { route }));
    vec![
        Menu::new("Flightdeck").items([
            MenuItem::action("About Flightdeck", About),
            MenuItem::separator(),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Hide Flightdeck", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Flightdeck", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open Recording…", OpenRecording),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        // macOS adds full screen to a menu of this name, and the open windows to the next.
        Menu::new("View").items(pages),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
    ]
}

/// Has `shell`, the outermost element of the window, act on the items that lead to it. macOS turns
/// off those it alone takes while there is no window.
pub(crate) fn window_actions(
    shell: Stateful<Div>,
    cx: &mut Context<LiveDashboard>,
) -> Stateful<Div> {
    shell
        .on_action(|_: &CloseWindow, window, _| window.remove_window())
        .on_action(|_: &Minimize, window, _| window.minimize_window())
        .on_action(|_: &Zoom, window, _| window.zoom_window())
        .on_action(cx.listener(|page, _: &OpenRecording, _, cx| page.open_recording(cx)))
        .on_action(cx.listener(|page, _: &OpenSettings, _, cx| page.open_settings(cx)))
        .on_action(cx.listener(|page, open: &OpenPage, window, cx| {
            page.page_open(open.route, window, cx);
        }))
}

/// Has the items that lead to a page act where the window is closed or in the Dock, and where the
/// keyboard is in the popover. `window_actions` takes them in the window itself.
fn install_live_actions(cx: &mut gpui::App) {
    cx.on_action(|_: &OpenSettings, cx| {
        crate::live_launch::show_and(|page, _, cx| page.open_settings(cx), cx);
    });
    cx.on_action(|_: &OpenRecording, cx| {
        crate::live_launch::show_and(|page, _, cx| page.open_recording(cx), cx);
    });
    cx.on_action(|&OpenPage { route }: &OpenPage, cx| {
        crate::live_launch::show_and(
            move |page, window, cx| page.page_open(route, window, cx),
            cx,
        );
    });
}
