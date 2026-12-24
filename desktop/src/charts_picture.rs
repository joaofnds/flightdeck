//! The curves of a line chart as one picture, which macOS can move without the window drawing
//! again. It fills and strokes the outlines `charts_trace` gives the window's own drawing, so a
//! plot looks the same whichever of the two shows it.
use gpui::{Bounds, Hsla, Pixels, Point, Size, point, px, size};
use num_traits::ToPrimitive;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext,
    NSStringDrawing,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGLineJoin,
};
use objc2_foundation::{NSDictionary, NSString};

use super::trace;
use super::{
    Curve, CurveLook, CurveReading, DOT_RADIUS, Inspection, LeftEdge, Panel, RunPoint, Scale, alpha,
};
use crate::chart_axes::{TIME_LABEL_COLOR, TIME_LABEL_SIZE};

/// The widest and tallest a picture gets, in pixels, which is Metal's own limit for a layer.
const PICTURE_PIXELS_MAX: usize = 16_384;

/// How far the row of labels reaches past the plot, which is half a label.
pub(crate) const LABELS_MARGIN: Pixels = px(crate::chart_axes::TIME_LABEL_WIDTH / 2.0);

/// The color spaces of a picture.
pub(crate) struct Spaces {
    /// What the app's own colors are given in.
    pub colors: CFRetained<CGColorSpace>,
    /// What the picture's pixels are in. In the window's own space macOS shows them as they are,
    /// and in any other it converts each of them first.
    pub pixels: CFRetained<CGColorSpace>,
}

/// What a picture shows.
pub(crate) struct Subject<'a> {
    pub panel: &'a Panel,
    pub inspection: Inspection,
    pub edge: &'a LeftEdge,
    pub scale: Scale,
    /// The time grid's lines, each as its share of the plot's width.
    pub grid: &'a [(f32, u64)],
}

/// Where a picture's plot lies in it, in points, and the pixels a point takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Canvas {
    pub plot: Size<Pixels>,
    /// The room left of the plot for what the slide has yet to carry out of view.
    pub lead: Pixels,
    pub scale: f32,
}

impl Canvas {
    pub(crate) fn width(self) -> Pixels {
        self.lead + self.plot.width
    }

    fn bounds(self) -> Bounds<Pixels> {
        Bounds::new(point(self.lead, px(0.0)), self.plot)
    }

    fn pixels(self) -> Option<[usize; 2]> {
        let pixels = [self.width(), self.plot.height]
            .map(|side| (f32::from(side) * self.scale).ceil().to_usize());
        let [Some(width), Some(height)] = pixels else {
            return None;
        };

        let fits =
            (1..=PICTURE_PIXELS_MAX).contains(&width) && (1..=PICTURE_PIXELS_MAX).contains(&height);
        fits.then_some([width, height])
    }
}

/// Draws the curves of `subject` in `spaces`, or answers none where macOS gives no memory for
/// the picture or its size is past the limit.
pub(crate) fn picture(
    subject: &Subject<'_>,
    canvas: Canvas,
    spaces: &Spaces,
) -> Option<CFRetained<CGImage>> {
    let context = bitmap(canvas.pixels()?, canvas.scale, spaces)?;
    let context = &*context;
    CGContext::set_line_join(Some(context), CGLineJoin::Round);

    grid(
        context,
        subject.grid,
        gpui::rgb(super::board::GRID_TIME),
        canvas,
    );
    curves(context, subject, canvas);

    CGBitmapContextCreateImage(Some(context))
}

/// Draws each label centered in its share of the plot's width, in one row `LABEL_LINE` tall that
/// reaches `LABELS_MARGIN` past `canvas` on both sides.
pub(crate) fn labels_picture(
    labels: &[(f32, String)],
    canvas: Canvas,
    spaces: &Spaces,
) -> Option<CFRetained<CGImage>> {
    let row = Canvas {
        plot: size(
            canvas.width() + LABELS_MARGIN * 2.0,
            px(crate::chart_axes::LABEL_LINE),
        ),
        lead: Pixels::ZERO,
        scale: canvas.scale,
    };
    let context = bitmap(row.pixels()?, row.scale, spaces)?;
    let context = &*context;
    // The window's own text is smoothed and placed between pixels, and text without either
    // looks fainter beside it.
    CGContext::set_allows_font_smoothing(Some(context), true);
    CGContext::set_should_smooth_fonts(Some(context), true);
    CGContext::set_allows_font_subpixel_positioning(Some(context), true);
    CGContext::set_should_subpixel_position_fonts(Some(context), true);
    CGContext::set_should_subpixel_quantize_fonts(Some(context), false);

    NSGraphicsContext::saveGraphicsState_class();
    let drawing = NSGraphicsContext::graphicsContextWithCGContext_flipped(context, true);
    NSGraphicsContext::setCurrentContext(Some(&drawing));
    for (share, text) in labels.iter().take(64) {
        let center = LABELS_MARGIN + canvas.lead + canvas.plot.width * *share;
        label(text, center, canvas.scale);
    }
    NSGraphicsContext::restoreGraphicsState_class();

    CGBitmapContextCreateImage(Some(context))
}

