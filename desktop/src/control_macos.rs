//! What reaches the app from macOS rather than from its window: a pick in the menus at the top of
//! the screen, the Open panel, a press on the app's icon, and full screen. Each goes through what
//! macOS itself would call, outside any GPUI update, since that updates the app.
use std::cell::Cell;

use gpui::{App, AsyncApp, Keystroke, Modifiers, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem, NSOpenPanel,
    NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification,
};
use objc2_foundation::NSNotificationCenter;
use serde_json::{Value, json};

use super::{READING_POLL, READING_POLLS_MAX, install_window};

/// macOS draws the panel's buttons in a process of its own, and the panel's own `ok:` raises "not
/// implemented", so only a person can press Open.
const PANEL_CHOOSES: &str =
    "only a person can press the panel's Open button; open-recording opens a folder as it does";

/// Whether `command` is one this file answers, with a window open or none.
pub(super) fn takes(command: &str) -> bool {
    matches!(command, "main-menu" | "open-panel" | "reopen")
}

/// Carries out the command `line` holds.
pub(super) async fn execute(line: &str, cx: &mut AsyncApp) -> Result<Value, String> {
    let main = MainThreadMarker::new().ok_or("a command runs off the main thread")?;
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let (action, argument) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    let argument = argument.trim();

    match (command, action) {
        ("main-menu", "") => Ok(menu_report(&*menu(main)?)),
        ("main-menu", "pick") => menu_pick(&*menu(main)?, argument),
        ("main-menu", other) => Err(format!("main-menu takes pick TITLE, not {other:?}")),
        ("open-panel", "") => Ok(panel(main).map_or(Value::Null, |panel| panel_report(&panel))),
        ("open-panel", "cancel") => {
            let panel = panel_opened(main, cx).await?;
            // SAFETY: cancel takes the sender, which may be nil.
            unsafe { panel.cancel(None) };
            panel_ended(cx).await
        }
        ("open-panel", "choose") => Err(PANEL_CHOOSES.into()),
        ("open-panel", other) => Err(format!("open-panel takes cancel, not {other:?}")),
        ("reopen", "") => reopen(main, cx),
        _ => Err(format!("{command} takes no {action:?}")),
    }
}

/// The menus at the top of the screen, whose items macOS has just asked the app about, as it does
/// before it opens one.
fn menu(main: MainThreadMarker) -> Result<Retained<NSMenu>, String> {
    let menu = NSApplication::sharedApplication(main).mainMenu();
    let menu = menu.ok_or("the app has no main menu")?;
    for item in menu.itemArray() {
        if let Some(submenu) = item.submenu() {
            submenu.update();
        }
    }
    Ok(menu)
}

/// The items of `menu` that a person can pick, each beside the menu that holds it.
fn menu_items(menu: &NSMenu) -> Vec<(Retained<NSMenu>, Retained<NSMenuItem>)> {
    let menus = menu
        .itemArray()
        .into_iter()
        .filter_map(|item| item.submenu());
    let items = menus.flat_map(|menu| {
        let items = menu.itemArray().into_iter();
        let items = items.filter(|item| !item.isSeparatorItem());
        items.map(|item| (menu.clone(), item)).collect::<Vec<_>>()
    });
    items.collect()
}

fn menu_report(menu: &NSMenu) -> Value {
    let items = menu_items(menu).into_iter().map(|(menu, item)| {
        json!({
            "menu": menu.title().to_string(),
            "title": item.title().to_string(),
            "key": menu_key(&item),
            "enabled": item.isEnabled(),
        })
    });
    items.collect()
}

/// The key of `item` with those held beside it, as the `key` command takes it. Empty where the item
/// has none.
fn menu_key(item: &NSMenuItem) -> String {
    let key = item.keyEquivalent().to_string();
    if key.is_empty() {
        return key;
    }

    let held = item.keyEquivalentModifierMask();
    let keystroke = Keystroke {
        modifiers: Modifiers {
            control: held.contains(NSEventModifierFlags::Control),
            alt: held.contains(NSEventModifierFlags::Option),
            shift: held.contains(NSEventModifierFlags::Shift),
            platform: held.contains(NSEventModifierFlags::Command),
            function: held.contains(NSEventModifierFlags::Function),
        },
        key,
        ..Keystroke::default()
    };
    keystroke.unparse()
}

/// Picks the item `title`, as a click on it does.
fn menu_pick(menu: &NSMenu, title: &str) -> Result<Value, String> {
    let mut items = menu_items(menu).into_iter();
    let found = items.find(|(_, item)| item.title().to_string() == title);
    let (menu, item) =
        found.ok_or_else(|| format!("no menu has an item {title:?}; main-menu lists them"))?;
    if !item.isEnabled() {
        return Err(format!("the menu's item {title:?} is off"));
    }

    menu.performActionForItemAtIndex(menu.indexOfItem(&item));
    Ok(Value::Null)
}

