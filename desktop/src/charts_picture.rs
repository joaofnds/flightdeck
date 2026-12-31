//! A chart's plot as pictures of a stretch of time. Core Graphics draws them where each second has
//! one place, so a chart moves by moving its pictures and one drawn again for a new reading looks
//! as it did wherever nothing changed. The window's own drawing and the layers macOS moves both
//! show these pictures, so a chart looks the same whichever of the two shows it.
use std::ops::Range;
use std::sync::Arc;

use gpui::{Hsla, Pixels, Point, px};
use num_traits::ToPrimitive;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSGraphicsContext,
    NSStringDrawing,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGBitmapContextGetBytesPerRow,
    CGBitmapContextGetData, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGLineJoin,
};
use objc2_foundation::{NSDictionary, NSString};
use recording_files::read::on_threads;

use super::content::{Content, Fill, Name, Trace};
use super::converter::{Converter, PIXEL_BYTES, Rows};
use super::kept::kept_until;
use super::{CURVE_WIDTH_MIN, CurveLook, RunPoint, alpha, board, trace};
use crate::chart_axes::{LABEL_LINE, TIME_LABEL_COLOR, TIME_LABEL_SIZE};

/// The heights at which the line between a layer of a stack and the next grows stronger. Lines
/// between thinner ones take more room than the layers do, and one that came whole at one height
/// broke into dashes along a layer that stayed close to it.
const PARTED_HEIGHTS: [f32; 4] = [2.0, 2.75, 3.5, 4.25];
/// How opaque that line is where it reaches none of those heights, one of them and so on.
const PARTED_OPACITIES: [f32; PARTED_HEIGHTS.len() + 1] = [0.0, 0.25, 0.5, 0.75, 1.0];
/// The widest and tallest a picture gets, in pixels, which is Metal's own limit for a layer.
const PICTURE_PIXELS_MAX: usize = 16_384;
/// About how many pixels of a plot one thread draws. The largest graph of a window has some
/// 600,000 and the others up to 130,000, which take 1 to 5 ms on an M5 Pro.
const BAND_PIXELS: usize = 1 << 17;
/// The most a line reaches past the points it is drawn through.
const STROKE_REACH: Pixels = px(2.0);

/// The color spaces of a picture.
pub(crate) struct Spaces {
    pub drawing: DrawingSpaces,
    converter: Converter,
}

/// The color spaces a picture is drawn in, which any thread may draw with.
#[derive(Clone)]
pub(crate) struct DrawingSpaces {
    /// What the app's own colors are given in, as macOS reads those of the window's own drawing.
    colors: CFRetained<CGColorSpace>,
    /// What the picture's pixels are in. In the screen's own space macOS shows those of a layer as
    /// they are, and in any other it converts each of them first.
    pixels: CFRetained<CGColorSpace>,
}

impl Spaces {
    /// None where macOS has no way from `pixels` to `colors`.
    pub(crate) fn new(
        colors: CFRetained<CGColorSpace>,
        pixels: CFRetained<CGColorSpace>,
    ) -> Option<Self> {
        let converter = Converter::new(&pixels, &colors)?;
        Some(Self {
            drawing: DrawingSpaces { colors, pixels },
            converter,
        })
    }
}

/// A picture as a layer takes it.
pub(crate) type LayerPicture = CFRetained<CGImage>;
/// A picture as the window's own drawing takes it.
pub(crate) type WindowPicture = Arc<gpui::RenderImage>;

/// A picture that was drawn, which can be handed to a layer or to the window's own drawing.
pub(crate) struct Bitmap {
    context: CFRetained<CGContext>,
    pub width: usize,
    pub height: usize,
}

// SAFETY: The bitmap owns its context alone, and Core Graphics ties none to the thread that made
// it, so the thread that holds the bitmap is the only one that draws into it or reads it.
unsafe impl Send for Bitmap {}

/// What a plot showed and its picture, from which its next picture keeps what stays.
pub(crate) type Print<'a> = (&'a Content, &'a Bitmap);

impl Bitmap {
    /// A clear bitmap of `width` by `height` pixels to draw into in points, down from its top. None
    /// where macOS gives no memory for it or its size is past the limit.
    fn new([width, height]: [usize; 2], scale: f32, spaces: &DrawingSpaces) -> Option<Self> {
        let fits = 1..=PICTURE_PIXELS_MAX;
        if !fits.contains(&width) || !fits.contains(&height) {
            return None;
        }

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
        Some(Self {
            context,
            width,
            height,
        })
    }

