//! `show aside`, which stands the window past the edge of the screen. macOS counts a window as
//! shown while any of it is, so the app draws and glides there as it does under a reader, and
//! `capture` and `film` see all of it, while whoever sits at the Mac keeps the screen, the focus
//! and the pointer.
use std::cell::Cell;

use gpui::Window;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSFloatingWindowLevel, NSNormalWindowLevel, NSScreen, NSWindow, NSWindowCollectionBehavior,
};
use objc2_foundation::NSPoint;

/// How much of the window the screen still shows, in points. A point of it is enough for macOS.
const SHOWN: f64 = 1.0;

thread_local! {
    /// Where the window stood before it went aside, none while it is not.
    static BEFORE: Cell<Option<NSPoint>> = const { Cell::new(None) };
}

/// Stands `window` past the right edge of the rightmost screen, on top of every other window and
/// in every space, so that nothing there covers what is left of it.
pub(super) fn show(window: &Window) -> Result<(), String> {
    let shown = platform_window(window)?;
    let before = shown.frame().origin;
    stand(&shown)?;
    BEFORE.with(|place| place.set(place.get().or(Some(before))));
    Ok(())
}

/// Stands the window `shown` there where it opened hidden. One on the screen stays where it is, as
/// the popover of an app that somebody uses does.
pub(super) fn stand_hidden(shown: &NSWindow) -> Result<(), String> {
    if shown.isVisible() {
        return Ok(());
    }
    stand(shown)
}

fn stand(shown: &NSWindow) -> Result<(), String> {
    let main = MainThreadMarker::new().ok_or("a command runs off the main thread")?;
    let screens = NSScreen::screens(main);
    let screens = screens.iter().map(|screen| screen.frame());
    let rightmost = screens.max_by(|one, other| {
        let right = |frame: &objc2_foundation::NSRect| frame.origin.x + frame.size.width;
        right(one).total_cmp(&right(other))
    });
    let screen = rightmost.ok_or("the Mac has no screen")?;

    let aside = NSPoint::new(screen.origin.x + screen.size.width - SHOWN, screen.origin.y);
    // macOS brings a window it puts in order onto the screen, so only one that already is there can
    // go past its edge. It stays clear until it has.
    shown.setAlphaValue(0.0);
    shown.orderFrontRegardless();
    shown.setLevel(NSFloatingWindowLevel);
    shown.setIgnoresMouseEvents(true);
    shown.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    shown.setFrameOrigin(aside);
    shown.setAlphaValue(1.0);
    Ok(())
}

/// Puts `window` back where it stood before it went aside, for whoever wants to watch it.
pub(super) fn end(window: &Window) -> Result<(), String> {
    let Some(before) = BEFORE.take() else {
        return Ok(());
    };
    let shown = platform_window(window)?;
    shown.setLevel(NSNormalWindowLevel);
    shown.setIgnoresMouseEvents(false);
    shown.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
    shown.setFrameOrigin(before);
    Ok(())
}

pub(super) fn platform_window(window: &Window) -> Result<Retained<NSWindow>, String> {
    let view = crate::live_plot::stage::window_view(window)?;
    view.window().ok_or_else(|| "the window has no view".into())
}
