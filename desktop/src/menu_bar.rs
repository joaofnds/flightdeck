//! Flightdeck's item in the macOS menu bar. GPUI has no menu bar item of its own, so this
//! drives the macOS status bar directly.
use std::cell::RefCell;

use gpui::{Bounds, Pixels, Size, point, px, size};
use num_traits::ToPrimitive;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSEventMask, NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem, NSStatusBar,
    NSStatusBarButton, NSStatusItem, NSView,
};
use objc2_core_foundation::{CGFloat, CGSize};
use objc2_foundation::{NSArray, NSNumber, NSProcessInfo, NSString};

use crate::live_plot::{Studio, stage};
use crate::menu_bar_choice::{Choice, Reading};
use crate::menu_bar_layout::{Layout, PADDING};
use crate::menu_bar_paint::Ink;
use crate::menu_bar_showing::{Mac, Showing};
#[cfg(feature = "automation")]
pub use controls::{Bar, Controls};
use letters::ScreenRuler;
use mark::MarkView;
use plot_view::PlotViews;
pub(crate) use strip::Shown;
use strip::StripView;

#[cfg(feature = "automation")]
#[path = "menu_bar_controls.rs"]
mod controls;
#[path = "menu_bar_core_bars.rs"]
mod core_bars;
#[path = "menu_bar_gauge.rs"]
mod gauge;
#[path = "menu_bar_letters.rs"]
mod letters;
#[path = "menu_bar_mark.rs"]
mod mark;
#[path = "menu_bar_plot_view.rs"]
mod plot_view;
#[path = "menu_bar_strip.rs"]
mod strip;

const NAME: &str = "Flightdeck";
/// What one of `Mac`'s gigabytes is.
const GIBIBYTE: u64 = 1 << 30;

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

/// What each graph of the item is drawn on, none for one that stays where it was drawn.
pub(crate) type Studios = Vec<(Reading, Option<Studio>)>;

/// The item while it stands in the menu bar. Dropping it removes it from the bar.
pub struct MenuBarItem {
    item: Retained<NSStatusItem>,
    button: Retained<NSStatusBarButton>,
    strip: Retained<StripView>,
    mark: Retained<MarkView>,
    mac: Mac,
    stands: RefCell<Stands>,
    _target: Retained<Target>,
    /// The menu the item opens, which a command picks from.
    #[cfg(feature = "automation")]
    menu: Retained<NSMenu>,
}

/// What the item was last told to show.
struct Stands {
    choice: Choice,
    /// What is wrong, none where nothing is.
    warning: Option<String>,
    /// What each reading says in words.
    words: Vec<String>,
}

impl MenuBarItem {
    /// Puts the item in the menu bar, where it shows `choice`, and gives what its graphs are drawn
    /// on. A click opens the popover under it, and a right click or a Control-click opens a menu
    /// that shows the window or quits. macOS calls `on_command` on the main thread, outside any
    /// GPUI update.
    pub(crate) fn new(
        choice: &Choice,
        on_command: impl Fn(Command) + 'static,
    ) -> Result<(Self, Studios), String> {
        let main_thread =
            MainThreadMarker::new().ok_or("The menu bar item must be made on the main thread")?;
        let mac = mac();
        let layout = Layout::of(choice, mac, false, &ScreenRuler);
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(layout.width);
        let button = item
            .button(main_thread)
            .ok_or("The menu bar item has no button")?;
        button.setAccessibilityLabel(Some(&NSString::from_str(NAME)));
        let strip = StripView::new(main_thread, &button, choice);
        let studios = studios(strip.arrange(choice, &layout));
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
        let item = Self {
            item,
            button,
            strip,
            mark,
            mac,
            stands: RefCell::new(Stands {
                choice: choice.clone(),
                warning: None,
                words: Vec::new(),
            }),
            _target: target,
            #[cfg(feature = "automation")]
            menu,
        };
        Ok((item, studios))
    }

    /// Has the item look as `choice` says from now on, and gives what its graphs are drawn on then.
    pub(crate) fn arrange(&self, choice: &Choice) -> Studios {
        choice.clone_into(&mut self.stands.borrow_mut().choice);
        self.lay_out()
    }