    /// Takes its `columns` from `other`, where the first of them is column `first`.
    fn take(&mut self, columns: &Range<usize>, (other, first): (&Self, usize)) {
        assert_eq!(self.height, other.height);
        assert!(columns.end <= self.width);
        assert!(first + columns.len() <= other.width);
        let [to, from] = [&*self, other].map(|bitmap| {
            let stride = CGBitmapContextGetBytesPerRow(Some(&bitmap.context));
            assert!(stride >= bitmap.width * PIXEL_BYTES);
            let data = CGBitmapContextGetData(Some(&bitmap.context)).cast::<u8>();
            assert!(!data.is_null());
            (data, stride)
        });
        // SAFETY: Each context owns this many bytes and they are two, and nothing else reads or
        // draws into either while they are copied.
        let (to_rows, from_rows) = unsafe {
            (
                std::slice::from_raw_parts_mut(to.0, to.1 * self.height),
                std::slice::from_raw_parts(from.0, from.1 * other.height),
            )
        };
        let rows = to_rows.chunks_exact_mut(to.1);
        for (to, from) in rows.zip(from_rows.chunks_exact(from.1)) {
            let to = &mut to[columns.start * PIXEL_BYTES..columns.end * PIXEL_BYTES];
            to.copy_from_slice(&from[first * PIXEL_BYTES..][..to.len()]);
        }
    }

    /// The picture as a layer takes it, none where macOS has no memory for it.
    pub(crate) fn layer_picture(&self) -> Option<LayerPicture> {
        CGBitmapContextCreateImage(Some(&self.context))
    }

    /// The picture as the window's own drawing takes it, none where macOS cannot convert it. It was
    /// drawn in `spaces`.
    pub(crate) fn window_picture(&self, spaces: &Spaces) -> Option<WindowPicture> {
        let stride = CGBitmapContextGetBytesPerRow(Some(&self.context));
        let data = CGBitmapContextGetData(Some(&self.context)).cast::<u8>();
        assert!(!data.is_null());
        // SAFETY: The context owns this many bytes, and nothing draws into it while they are read.
        let bytes = unsafe { std::slice::from_raw_parts(data, stride * self.height) };
        let pixels = spaces.converter.window_pixels(&Rows {
            bytes,
            stride,
            width: self.width,
            height: self.height,
        })?;

        let (width, height) = (u32::try_from(self.width), u32::try_from(self.height));
        let buffer = image::RgbaImage::from_raw(width.ok()?, height.ok()?, pixels)?;
        let image = gpui::RenderImage::new(vec![image::Frame::new(buffer)]);
        Some(Arc::new(image))
    }
}

/// Draws `shown` over its strip, but for what `last` holds of it.
pub(crate) fn plot_picture(
    shown: &Content,
    last: Option<Print<'_>>,
    spaces: &DrawingSpaces,
) -> Option<Bitmap> {
    let strip = shown.strip;
    let [width, height] = strip.pixels(strip.height)?;
    let kept = last.and_then(|last| plot_picture_kept(shown, last));
    let Some((last, (shift, until))) = kept else {
        let bands = (width * height).div_ceil(BAND_PIXELS);
        return plot_picture_banded(shown, bands, spaces);
    };

    let mut bitmap = Bitmap::new([width, height], strip.scale, spaces)?;
    bitmap.take(&(0..until), (last, shift));
    let curves = Curves::of(shown, px(until.to_f32()? / strip.scale));
    columns_draw(&bitmap.context, (shown, &curves), &(until..width))?;
    Some(bitmap)
}

/// Draws all of `shown` in `bands` side by side, each on a thread of its own, since Core Graphics
/// fills the layers of a stack one after another on one core.
fn plot_picture_banded(shown: &Content, bands: usize, spaces: &DrawingSpaces) -> Option<Bitmap> {
    let strip = shown.strip;
    let [width, height] = strip.pixels(strip.height)?;
    let bands = bands.clamp(1, width);
    let columns = |band: usize| band * width / bands..(band + 1) * width / bands; // floors
    let curves = Curves::of(shown, Pixels::ZERO);
    let drawn = on_threads(bands, |band| {
        let columns = columns(band);
        let bitmap = Bitmap::new([columns.len(), height], strip.scale, spaces)?;
        let left = columns.start.to_f64()? / f64::from(strip.scale);
        CGContext::translate_ctm(Some(&bitmap.context), -left, 0.0);
        columns_draw(&bitmap.context, (shown, &curves), &columns)?;
        Some(bitmap)
    });

    let mut bitmap = Bitmap::new([width, height], strip.scale, spaces)?;
    for (band, drawn) in drawn.into_iter().enumerate() {
        bitmap.take(&columns(band), (&drawn?, 0));
    }
    Some(bitmap)
}