fn label(text: &str, center: Pixels, scale: f32) {
    let size = CGFloat::from(TIME_LABEL_SIZE);
    let font = NSFont::systemFontOfSize(size);
    let [red, green, blue, opacity] = components(gpui::rgb(TIME_LABEL_COLOR).into());
    let ink = NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, opacity);
    // SAFETY: AppKit exports both names for the life of the process.
    let names = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let values: [&AnyObject; 2] = [&font, &ink];
    let look = NSDictionary::from_slices(&names, &values);
    let text = NSString::from_str(text);
    // SAFETY: The attributes hold a font and a color under their own names.
    let taken = unsafe { text.sizeWithAttributes(Some(&look)) };
    let line = CGFloat::from(crate::chart_axes::LABEL_LINE);
    let above = font.ascender();
    // AppKit rounds the room above a baseline up to a whole point, and the window does not.
    let top = (line - (above - font.descender())) / 2.0 + above - above.ceil();
    // The window rounds a baseline up the screen, to a whole pixel.
    let scale = CGFloat::from(scale);
    let top = (top * scale).floor() / scale;
    let left = CGFloat::from(f32::from(center)) - taken.width / 2.0;
    // SAFETY: As above.
    unsafe { text.drawAtPoint_withAttributes(CGPoint::new(left, top), Some(&look)) };
}

/// A clear bitmap of `width` by `height` pixels to draw into in points, down from its top.
fn bitmap(
    [width, height]: [usize; 2],
    scale: f32,
    spaces: &Spaces,
) -> Option<CFRetained<CGContext>> {
    let layout = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: A null pointer asks Core Graphics to own the pixels.
    let context = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            width,
            height,
            8,
            0,
            Some(&spaces.pixels),
            layout,
        )
    }?;

    // Core Graphics counts up from the bottom, and a plot down from its top.
    let scale = CGFloat::from(scale);
    CGContext::translate_ctm(Some(&context), 0.0, height.to_f64()?);
    CGContext::scale_ctm(Some(&context), scale, -scale);
    CGContext::set_fill_color_space(Some(&context), Some(&spaces.colors));
    CGContext::set_stroke_color_space(Some(&context), Some(&spaces.colors));

    Some(context)
}

fn grid(context: &CGContext, ticks: &[(f32, u64)], ink: gpui::Rgba, canvas: Canvas) {
    fill_color(context, ink.into());
    for (share, _) in ticks.iter().take(64) {
        let left = canvas.lead + canvas.plot.width * *share;
        let line = CGRect::new(
            place(point(left, px(0.0))),
            CGSize::new(
                1.0 / CGFloat::from(canvas.scale),
                CGFloat::from(f32::from(canvas.plot.height)),
            ),
        );
        CGContext::fill_rect(Some(context), line);
    }
}

/// What a picture draws, at the seconds it stands for, so two of the same content differ only in
/// where they lie on the plot.
#[derive(Debug, PartialEq)]
pub(crate) struct Content {
    curves: Vec<(CurveLook, Vec<CurveReading>)>,
    scale: Scale,
    ticks: Vec<u64>,
}

impl Content {
    /// None where a curve's points name no second.
    pub(crate) fn of(subject: &Subject<'_>, canvas: Canvas) -> Option<Self> {
        let mut curves = Vec::new();
        let mut timed = true;
        each_curve(subject, canvas.bounds(), |look, curve| {
            timed = timed && curve.readings.len() == curve.points.len();
            curves.push((look, curve.readings));
        });
        timed.then(|| Self {
            curves,
            scale: subject.scale,
            ticks: subject.grid.iter().map(|&(_, second)| second).collect(),
        })
    }
}

fn each_curve(
    subject: &Subject<'_>,
    bounds: Bounds<Pixels>,
    mut each: impl FnMut(CurveLook, Curve),
) {
    super::prepare_lines_on_axes(
        subject.panel,
        bounds,
        subject.inspection,
        subject.scale,
        |line, values, geometry| {
            let look = CurveLook::of(line, subject.panel);
            subject
                .edge
                .curves(line, subject.panel, values, geometry, |curve| {
                    each(look, curve);
                });
        },
    );
}

/// A curve's look and points.
type Drawn = (CurveLook, Vec<RunPoint>);

fn curves(context: &CGContext, subject: &Subject<'_>, canvas: Canvas) {
    let bounds = canvas.bounds();
    let (layers, lines) = layers_and_lines(subject, bounds);

    stack(context, &layers, bounds.right());
    for (look, points) in &lines {
        match points.as_slice() {
            [] => {}
            [point] => dot(context, *look, point.top),
            points => {
                let outline = trace::outline(*look, points, bounds.right());
                area(context, *look, &outline, &outline);
                stroke(context, *look, &outline);
            }
        }
    }
}

