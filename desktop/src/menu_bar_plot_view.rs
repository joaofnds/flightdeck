//! What a graph of the menu bar is drawn on.
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::NSView;
use objc2_core_foundation::{CGFloat, CGPoint, CGRect};

use super::gauge::faded;
use crate::live_plot::stage::transaction;
use crate::menu_bar_choice::{Reading, Track};
use crate::menu_bar_paint::Ink;

const RADIUS: CGFloat = 3.0;
/// How much of the menu bar's own ink the graph's ground and its edge take, so that its ends show
/// on any wallpaper while the Mac rests.
const GROUND_ALPHA: CGFloat = 0.14;
const EDGE_ALPHA: CGFloat = 0.4;

define_class!(
    // SAFETY: NSView asks nothing of a subclass that draws nothing, and PlotView does not
    // implement Drop.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "FlightdeckMenuBarPlot"]
    pub(super) struct PlotView;

    impl PlotView {
        /// Leaves every click to the button under it.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: CGPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

/// What each graph of the item is drawn on, none for one that stays where it was drawn.
pub(super) type PlotViews = Vec<(Reading, Option<Retained<PlotView>>)>;

impl PlotView {
    pub(super) fn new(
        main_thread: MainThreadMarker,
        parent: &NSView,
        frame: CGRect,
    ) -> Result<Retained<Self>, String> {
        let this = Self::alloc(main_thread).set_ivars(());
        // SAFETY: This is NSView's designated initializer, on the main thread.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setWantsLayer(true);
        parent.addSubview(&this);
        let layer = this.layer().ok_or("A menu bar graph has no layer")?;
        layer.setCornerRadius(RADIUS);
        layer.setMasksToBounds(true);
        Ok(this)
    }

    /// Shows how far the graph reaches as `track` says, in the `ink` the menu bar writes in.
    pub(super) fn track(&self, track: Track, ink: Ink) {
        let Some(layer) = self.layer() else {
            return;
        };
        let ground = (track == Track::Filled).then(|| faded(ink, GROUND_ALPHA));
        let edge = if track == Track::Outlined { 1.0 } else { 0.0 };
        transaction(|| {
            layer.setBackgroundColor(ground.as_deref());
            layer.setBorderWidth(edge);
            layer.setBorderColor(Some(&faded(ink, EDGE_ALPHA)));
        });
    }
}