/// Draws the pixel `columns` of `shown` and its `curves`, none where they pass what a float holds.
fn columns_draw(
    context: &CGContext,
    (shown, curves): (&Content, &Curves),
    columns: &Range<usize>,
) -> Option<()> {
    let strip = shown.strip;
    let left = columns.start.to_f32()? / strip.scale;
    let right = columns.end.to_f32()? / strip.scale;
    let tall = CGFloat::from(f32::from(strip.height));
    let across = |left: f32, right: f32| {
        CGRect::new(
            CGPoint::new(CGFloat::from(left), 0.0),
            CGSize::new(CGFloat::from((right - left).max(0.0)), tall),
        )
    };

    CGContext::set_line_join(Some(context), CGLineJoin::Round);
    CGContext::clip_to_rect(Some(context), across(left, right));
    grid(context, shown);
    let read = f32::from(strip.x(shown.read));
    CGContext::clip_to_rect(Some(context), across(0.0, read));
    for fill in &shown.fills {
        rectangle(context, fill);
    }
    curves.draw(context, &(px(left)..px(right)));
    Some(())
}

/// Whether a picture of `shown` keeps a part of `last`.
pub(crate) fn plot_keeps(shown: &Content, last: Print<'_>) -> bool {
    plot_picture_kept(shown, last).is_some()
}

/// The picture of `last`, how far right in it the first column of a picture of `shown` stands, and
/// how many columns from there on both have alike. None where they have none.
fn plot_picture_kept<'a>(
    shown: &Content,
    (last, picture): Print<'a>,
) -> Option<(&'a Bitmap, (usize, usize))> {
    let strip = shown.strip;
    let until = kept_until(last, shown)?;
    // A curve of one short reading is widened back past the second the reading starts at.
    let from = strip.x(until) - CURVE_WIDTH_MIN - STROKE_REACH;
    let from = f32::from(from) * strip.scale;
    let columns = from.floor().to_usize().filter(|columns| *columns > 0)?;
    let shift = (strip.origin() - last.strip.origin()).to_usize()?;
    Some((picture, (shift, columns)))
}

/// Draws a time under a plot, as wide as it is.
pub(crate) fn label_picture(label: &str, scale: f32, spaces: &DrawingSpaces) -> Option<Bitmap> {
    let look = Lettering::new(TIME_LABEL_SIZE, TIME_LABEL_COLOR);
    word_picture((label, &look), px(LABEL_LINE), (scale, spaces))
}

/// Draws the name of a state, as wide as it is.
pub(crate) fn name_picture(name: &Name, scale: f32, spaces: &DrawingSpaces) -> Option<Bitmap> {
    let look = Lettering::new(super::states::NAME_SIZE, name.ink);
    word_picture(
        (name.word, &look),
        px(super::states::NAME_LINE),
        (scale, spaces),
    )
}

fn word_picture(
    (word, look): (&str, &Lettering),
    line: Pixels,
    (scale, spaces): (f32, &DrawingSpaces),
) -> Option<Bitmap> {
    let sides = [look.width(word), line];
    let sides = sides.map(|side| (f32::from(side) * scale).ceil().to_usize());
    let bitmap = Bitmap::new([sides[0]?, sides[1]?], scale, spaces)?;
    text(&bitmap.context, || {
        look.draw(word, Pixels::ZERO, (line, scale));
    });
    Some(bitmap)
}

/// How wide `word` stands as the name of a state.
pub(super) fn name_width(word: &str) -> Pixels {
    Lettering::new(super::states::NAME_SIZE, 0).width(word)
}

/// Lets `draw` draw text into `context` as the window draws its own.
fn text(context: &CGContext, draw: impl FnOnce()) {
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
    draw();
    NSGraphicsContext::restoreGraphicsState_class();
}

/// The system's font at a size and in a color.
struct Lettering {
    font: objc2::rc::Retained<NSFont>,
    look: objc2::rc::Retained<NSDictionary<NSString, AnyObject>>,
}