    /// Shows the readings of now, and has the bars glide to them where the user wants motion.
    pub(crate) fn show(&self, shown: Shown, glides: bool) {
        let words: Vec<_> = shown.showings.iter().map(Showing::words).collect();
        self.strip.show(shown, glides);
        let mut stands = self.stands.borrow_mut();
        if stands.words != words {
            stands.words = words;
            self.say(&stands);
        }
    }

    /// Marks the item with a warning that says `words`, none where nothing is wrong. Gives what its
    /// graphs are drawn on where the mark moves them, none where all stays.
    pub(crate) fn warn(&self, words: Option<&str>) -> Option<Studios> {
        let mut stands = self.stands.borrow_mut();
        if stands.warning.as_deref() == words {
            return None;
        }
        let marks = stands.warning.is_some() != words.is_some();
        stands.warning = words.map(str::to_owned);
        self.say(&stands);
        drop(stands);
        marks.then(|| {
            self.mark.setHidden(words.is_none());
            self.lay_out()
        })
    }

    fn lay_out(&self) -> Studios {
        let stands = self.stands.borrow();
        let marked = stands.warning.is_some();
        let layout = Layout::of(&stands.choice, self.mac, marked, &ScreenRuler);
        self.item.setLength(layout.width);
        studios(self.strip.arrange(&stands.choice, &layout))
    }

    /// Tells the pointer and a screen reader what the item shows, which has no other words.
    fn say(&self, stands: &Stands) {
        let lines: Vec<_> = stands
            .warning
            .iter()
            .chain(&stands.words)
            .cloned()
            .collect();
        let label = std::iter::once(NAME).chain(lines.iter().map(String::as_str));
        let label: Vec<_> = label.collect();
        self.button
            .setAccessibilityLabel(Some(&NSString::from_str(&label.join(", "))));
        let words = (!lines.is_empty()).then(|| NSString::from_str(&lines.join("\n")));
        self.button.setToolTip(words.as_deref());
    }

    /// How wide the item is, in points.
    pub(crate) fn width(&self) -> f64 {
        self.item.length()
    }

    /// Which ink the menu bar writes in now.
    pub(crate) fn ink(&self) -> Ink {
        ink_of(&self.strip)
    }

    /// The pixels a point takes on the screen the item is on.
    pub fn scale(&self) -> f32 {
        let window = self.strip.window();
        let scale = window.map(|window| window.backingScaleFactor());
        scale.and_then(|scale| scale.to_f32()).unwrap_or(1.0)
    }

    /// Where the item stands, none while macOS shows it on no screen or has yet to put it in the
    /// menu bar, below which a new item is for a moment.
    pub fn place(&self) -> Option<Place> {
        let window = self.strip.window()?;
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
        Controls::new(self.item.clone(), self.button.clone(), self.menu.clone())
    }
}

/// What draws on each of `graphs`. One that macOS gives no layers stays empty.
fn studios(graphs: PlotViews) -> Studios {
    let studios = graphs.into_iter().filter_map(|(reading, plot)| {
        let studio = plot.map(|plot| stage::within(&plot)).transpose();
        match studio {
            Ok(studio) => Some((reading, studio)),
            Err(error) => {
                eprintln!("menu bar graph: {error}");
                None
            }
        }
    });
    studios.collect()
}

/// How large this Mac is.
fn mac() -> Mac {
    let process = NSProcessInfo::processInfo();
    let cores = process.processorCount();
    Mac {
        cores: u64::try_from(cores).unwrap_or(u64::MAX),
        // Floors, as macOS says it.
        memory_gigabytes: process.physicalMemory() / GIBIBYTE,
    }
}

impl Drop for MenuBarItem {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

/// What the menu bar that `view` stands in writes in, white over a dark wallpaper.
fn ink_of(view: &NSView) -> Ink {
    // SAFETY: AppKit exports the names for the life of the process.
    let (light, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let names = NSArray::from_slice(&[light, dark]);
    let shown = view
        .effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&names);
    if shown.is_some_and(|name| &*name == dark) {
        Ink::Light
    } else {
        Ink::Dark
    }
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
