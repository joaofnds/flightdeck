//! The menus at the top of the screen, with the keys and the actions behind them.
use crate::live_dashboard::LiveDashboard;

gpui::actions!(
    flightdeck_native,
    [Quit, CloseWindow, OpenRecording, OpenSettings]
);

/// The dashboard the application's actions act on, the one opened last. The actions are
/// installed once, since GPUI keeps every listener and key binding it is given and a window
/// may open again after it closed.
struct ActionTarget(gpui::WeakEntity<LiveDashboard>);

impl gpui::Global for ActionTarget {}

/// Has the menus and their keys act on `dashboard`, the window opened last.
pub(crate) fn install(dashboard: gpui::WeakEntity<LiveDashboard>, cx: &mut gpui::App) {
    let installed = cx.has_global::<ActionTarget>();
    cx.set_global(ActionTarget(dashboard));
    if !installed {
        install_application_actions(cx);
        install_live_actions(cx);
    }
}

fn install_application_actions(cx: &mut gpui::App) {
    cx.bind_keys([
        gpui::KeyBinding::new("cmd-q", Quit, None),
        gpui::KeyBinding::new("cmd-w", CloseWindow, None),
        gpui::KeyBinding::new("cmd-o", OpenRecording, None),
        gpui::KeyBinding::new("cmd-,", OpenSettings, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(application_menus());
}

fn application_menus() -> Vec<gpui::Menu> {
    vec![
        gpui::Menu {
            name: "Flightdeck".into(),
            disabled: false,
            items: vec![
                gpui::MenuItem::action("Settings…", OpenSettings),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Close Window", CloseWindow),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Quit Flightdeck", Quit),
            ],
        },
        gpui::Menu {
            name: "File".into(),
            disabled: false,
            items: vec![gpui::MenuItem::action("Open Recording…", OpenRecording)],
        },
    ]
}

fn install_live_actions(cx: &mut gpui::App) {
    cx.on_action(|_: &OpenSettings, cx| {
        let view = cx.global::<ActionTarget>().0.clone();
        if let Err(error) = view.update(cx, LiveDashboard::open_settings) {
            eprintln!("Open Settings action: {error}");
        }
    });
    cx.on_action(|_: &OpenRecording, cx| {
        let view = cx.global::<ActionTarget>().0.clone();
        if let Err(error) = view.update(cx, LiveDashboard::open_recording) {
            eprintln!("Open recording action: {error}");
        }
    });
}
