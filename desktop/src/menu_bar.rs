//! Flightdeck's item in the macOS menu bar. GPUI has no menu bar item of its own, so this
//! drives the macOS status bar directly.

use gpui::{Bounds, Pixels, Size, point, px, size};
use num_traits::ToPrimitive;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
#[cfg(feature = "automation")]
use objc2_app_kit::NSAppearance;
use objc2_app_kit::{
    NSAccessibility, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSAutoresizingMaskOptions, NSEventMask, NSEventModifierFlags, NSEventType,
    NSMenu, NSMenuItem, NSStatusBar, NSStatusBarButton, NSStatusItem, NSView,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSArray, NSNumber, NSString};

use crate::menu_bar_graph::PLOT;
use mark::MarkView;

#[path = "menu_bar_mark.rs"]
mod mark;

const NAME: &str = "Flightdeck";
/// The room at each end of the item, which macOS lights up with it while it is pressed.
const PADDING: CGFloat = 6.0;
const MARK_GAP: CGFloat = 6.0;
const GRAPH_RADIUS: CGFloat = 3.0;
/// How much of the menu bar's own ink the graph's ground takes, so that its ends show on any
/// wallpaper while the Mac rests.
const GROUND_ALPHA: CGFloat = 0.14;

/// What the user asked of the menu bar item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// To open what stands under the item, or to close it.
    Popover,
    Show,
    Quit,
}

/// Where the item stands on its screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// What macOS knows the screen by.
    pub display: u64,
    pub screen: Size<Pixels>,
    /// Counted from the upper left corner of the screen.
    pub item: Bounds<Pixels>,
}

/// The item while it stands in the menu bar. Dropping it removes it from the bar.
pub struct MenuBarItem {
    item: Retained<NSStatusItem>,
    button: Retained<NSStatusBarButton>,
    graph: Retained<GraphView>,
    mark: Retained<MarkView>,
    _target: Retained<Target>,
    /// The menu the item opens, which a command picks from.
    #[cfg(feature = "automation")]
    menu: Retained<NSMenu>,
}

impl MenuBarItem {
    /// Puts the item in the menu bar. A click opens the popover under it, and a right click or a
    /// Control-click opens a menu that shows the window or quits. macOS calls `on_command` on the
    /// main thread, outside any GPUI update.
    pub fn new(on_command: impl Fn(Command) + 'static) -> Result<Self, String> {
        let main_thread =
            MainThreadMarker::new().ok_or("The menu bar item must be made on the main thread")?;
        let [width, height] = [PLOT.width, PLOT.height].map(|side| CGFloat::from(f32::from(side)));
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(length(false));
        let button = item
            .button(main_thread)
            .ok_or("The menu bar item has no button")?;
        button.setAccessibilityLabel(Some(&NSString::from_str(NAME)));
        let graph = GraphView::new(main_thread, &button, CGSize::new(width, height))?;
        let mark = MarkView::new(main_thread, &button, PADDING)?;

        let menu = NSMenu::new(main_thread);
        let target = Target::new(
            main_thread,
            Ivars {
                on_command: Box::new(on_command),
                item: item.clone(),
                menu: menu.clone(),
            },
        );
        menu.addItem(&menu_item(
            main_thread,
            &target,
            "Open Flightdeck",
            sel!(show:),
            "",
        ));
        menu.addItem(&NSMenuItem::separatorItem(main_thread));
        menu.addItem(&menu_item(
            main_thread,
            &target,
            "Quit Flightdeck",
            sel!(quit:),
            "q",
        ));
        // The button holds its target without retaining it, so this item keeps it alive.
        unsafe {
            button.setTarget(Some(&target));
            button.setAction(Some(sel!(click:)));
        }
        button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        Ok(Self {
            item,
            button,
            graph,
            mark,
            _target: target,
            #[cfg(feature = "automation")]
            menu,
        })
    }

    /// What the item's graph is drawn on, as large as `menu_bar_graph::PLOT`.
    pub fn graph(&self) -> &NSView {
        &self.graph
    }

    /// Marks the item with a warning that says `words`, none where nothing is wrong.
    pub fn warn(&self, words: Option<&str>) {
        let warning = self.button.toolTip().map(|words| words.to_string());
        if warning.as_deref() == words {
            return;
        }
        let label = words.map_or_else(|| NAME.to_owned(), |words| format!("{NAME}, {words}"));
        self.button
            .setAccessibilityLabel(Some(&NSString::from_str(&label)));
        self.button
            .setToolTip(words.map(NSString::from_str).as_deref());
        self.mark.setHidden(words.is_none());
        self.item.setLength(length(words.is_some()));
    }

    /// The pixels a point takes on the screen the item is on.
    pub fn scale(&self) -> f32 {
        let window = self.graph.window();
        let scale = window.map(|window| window.backingScaleFactor());
        scale.and_then(|scale| scale.to_f32()).unwrap_or(1.0)
    }

    /// Where the item stands, none while macOS shows it on no screen or has yet to put it in the
    /// menu bar, below which a new item is for a moment.
    pub fn place(&self) -> Option<Place> {
        let window = self.graph.window()?;
        let screen = window.screen()?;
        let number = NSString::from_str("NSScreenNumber");
        let number = screen.deviceDescription().objectForKey(&number)?;
        let number = number.downcast::<NSNumber>().ok()?;
        let (item, screen) = (window.frame(), screen.frame());
        let length = |points: CGFloat| points.to_f32().map(px);
        // AppKit counts up from the bottom of the screen.
        let top = (screen.origin.y + screen.size.height) - (item.origin.y + item.size.height);
        let corner = point(length(item.origin.x - screen.origin.x)?, length(top)?);
        let sides = |sides: CGSize| Some(size(length(sides.width)?, length(sides.height)?));
        if top >= item.size.height {
            return None;
        }
        Some(Place {
            display: u64::from(number.unsignedIntValue()),
            screen: sides(screen.size)?,
            item: Bounds::new(corner, sides(item.size)?),
        })
    }