/// The Open panel on the screen, where there is one.
fn panel(main: MainThreadMarker) -> Option<Retained<NSOpenPanel>> {
    let windows = NSApplication::sharedApplication(main).windows();
    let panels = windows
        .into_iter()
        .filter_map(|window| window.downcast::<NSOpenPanel>().ok());
    let mut panels = panels.filter(|panel| panel.isVisible());
    panels.next()
}

fn panel_report(panel: &NSOpenPanel) -> Value {
    let folder = panel.directoryURL().and_then(|folder| folder.path());
    json!({
        "prompt": panel.prompt().to_string(),
        "folder": folder.map(|folder| folder.to_string()),
        "folders": panel.canChooseDirectories(),
        "files": panel.canChooseFiles(),
    })
}

/// The Open panel, once the app has put it on the screen.
async fn panel_opened(
    main: MainThreadMarker,
    cx: &mut AsyncApp,
) -> Result<Retained<NSOpenPanel>, String> {
    for _ in 0..READING_POLLS_MAX {
        if let Some(panel) = panel(main) {
            return Ok(panel);
        }
        cx.background_executor().timer(READING_POLL).await;
    }
    Err("no Open panel is on the screen".into())
}

/// Waits until the window has done with what the Open panel answered, and says what its notice
/// then says.
async fn panel_ended(cx: &mut AsyncApp) -> Result<Value, String> {
    for _ in 0..READING_POLLS_MAX {
        let busy = cx.update(|cx| {
            let window = install_window(cx)?;
            let page = window.read(cx).ok()?;
            Some((page.native.busy(), page.native.notice.clone()))
        });
        let Some((busy, notice)) = busy else {
            return Err(super::WINDOW_CLOSED.into());
        };
        if !busy {
            return Ok(json!({"notice": notice}));
        }
        cx.background_executor().timer(READING_POLL).await;
    }
    Err("the window did not take the Open panel's answer".into())
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and FullScreenMove does not implement Drop.
    /// A window's way to full screen or back, which macOS says the end of.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FlightdeckFullScreenMove"]
    #[ivars = Cell<bool>]
    pub(super) struct FullScreenMove;

    impl FullScreenMove {
        #[unsafe(method(end:))]
        fn end(&self, _notification: &AnyObject) {
            self.ivars().set(true);
        }
    }

    unsafe impl NSObjectProtocol for FullScreenMove {}
);

impl FullScreenMove {
    /// Listens for the end of the move `window` is about to make, to full screen where `entering`.
    pub(super) fn heard(window: &Window, entering: bool) -> Result<Retained<Self>, String> {
        let main = MainThreadMarker::new().ok_or("a command runs off the main thread")?;
        let view = crate::live_plot::stage::window_view(window)?;
        let window = view.window().ok_or("the page is in no window")?;
        let this = Self::alloc(main).set_ivars(Cell::new(false));
        // SAFETY: NSObject's init takes nothing and returns the object.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };

        // SAFETY: AppKit sets both names before any code runs. The method takes the notification,
        // and the centre forgets an observer once it is freed.
        unsafe {
            let name = if entering {
                NSWindowDidEnterFullScreenNotification
            } else {
                NSWindowDidExitFullScreenNotification
            };
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &this,
                sel!(end:),
                Some(name),
                Some(&window),
            );
        }
        Ok(this)
    }

    pub(super) fn ended(&self) -> bool {
        self.ivars().get()
    }
}

/// Presses the app's icon, or opens the app a second time, which macOS tells the app the same way.
/// A window that shows is left as it is.
fn reopen(main: MainThreadMarker, cx: &mut AsyncApp) -> Result<Value, String> {
    let application = NSApplication::sharedApplication(main);
    let delegate = application.delegate().ok_or("the app has no delegate")?;
    let shows = cx.update(|cx: &mut App| {
        install_window(cx).is_some_and(|window| {
            window
                .update(cx, |_, window, _| window.is_visible())
                .unwrap_or(false)
        })
    });
    let reopen = sel!(applicationShouldHandleReopen:hasVisibleWindows:);
    // SAFETY: every NSObject answers respondsToSelector:.
    let answers: bool = unsafe { msg_send![&*delegate, respondsToSelector: reopen] };
    if !answers {
        return Err("the app does not hear its icon".into());
    }

    // SAFETY: the delegate answers the method, which takes the application and a BOOL. GPUI's own
    // returns nothing where AppKit declares a BOOL, so what it returns is not read.
    unsafe {
        let () = msg_send![
            &*delegate,
            applicationShouldHandleReopen: &*application,
            hasVisibleWindows: shows
        ];
    }
    Ok(Value::Null)
}
