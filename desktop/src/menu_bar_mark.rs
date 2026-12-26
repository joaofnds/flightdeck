//! The warning beside the menu bar's graph, which stands there while the recording lacks readings.
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSAutoresizingMaskOptions, NSColor, NSImage, NSImageView, NSView};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;

use super::ink_is_light;

/// How wide it is and how tall.
pub(super) const SIDE: CGFloat = 16.0;
/// Its color where the menu bar writes in white and where it writes in black, on which the first
/// would hardly show.
const COLOR_ON_DARK: u32 = crate::charts::ORANGE;
const COLOR_ON_LIGHT: u32 = 0x008a_4b00;

define_class!(
    // SAFETY: NSImageView asks nothing of a subclass that leaves its cell alone, and MarkView does
    // not implement Drop.
    #[unsafe(super(NSImageView))]
    #[thread_kind = MainThreadOnly]
    #[name = "FlightdeckMenuBarMark"]
    #[ivars = ()]
    pub(super) struct MarkView;

    impl MarkView {
        /// The menu bar turns light or dark with the wallpaper behind it.
        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn view_did_change_effective_appearance(&self) {
            self.tint();
        }

        /// Leaves every click to the button under it.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

impl MarkView {
    /// The mark in `button`, hidden, `left` of its left edge and in the middle of its height.
    pub(super) fn new(
        main_thread: MainThreadMarker,
        button: &NSView,
        left: CGFloat,
    ) -> Result<Retained<Self>, String> {
        let symbol = NSString::from_str("exclamationmark.triangle.fill");
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&symbol, None)
            .ok_or("macOS has no warning symbol")?;
        let corner = CGPoint::new(left, (button.bounds().size.height - SIDE) / 2.0);
        let frame = CGRect::new(corner, CGSize::new(SIDE, SIDE));
        let this = Self::alloc(main_thread).set_ivars(());
        // SAFETY: This is NSView's designated initializer, on the main thread.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setImage(Some(&image));
        this.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        this.setHidden(true);
        button.addSubview(&this);
        this.tint();
        Ok(this)
    }

    fn tint(&self) {
        let color = if ink_is_light(self) {
            COLOR_ON_DARK
        } else {
            COLOR_ON_LIGHT
        };
        let [_, red, green, blue] = color.to_be_bytes().map(|part| CGFloat::from(part) / 255.0);
        self.setContentTintColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
            red, green, blue, 1.0,
        )));
    }
}