    /// The item as a command drives it, which it clicks or picks from outside any GPUI update,
    /// as macOS does.
    #[cfg(feature = "automation")]
    pub fn controls(&self) -> Controls {
        Controls {
            item: self.item.clone(),
            button: self.button.clone(),
            menu: self.menu.clone(),
        }
    }
}

/// How wide the item is, with the mark or without.
fn length(marked: bool) -> CGFloat {
    let graph = CGFloat::from(f32::from(PLOT.width));
    let mark = if marked { mark::SIDE + MARK_GAP } else { 0.0 };
    PADDING + mark + graph + PADDING
}

impl Drop for MenuBarItem {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

/// Which menu bar an item stands in.
#[cfg(feature = "automation")]
#[derive(Clone, Copy)]
pub enum Bar {
    /// The one macOS shows over the wallpaper it has now.
    Own,
    Dark,
    Light,
}

/// The item for a command, which takes the item's own button and menu, so a command reaches
/// the app through the same target and actions as the user's click. Its actions update the
/// app, so a command calls them outside any GPUI update.
#[cfg(feature = "automation")]
#[derive(Clone)]
pub struct Controls {
    item: Retained<NSStatusItem>,
    button: Retained<NSStatusBarButton>,
    menu: Retained<NSMenu>,
}

#[cfg(feature = "automation")]
impl Controls {
    /// Whether the item stands in the menu bar.
    pub fn shown(&self) -> bool {
        self.item.isVisible()
    }

    /// What the item says is wrong, none where it bears no mark.
    pub fn warning(&self) -> Option<String> {
        self.button.toolTip().map(|words| words.to_string())
    }

    /// What the item's graph and mark are drawn on.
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

define_class!(
    // SAFETY: NSView asks nothing of a subclass that draws nothing, and GraphView does not
    // implement Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "FlightdeckMenuBarGraph"]
    struct GraphView;

    impl GraphView {
        /// The menu bar turns light or dark with the wallpaper behind it.
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            self.ground();
        }

        /// Leaves every click to the button under it.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

impl GraphView {
    /// The view, `size` large, at the right end of `button`.
    fn new(
        main_thread: MainThreadMarker,
        button: &NSStatusBarButton,
        size: CGSize,
    ) -> Result<Retained<Self>, String> {
        let room = button.bounds().size;
        let corner = CGPoint::new(
            room.width - PADDING - size.width,
            (room.height - size.height) / 2.0,
        );
        let this = Self::alloc(main_thread).set_ivars(());
        // SAFETY: This is NSView's designated initializer, on the main thread.
        let this: Retained<Self> =
            unsafe { msg_send![super(this), initWithFrame: CGRect::new(corner, size)] };
        this.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        this.setWantsLayer(true);
        button.addSubview(&this);
        let layer = this.layer().ok_or("The menu bar item has no layer")?;
        layer.setCornerRadius(GRAPH_RADIUS);
        layer.setMasksToBounds(true);
        this.ground();
        Ok(this)
    }

    /// Fills the ground under the graph with the ink the menu bar writes in now.
    fn ground(&self) {
        let ink = if ink_is_light(self) { 1.0 } else { 0.0 };
        if let Some(layer) = self.layer() {
            layer.setBackgroundColor(Some(&CGColor::new_srgb(ink, ink, ink, GROUND_ALPHA)));
        }
    }
}

/// Whether the menu bar that `view` stands in writes in white, as it does over a dark wallpaper.
fn ink_is_light(view: &NSView) -> bool {
    // SAFETY: AppKit exports the names for the life of the process.
    let (light, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let names = NSArray::from_slice(&[light, dark]);
    let shown = view
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&names);
    shown.is_some_and(|name| &*name == dark)
}

fn menu_item(
    main_thread: MainThreadMarker,
    target: &Target,
    title: &str,
    action: Sel,
    key: &str,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(main_thread),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    };
    unsafe { item.setTarget(Some(target)) };
    item
}

struct Ivars {
    on_command: Box<dyn Fn(Command)>,
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Target does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FlightdeckMenuBarTarget"]
    #[ivars = Ivars]
    struct Target;

    impl Target {
        #[unsafe(method(click:))]
        fn click(&self, _sender: Option<&AnyObject>) {
            let main_thread = self.mtm();
            let wants_menu = NSApplication::sharedApplication(main_thread)
                .currentEvent()
                .is_some_and(|event| {
                    if event.r#type() == NSEventType::RightMouseUp {
                        return true;
                    }
                    event.modifierFlags().contains(NSEventModifierFlags::Control)
                });
            if wants_menu {
                self.open_menu();
            } else {
                (self.ivars().on_command)(Command::Popover);
            }
        }

        #[unsafe(method(show:))]
        fn show(&self, _sender: Option<&AnyObject>) {
            (self.ivars().on_command)(Command::Show);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            (self.ivars().on_command)(Command::Quit);
        }
    }

    unsafe impl NSObjectProtocol for Target {}
);

impl Target {
    fn new(main_thread: MainThreadMarker, ivars: Ivars) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }

    /// Opens the menu under the item. An item that holds a menu opens it on a click instead
    /// of sending its action, so the menu is lent to the item for this one click.
    fn open_menu(&self) {
        let ivars = self.ivars();
        let Some(button) = ivars.item.button(self.mtm()) else {
            eprintln!("The menu bar item lost its button");
            return;
        };
        ivars.item.setMenu(Some(&ivars.menu));
        unsafe { button.performClick(None) };
        ivars.item.setMenu(None);
    }
}
