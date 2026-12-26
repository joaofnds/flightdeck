//! How the menu bar's item writes: its letters, its numbers and its symbols, and how wide macOS
//! draws each.
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSFont, NSFontAttributeName, NSFontWeight, NSFontWeightBold, NSFontWeightRegular,
    NSFontWeightSemibold, NSImage, NSImageSymbolConfiguration, NSStringDrawing,
};
use objc2_core_foundation::{CFType, CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSDictionary, NSString};
use objc2_quartz_core::{CALayer, CATextLayer, kCAAlignmentCenter, kCAAlignmentLeft};

use crate::live_plot::stage::color;
use crate::menu_bar_choice::Text;
use crate::menu_bar_layout::Ruler;

const LETTERS_SIZE: CGFloat = 7.0;
/// How far the letters of a name stand apart, one over the other.
const LETTERS_PITCH: CGFloat = 6.0;
/// A letter such as M is wider than the room of the others, and may stand out of it a little.
const LETTERS_OUT: CGFloat = 2.0;

/// macOS's own measure of a text and a symbol.
pub(super) struct ScreenRuler;

impl Ruler for ScreenRuler {
    fn number(&self, text: &str, size: f64, weight: Text) -> f64 {
        let font = font_of_numbers(size, weight);
        // SAFETY: AppKit exports the name for the life of the process.
        let name = unsafe { NSFontAttributeName };
        let look = NSDictionary::<_, AnyObject>::from_slices(&[name], &[&*font]);
        // SAFETY: The name asks for a font, which it has.
        unsafe { NSString::from_str(text).sizeWithAttributes(Some(&look)) }.width
    }

    fn symbol(&self, name: &str, height: f64) -> f64 {
        symbol(name, height).map_or(0.0, |symbol| symbol.size().width.ceil())
    }
}

/// The symbol of macOS called `name`, drawn as large as text of `height` points. None on a macOS
/// without it.
pub(super) fn symbol(name: &str, height: f64) -> Option<Retained<NSImage>> {
    let name = NSString::from_str(name);
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None)?;
    let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(
        height,
        weight(Text::Regular),
    );
    image.imageWithSymbolConfiguration(&size)
}

fn weight(text: Text) -> NSFontWeight {
    // SAFETY: AppKit exports the weights for the life of the process.
    unsafe {
        match text {
            Text::Regular => NSFontWeightRegular,
            Text::Bold => NSFontWeightSemibold,
        }
    }
}

/// The font whose digits are all as wide, so that a number stays in its place as it changes.
fn font_of_numbers(size: CGFloat, text: Text) -> Retained<NSFont> {
    NSFont::monospacedDigitSystemFontOfSize_weight(size, weight(text))
}

/// A few lines, as a length counts them.
fn count(lines: usize) -> CGFloat {
    match u16::try_from(lines) {
        Ok(lines) => lines.into(),
        Err(error) => unreachable!("a number has a line or two: {error}"),
    }
}

/// A line of text on a layer of its own.
pub(super) struct Words {
    layer: Retained<CATextLayer>,
    said: String,
    /// The color it is in, none before it has one.
    inked: Option<u32>,
}

impl Words {
    /// A line of a number, which `row` of the `rows` of `room` holds, counted from the top.
    pub(super) fn number(
        parent: &CALayer,
        room: CGRect,
        (row, rows): (usize, usize),
        (size, text): (CGFloat, Text),
    ) -> Self {
        let height = room.size.height / count(rows);
        let middle = room.size.height - height * (count(row) + 0.5);
        let span = (room.origin.x, room.size.width);
        let words = Self::new(
            parent,
            &font_of_numbers(size, text),
            span,
            room.origin.y + middle,
        );
        // SAFETY: QuartzCore exports the name for the life of the process.
        words.layer.setAlignmentMode(unsafe { kCAAlignmentLeft });
        words
    }

    /// The letters of `name`, one over the other in the middle of `room`.
    pub(super) fn letters(parent: &CALayer, room: CGRect, name: &str) -> Vec<Self> {
        // SAFETY: AppKit exports the weight for the life of the process.
        let font = NSFont::systemFontOfSize_weight(LETTERS_SIZE, unsafe { NSFontWeightBold });
        let span = (
            room.origin.x - LETTERS_OUT,
            room.size.width + 2.0 * LETTERS_OUT,
        );
        let mut middle = room.origin.y + room.size.height - LETTERS_PITCH / 2.0;
        let mut letters = Vec::with_capacity(name.len());
        for letter in name.chars() {
            let mut words = Self::new(parent, &font, span, middle);
            // SAFETY: QuartzCore exports the name for the life of the process.
            words.layer.setAlignmentMode(unsafe { kCAAlignmentCenter });
            words.say(&letter.to_string());
            letters.push(words);
            middle -= LETTERS_PITCH;
        }
        letters
    }

    /// An empty line across `span`, its left edge and its width, whose capitals stand around the
    /// height `middle`.
    fn new(parent: &CALayer, font: &NSFont, span: (CGFloat, CGFloat), middle: CGFloat) -> Self {
        let layer = CATextLayer::new();
        let bottom = middle - font.capHeight() / 2.0 + font.descender();
        let height = font.ascender() - font.descender();
        layer.setFrame(CGRect::new(
            CGPoint::new(span.0, bottom),
            CGSize::new(span.1, height),
        ));
        let shared: *const NSFont = font;
        // SAFETY: A text layer takes an NSFont as its font, and retains it.
        unsafe { layer.setFont(Some(&*shared.cast::<CFType>())) };
        layer.setFontSize(font.pointSize());
        parent.addSublayer(&layer);
        Self {
            layer,
            said: String::new(),
            inked: None,
        }
    }

    pub(super) fn say(&mut self, text: &str) {
        if self.said == text {
            return;
        }
        text.clone_into(&mut self.said);
        // SAFETY: A text layer takes a string.
        unsafe { self.layer.setString(Some(&NSString::from_str(text))) };
    }

    /// Has it in the color `paint`. macOS draws a line again for each color it is given.
    pub(super) fn ink(&mut self, paint: u32) {
        if self.inked != Some(paint) {
            self.inked = Some(paint);
            self.layer.setForegroundColor(Some(&color(paint)));
        }
    }

    pub(super) fn remove(self) {
        self.layer.removeFromSuperlayer();
    }

    /// Has macOS draw it for a screen on which a point takes `scale` pixels.
    pub(super) fn scale(&self, scale: CGFloat) {
        self.layer.setContentsScale(scale);
    }
}

#[cfg(test)]
#[path = "menu_bar_letters_tests.rs"]
mod tests;
