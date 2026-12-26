//! The menu bar item as `flightctl` drives and reads it.

use objc2::rc::Retained;
use objc2::sel;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSMenu, NSStatusBarButton, NSStatusItem, NSView,
};
use objc2_foundation::NSString;

use super::Command;

/// The item for a command, which takes the item's own button and menu, so a command reaches
/// the app through the same target and actions as the user's click. Its actions update the
/// app, so a command calls them outside any GPUI update.
#[derive(Clone)]
pub struct Controls {
    item: Retained<NSStatusItem>,
    button: Retained<NSStatusBarButton>,
    menu: Retained<NSMenu>,
}

/// Which menu bar an item stands in.
#[derive(Clone, Copy)]
pub enum Bar {
    /// The one macOS shows over the wallpaper it has now.
    Own,
    Dark,
    Light,
}

impl Controls {
    pub(super) const fn new(
        item: Retained<NSStatusItem>,
        button: Retained<NSStatusBarButton>,
        menu: Retained<NSMenu>,
    ) -> Self {
        Self { item, button, menu }
    }

    /// Whether the item stands in the menu bar.
    pub fn shown(&self) -> bool {
        self.item.isVisible()
    }

    /// How wide the item is, in points.
    pub fn width(&self) -> f64 {
        self.item.length()
    }

    /// What the item says to a pointer that rests on it, none before it has any reading.
    pub fn says(&self) -> Option<String> {
        self.button.toolTip().map(|words| words.to_string())
    }

    /// What the item is drawn on.
    pub fn view(&self) -> &NSView {
        &self.button
    }

    /// Has the item look as it does in a menu bar that `bar` names, whatever the wallpaper.
    pub fn stand_in(&self, bar: Bar) {
        // SAFETY: AppKit exports the names for the life of the process.
        let name = match bar {
            Bar::Dark => Some(unsafe { NSAppearanceNameDarkAqua }),
            Bar::Light => Some(unsafe { NSAppearanceNameAqua }),
            Bar::Own => None,
        };
        let appearance = name.and_then(NSAppearance::appearanceNamed);
        self.button.setAppearance(appearance.as_deref());
    }

    /// The titles of the menu's items, without its separators, in the menu's order.
    pub fn titles(&self) -> Vec<String> {
        let mut titles = Vec::new();
        for index in 0..self.menu.numberOfItems() {
            let Some(item) = self.menu.itemAtIndex(index) else {
                continue;
            };
            if !item.isSeparatorItem() {
                titles.push(item.title().to_string());
            }
        }
        titles
    }

    /// Clicks the item as a left click does, which opens the popover or closes it.
    pub fn click(&self) {
        unsafe { self.button.performClick(None) };
    }

    /// Picks the menu's item titled `title`, as the user does once the menu is open, and says
    /// what the item asked of the app.
    pub fn pick(&self, title: &str) -> Result<Command, String> {
        let index = self.menu.indexOfItemWithTitle(&NSString::from_str(title));
        // AppKit raises on an index outside the menu, and -1 names no item.
        if index < 0 {
            return Err(format!(
                "the menu has no item {title:?}; it has {:?}",
                self.titles()
            ));
        }
        let item = self
            .menu
            .itemAtIndex(index)
            .ok_or_else(|| format!("the menu lost its item {title:?}"))?;
        let command = if item.action() == Some(sel!(quit:)) {
            Command::Quit
        } else {
            assert_eq!(item.action(), Some(sel!(show:)));
            Command::Show
        };

        self.menu.performActionForItemAtIndex(index);
        Ok(command)
    }
}
