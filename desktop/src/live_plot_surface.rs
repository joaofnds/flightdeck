//! Which surface the charts of a frame are drawn on. macOS puts what the window draws and the
//! layers under it on the screen at times of its own, a frame apart or more where a frame is slow
//! to draw. So the window draws the charts itself while anything on the page changes places or a
//! chart shows something else than it did, such as another range or a second its edge jumped to,
//! whose words the window draws. It hands them to the layers once all of it stands still and the
//! layers lie where it does.
use gpui::{Bounds, Pixels, Size};

/// How many frames after a frame was drawn it has reached the screen. macOS gives the window three
/// buffers to draw into, so it draws this many more only once the first was shown.
const SHOWN_FRAMES: u32 = 3;

/// Where everything the layers have to match lies in a frame.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Layout {
    pub viewport: Size<Pixels>,
    /// The screen's pixels a point takes.
    pub scale: f32,
    pub charts: Vec<Lying>,
}

/// Where a chart lies in the window.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Lying {
    pub key: String,
    pub card: Option<Bounds<Pixels>>,
    pub mask: Bounds<Pixels>,
    /// None while the chart has no readings to plot.
    pub plot: Option<Bounds<Pixels>>,
    /// Tells what the chart shows from what it showed before, which its next readings leave as it
    /// is. None while it has none.
    pub began: Option<u64>,
    /// The frame that last had its right edge jump, which gliding leaves as it is. None while it
    /// has no plot.
    pub edge_began: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Surface {
    /// The window draws the charts, and the layers under it still show what they did.
    Window,
    /// The window draws the charts, and the layers show the same under it.
    Both,
    Layers,
}

impl Surface {
    /// Whether the window draws the charts, over whatever the layers show.
    pub(super) const fn window_draws(self) -> bool {
        matches!(self, Self::Window | Self::Both)
    }

    pub(super) const fn layers_show(self) -> bool {
        matches!(self, Self::Both | Self::Layers)
    }
}

/// Follows the page from frame to frame until it stands still.
#[derive(Default)]
pub(super) struct Settling {
    layout: Option<Layout>,
    /// How many frames in a row have shown the page as the last one does.
    steady: u32,
}

impl Settling {
    /// The surface of the next frame, whose page lies as `layout` says. None is a page no layer may
    /// show, such as that of a hidden window.
    pub(super) fn next(&mut self, layout: Option<Layout>) -> Surface {
        if layout.is_none() || self.layout != layout {
            self.layout = layout;
            self.steady = 0;
            return Surface::Window;
        }

        self.steady = self.steady.saturating_add(1);
        if self.steady < SHOWN_FRAMES {
            Surface::Window
        } else if self.steady < SHOWN_FRAMES * 2 {
            Surface::Both
        } else {
            Surface::Layers
        }
    }
}

#[cfg(test)]
#[path = "live_plot_surface_tests.rs"]
mod tests;
