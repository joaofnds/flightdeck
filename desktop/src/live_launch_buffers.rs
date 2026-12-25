//! How many screen buffers the window holds.
use gpui::Window;
use objc2::rc::Retained;
use objc2_quartz_core::CAMetalLayer;

/// The buffers the window draws into in turn, the fewest macOS takes. GPUI asks for three, and a
/// window that fills a large screen spends tens of megabytes on each.
const BUFFERS: usize = 2;

pub(super) fn limit(window: &Window) -> Result<(), String> {
    layer(window)?.setMaximumDrawableCount(BUFFERS);
    Ok(())
}

/// The buffers the window's layer holds at most.
#[cfg(feature = "automation")]
pub(crate) fn screen_buffers(window: &Window) -> Result<usize, String> {
    Ok(layer(window)?.maximumDrawableCount())
}

fn layer(window: &Window) -> Result<Retained<CAMetalLayer>, String> {
    let view = crate::live_plot::stage::window_view(window)?;
    let layer = view.layer().ok_or("the window has no layer")?;
    layer
        .downcast::<CAMetalLayer>()
        .map_err(|_| "the window does not draw with Metal".into())
}
