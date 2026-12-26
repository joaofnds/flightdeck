//! macOS's own panel of colors, where the user finds one that Settings does not offer.
use gpui::Global;
use num_traits::ToPrimitive;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSColor, NSColorPanel, NSColorSpace};
use objc2_core_foundation::CGFloat;

use crate::live_plot::stage::color;

/// The panel while it gives its color to a reading. Dropping it closes the panel.
pub(crate) struct ColorPanel {
    panel: Retained<NSColorPanel>,
    _target: Retained<Target>,
}

impl Global for ColorPanel {}

impl ColorPanel {
    /// Has the panel stand at `shown` and call `on_color` with each color the user picks, on the
    /// main thread and outside any GPUI update. It stays off the screen where it is `hidden`.
    pub(crate) fn open(
        shown: u32,
        hidden: bool,
        on_color: impl Fn(u32) + 'static,
    ) -> Result<Self, String> {
        let main_thread =
            MainThreadMarker::new().ok_or("The color panel opens on the main thread")?;
        let panel = NSColorPanel::sharedColorPanel(main_thread);
        panel.setShowsAlpha(false);
        panel.setContinuous(true);
        if let Some(shown) = NSColor::colorWithCGColor(&color(shown)) {
            panel.setColor(&shown);
        }
        let this = Target::alloc(main_thread).set_ivars(Box::new(on_color));
        // SAFETY: This is NSObject's initializer, on the main thread.
        let target: Retained<Target> = unsafe { msg_send![super(this), init] };
        // The panel holds its target without retaining it, so this one keeps it alive.
        unsafe {
            panel.setTarget(Some(&target));
            panel.setAction(Some(sel!(pick:)));
        }
        if !hidden {
            panel.makeKeyAndOrderFront(None);
        }
        Ok(Self {
            panel,
            _target: target,
        })
    }

    /// Picks `picked` as the user does in the panel.
    #[cfg(feature = "automation")]
    pub(crate) fn picks(&self, picked: u32) -> impl FnOnce() + use<> {
        let panel = self.panel.clone();
        move || {
            if let Some(picked) = NSColor::colorWithCGColor(&color(picked)) {
                panel.setColor(&picked);
            }
        }
    }
}

impl Drop for ColorPanel {
    fn drop(&mut self) {
        // SAFETY: A panel without a target tells nobody of its color.
        unsafe {
            self.panel.setTarget(None);
            self.panel.setAction(None);
        }
        self.panel.close();
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Target does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FlightdeckColorPanelTarget"]
    #[ivars = Box<dyn Fn(u32)>]
    struct Target;

    impl Target {
        #[unsafe(method(pick:))]
        fn pick_action(&self, sender: Option<&AnyObject>) {
            self.pick(sender.and_then(|sender| sender.downcast_ref()));
        }
    }

    unsafe impl NSObjectProtocol for Target {}
);

impl Target {
    fn pick(&self, panel: Option<&NSColorPanel>) {
        let Some(picked) = panel.and_then(|panel| number_of(&panel.color())) else {
            eprintln!("macOS's color panel gave no color");
            return;
        };
        (self.ivars())(picked);
    }
}

/// `color` as a byte for each of red, green and blue, none for one that is no plain color.
fn number_of(color: &NSColor) -> Option<u32> {
    let color = color.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
    let part = |part: CGFloat| (part.clamp(0.0, 1.0) * 255.0).round().to_u8();
    let [red, green, blue] = [
        part(color.redComponent())?,
        part(color.greenComponent())?,
        part(color.blueComponent())?,
    ];
    Some(u32::from_be_bytes([0, red, green, blue]))
}
