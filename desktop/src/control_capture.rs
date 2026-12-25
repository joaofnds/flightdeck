//! The picture macOS shows of the window, with the layers `screenshot` leaves out.
use gpui::{App, Bounds, Entity, Pixels, Window};
use num_traits::ToPrimitive;
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGWindowImageOption, CGWindowListOption,
};
use serde_json::{Value, json};

use crate::live_dashboard::LiveDashboard;

/// Saves the window to `path` as it stands on the screen. Its colors are the numbers the display
/// is sent, as the window's own drawing sends them.
///
/// Names the charts that have curves and show one color all over, as one does that something the
/// window draws covers.
pub(super) fn capture(
    path: &str,
    dashboard: &Entity<LiveDashboard>,
    window: &Window,
    cx: &App,
) -> Result<Value, String> {
    let number = window_number(window)?;
    let picture = window_picture(number).ok_or("macOS gave no picture of the window")?;
    let pixels = pixels(&picture, 1)?;
    pixels
        .save(path)
        .map_err(|error| format!("{path}: {error}"))?;

    let points = f32::from(window.viewport_size().width);
    let scale = pixels.width().to_f32().unwrap_or(f32::MAX) / points;
    let charts = dashboard.read(cx).plots.curved();
    let blank = charts
        .iter()
        .filter(|(_, plot)| blank(&pixels, plot, scale));
    Ok(json!({
        "path": path,
        "width": pixels.width(),
        "height": pixels.height(),
        "blank": blank.map(|(id, _)| id).collect::<Vec<_>>(),
    }))
}

/// Whether `pixels`, `scale` of them a point, have one color all over `plot`.
fn blank(pixels: &image::RgbaImage, plot: &Bounds<Pixels>, scale: f32) -> bool {
    let place = |length: Pixels| (f32::from(length) * scale).round().to_u32().unwrap_or(0);
    let columns = place(plot.left())..place(plot.right()).min(pixels.width());
    let rows = place(plot.top())..place(plot.bottom()).min(pixels.height());
    let mut colors = rows.flat_map(|row| {
        let columns = columns.clone();
        columns.map(move |column| pixels.get_pixel(column, row))
    });
    let first = colors.next();
    first.is_some_and(|first| colors.all(|color| color == first))
}

/// What macOS knows the shown window by.
pub(super) fn window_number(window: &Window) -> Result<u32, String> {
    if !window.is_visible() {
        return Err("a hidden window has nothing to capture; send show first".into());
    }
    let view = crate::live_plot::stage::window_view(window)?;
    let shown = view.window().ok_or("the window has no view")?;
    u32::try_from(shown.windowNumber()).map_err(|error| error.to_string())
}

/// The window as it stands on the screen, from any thread.
#[expect(
    deprecated,
    reason = "ScreenCaptureKit asks for screen recording access, which a window's own app \
              needs not"
)]
pub(super) fn window_picture(number: u32) -> Option<CFRetained<CGImage>> {
    // A null rectangle, whose origin is infinite, asks for the window's own bounds.
    let bounds = CGRect::new(
        CGPoint::new(CGFloat::INFINITY, CGFloat::INFINITY),
        CGSize::new(0.0, 0.0),
    );
    objc2_core_graphics::CGWindowListCreateImage(
        bounds,
        CGWindowListOption::OptionIncludingWindow,
        number,
        CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
    )
}

/// The pixels of `picture`, `shrink` times smaller than it.
pub(super) fn pixels(picture: &CGImage, shrink: usize) -> Result<image::RgbaImage, String> {
    let width = CGImage::width(Some(picture)) / shrink;
    let height = CGImage::height(Some(picture)) / shrink;
    let sides = [width, height].map(u32::try_from);
    let [Ok(columns), Ok(rows)] = sides else {
        return Err(format!("macOS gave a picture of {width} by {height}"));
    };
    let space = CGImage::color_space(Some(picture))
        .or_else(CGColorSpace::new_device_rgb)
        .ok_or("macOS gave no color space")?;
    let mut pixels = image::RgbaImage::new(columns, rows);
    let layout = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
    // SAFETY: The buffer holds `rows` rows of `columns` four-byte pixels and outlives the
    // context.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            layout,
        )
    }
    .ok_or("macOS gave no memory for the picture")?;
    let side = |pixels: u32| CGFloat::from(pixels);
    let bounds = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(side(columns), side(rows)),
    );
    CGContext::draw_image(Some(&context), bounds, Some(picture));

    Ok(pixels)
}