/// The opaque layers of a stack, from the lowest up, and the curves drawn over them.
fn layers_and_lines(subject: &Subject<'_>, bounds: Bounds<Pixels>) -> (Vec<Drawn>, Vec<Drawn>) {
    let mut drawn = Vec::new();
    each_curve(subject, bounds, |look, curve| {
        drawn.push((look, curve.points));
    });
    drawn
        .into_iter()
        .partition(|(look, _)| look.layered && look.opacity >= 1.0)
}

/// Paints the opaque `layers` of a stack, given from the lowest up, from the top one down. Each
/// reaches down to the base of the lowest layer under all of its length, and those under it
/// paint over all but its own share. Core Graphics then follows each edge between two layers
/// once instead of twice, at half the cost.
fn stack(context: &CGContext, layers: &[Drawn], right: Pixels) {
    let outlines: Vec<_> = layers
        .iter()
        .map(|(look, points)| match points.as_slice() {
            [_, _, ..] => trace::outline(*look, points, right),
            points => points.to_vec(),
        })
        .collect();
    let bases = stack_bases(layers);

    for (index, (look, _)) in layers.iter().enumerate().rev() {
        match outlines[index].as_slice() {
            [] => {}
            [point] => dot(context, *look, point.top),
            outline => {
                area(context, *look, outline, &outlines[bases[index]]);
                // In the window's drawing the next layer covers the upper half of this line.
                let half = CurveLook {
                    width: look.width / 2.0,
                    ..*look
                };
                stroke(context, half, outline);
            }
        }
    }
}

/// The index of the layer whose base each of `layers` reaches down to. A layer with none under
/// all of its length reaches its own, since what an App that ended leaves empty stays empty.
fn stack_bases(layers: &[Drawn]) -> Vec<usize> {
    let mut bases: Vec<usize> = Vec::with_capacity(layers.len());
    for (index, (_, points)) in layers.iter().enumerate() {
        let under = (0..index)
            .rev()
            .find(|&lower| stands_on(points, &layers[lower].1));
        bases.push(under.map_or(index, |lower| bases[lower]));
    }

    bases
}

fn stands_on(upper: &[RunPoint], lower: &[RunPoint]) -> bool {
    upper.len() == lower.len()
        && upper
            .iter()
            .zip(lower)
            .all(|(above, below)| above.bottom == below.top)
}

fn dot(context: &CGContext, look: CurveLook, center: Point<Pixels>) {
    let side = CGFloat::from(f32::from(DOT_RADIUS * 2.0));
    fill_color(context, gpui::rgb(look.tint).into());
    CGContext::fill_ellipse_in_rect(
        Some(context),
        CGRect::new(
            place(center - point(DOT_RADIUS, DOT_RADIUS)),
            CGSize::new(side, side),
        ),
    );
}

/// Fills from the top of `outline` down to the bottom of `base`.
fn area(context: &CGContext, look: CurveLook, outline: &[RunPoint], base: &[RunPoint]) {
    if look.opacity <= 0.0 {
        return;
    }

    trail(context, outline.iter().map(|sample| sample.top));
    for sample in base.iter().rev() {
        line_to(context, sample.bottom);
    }
    CGContext::close_path(Some(context));
    fill_color(context, alpha(look.tint, look.opacity).into());
    CGContext::fill_path(Some(context));
}

fn stroke(context: &CGContext, look: CurveLook, outline: &[RunPoint]) {
    let color = components(gpui::rgb(look.ink).into());
    // SAFETY: The stroke's color space has three components, and an opacity follows them.
    unsafe { CGContext::set_stroke_color(Some(context), color.as_ptr()) };
    CGContext::set_line_width(Some(context), CGFloat::from(look.width));

    trail(context, outline.iter().map(|sample| sample.top));
    CGContext::stroke_path(Some(context));
}

/// Starts a path through `points`.
fn trail(context: &CGContext, mut points: impl Iterator<Item = Point<Pixels>>) {
    CGContext::begin_path(Some(context));
    if let Some(first) = points.next() {
        let first = place(first);
        CGContext::move_to_point(Some(context), first.x, first.y);
    }
    for next in points {
        line_to(context, next);
    }
}

fn line_to(context: &CGContext, next: Point<Pixels>) {
    let next = place(next);
    CGContext::add_line_to_point(Some(context), next.x, next.y);
}

fn fill_color(context: &CGContext, color: Hsla) {
    let color = components(color);
    // SAFETY: The fill's color space has three components, and an opacity follows them.
    unsafe { CGContext::set_fill_color(Some(context), color.as_ptr()) };
}

fn components(color: Hsla) -> [CGFloat; 4] {
    let color = gpui::Rgba::from(color);
    [color.r, color.g, color.b, color.a].map(CGFloat::from)
}

fn place(position: Point<Pixels>) -> CGPoint {
    CGPoint::new(
        CGFloat::from(f32::from(position.x)),
        CGFloat::from(f32::from(position.y)),
    )
}

#[cfg(test)]
#[path = "charts_picture_tests.rs"]
mod tests;