impl Lettering {
    fn new(size: f32, ink: u32) -> Self {
        let font = NSFont::systemFontOfSize(CGFloat::from(size));
        let [red, green, blue, opacity] = components(gpui::rgb(ink).into());
        let ink = NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, opacity);
        // SAFETY: AppKit exports both names for the life of the process.
        let names = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
        let values: [&AnyObject; 2] = [&font, &ink];
        let look = NSDictionary::from_slices(&names, &values);
        Self { font, look }
    }

    fn width(&self, text: &str) -> Pixels {
        // SAFETY: The attributes hold a font and a color under their own names.
        let taken = unsafe { NSString::from_str(text).sizeWithAttributes(Some(&self.look)) };
        px(taken.width.to_f32().unwrap_or(f32::MAX))
    }

    /// Draws `text` from `left` on, in the middle of a line `line` tall.
    fn draw(&self, text: &str, left: Pixels, (line, scale): (Pixels, f32)) {
        let above = self.font.ascender();
        let line = CGFloat::from(f32::from(line));
        // AppKit rounds the room above a baseline up to a whole point, and the window does not.
        let top = (line - (above - self.font.descender())) / 2.0 + above - above.ceil();
        // The window rounds a baseline up the screen, to a whole pixel.
        let scale = CGFloat::from(scale);
        let top = (top * scale).floor() / scale;
        let place = CGPoint::new(CGFloat::from(f32::from(left)), top);
        // SAFETY: The attributes hold a font and a color under their own names.
        unsafe { NSString::from_str(text).drawAtPoint_withAttributes(place, Some(&self.look)) };
    }
}

/// The lines of the values' scale across the picture, and those of the times down it.
fn grid(context: &CGContext, shown: &Content) {
    let strip = shown.strip;
    let hairline = 1.0 / CGFloat::from(strip.scale);
    let whole = CGFloat::from(f32::from(strip.width()));
    for (height, ink) in &shown.rules {
        fill_color(context, gpui::rgb(*ink).into());
        let line = CGRect::new(
            CGPoint::new(0.0, strip.whole_pixel(*height)),
            CGSize::new(whole, hairline),
        );
        CGContext::fill_rect(Some(context), line);
    }

    fill_color(context, gpui::rgb(board::GRID_TIME).into());
    for second in &shown.ticks {
        let line = CGRect::new(
            CGPoint::new(strip.whole_pixel(strip.x(*second)), 0.0),
            CGSize::new(hairline, CGFloat::from(f32::from(strip.height))),
        );
        CGContext::fill_rect(Some(context), line);
    }
}

fn rectangle(context: &CGContext, fill: &Fill) {
    fill_color(context, gpui::rgb(fill.color).into());
    let (left, right) = (f32::from(fill.across.start), f32::from(fill.across.end));
    let (top, bottom) = (f32::from(fill.down.start), f32::from(fill.down.end));
    let area = CGRect::new(
        CGPoint::new(CGFloat::from(left), CGFloat::from(top)),
        CGSize::new(
            CGFloat::from((right - left).max(0.0)),
            CGFloat::from((bottom - top).max(0.0)),
        ),
    );
    CGContext::fill_rect(Some(context), area);
}

/// A curve's look and points.
type Drawn = (CurveLook, Vec<RunPoint>);

/// The curves of a plot, with what each layer of a stack shares with those around it over all of
/// its length, so every band of a picture draws it alike.
struct Curves {
    /// The opaque layers of a stack, from the lowest up.
    layers: Vec<Layer>,
    lines: Vec<Drawn>,
}

/// One layer of a stack.
struct Layer {
    look: CurveLook,
    outline: Vec<RunPoint>,
    /// The layer whose base it reaches down to.
    base: usize,
    parted: Vec<Parted>,
}

/// A line that parts a layer of a stack from the one above it.
struct Parted {
    /// The points of the layer's outline it runs along.
    points: Range<usize>,
    /// How many of `PARTED_HEIGHTS` the layer reaches there.
    strength: usize,
}

impl Curves {
    /// Those of `shown` right of `from`.
    fn of(shown: &Content, from: Pixels) -> Self {
        let before = |point: &RunPoint| point.top.x + STROKE_REACH < from;
        let drawn = |trace: &Trace| {
            let mut points = trace.points(shown);
            points.last().filter(|last| !before(last))?;
            // The curve into the first point that shows bends by the two before it.
            let cut = points.partition_point(before).saturating_sub(2);
            points.drain(..cut);
            Some((trace.look, points))
        };
        let (layers, lines): (Vec<Drawn>, Vec<Drawn>) = shown
            .traces
            .iter()
            .filter_map(drawn)
            .partition(|(look, _)| look.is_layer());

        let outlined = |(look, points): Drawn| (look, trace::outline(look, &points, shown.bend));
        Self {
            layers: stack(&layers, shown.bend),
            lines: lines.into_iter().map(outlined).collect(),
        }
    }

    /// Draws what of them lies between the left and the right of `view`.
    ///
    /// It paints the layers of a stack from the top one down. Each reaches down to the base of the
    /// lowest layer under all of its length, and those under it paint over all but its own share.
    /// Core Graphics then follows each edge between two layers once instead of twice, at half the
    /// cost.
    fn draw(&self, context: &CGContext, view: &Range<Pixels>) {
        for layer in self.layers.iter().rev() {
            let base = &self.layers[layer.base].outline;
            let shown = within(&layer.outline, view);
            area(context, layer.look, shown, within(base, view));
            // The next layer would cover the upper half of a line of its whole width.
            let half = CurveLook {
                width: layer.look.width / 2.0,
                ..layer.look
            };
            for line in &layer.parted {
                let shown = within(&layer.outline[line.points.clone()], view);
                stroke(context, half, PARTED_OPACITIES[line.strength], shown);
            }
        }
        for (look, outline) in &self.lines {
            let outline = within(outline, view);
            area(context, *look, outline, outline);
            stroke(context, *look, 1.0, outline);
        }
    }
}

/// The points of `outline` whose line reaches into `view`, with one past each side of it, so what
/// shows ends nowhere inside.
fn within<'a>(outline: &'a [RunPoint], view: &Range<Pixels>) -> &'a [RunPoint] {
    let first = outline.partition_point(|point| point.top.x + STROKE_REACH < view.start);
    let end = outline.partition_point(|point| point.top.x - STROKE_REACH <= view.end);
    &outline[first.saturating_sub(1)..(end + 1).min(outline.len())]
}

/// The stack of `layers`, given from the lowest up.
fn stack(layers: &[Drawn], bend: trace::Bend) -> Vec<Layer> {
    // An App out of view keeps its layer, which has no height there.
    let layers = layers.iter();
    let layers: Vec<&Drawn> = layers
        .filter(|(_, points)| points.iter().any(|point| tall(point) > px(0.0)))
        .collect();
    let outlines: Vec<_> = layers
        .iter()
        .map(|(look, points)| trace::outline(*look, points, bend))
        .collect();
    let bases = stack_bases(&layers);

    let stack = layers.iter().zip(outlines.into_iter().zip(bases));
    let stack = stack.map(|((look, _), (outline, base))| Layer {
        look: *look,
        parted: stack_parted(&outline),
        outline,
        base,
    });
    stack.collect()
}

fn tall(point: &RunPoint) -> Pixels {
    point.bottom.y - point.top.y
}

/// The lines that part the layer of `outline` from what stands on it, each as strong as the layer
/// is tall there.
fn stack_parted(outline: &[RunPoint]) -> Vec<Parted> {
    let strength = |index: usize| parted_strength(tall(&outline[index]));
    let mut lines: Vec<Parted> = Vec::new();
    for index in 1..outline.len() {
        let strength = strength(index - 1).min(strength(index));
        if strength == 0 {
            continue;
        }
        match lines.last_mut() {
            Some(line) if line.points.end == index && line.strength == strength => {
                line.points.end += 1;
            }
            _ => lines.push(Parted {
                points: index - 1..index + 1,
                strength,
            }),
        }
    }
    lines
}

/// How many of `PARTED_HEIGHTS` a layer as tall as `height` reaches.
fn parted_strength(height: Pixels) -> usize {
    PARTED_HEIGHTS.partition_point(|least| height >= px(*least))
}

/// The index of the layer whose base each of `layers` reaches down to. A layer with none under
/// all of its length reaches its own, since what an App that ended leaves empty stays empty.
fn stack_bases(layers: &[&Drawn]) -> Vec<usize> {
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

fn stroke(context: &CGContext, look: CurveLook, opacity: f32, outline: &[RunPoint]) {
    let color = components(alpha(look.ink, opacity).into());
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
pub(crate) mod tests;
