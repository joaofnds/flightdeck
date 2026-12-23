//! WCAG 2.2 contrast checks for the colours the app paints.

use crate::charts::{BLUE, FOCUS_RING, MUTED, ORANGE, TEXT};
use crate::live_board::ink;

/// Text and the parts of a control that carry meaning must reach this ratio (WCAG 1.4.3, 1.4.11
/// at 3:1 for graphics).
pub(crate) const GRAPHIC_RATIO: f64 = 3.0;
/// Text below 18.66 pixels bold or 24 pixels regular must reach this ratio (WCAG 1.4.3).
pub(crate) const TEXT_RATIO: f64 = 4.5;
/// The surfaces the views stand on.
const SURFACES: [(&str, u32); 3] = [
    ("window", ink::WINDOW),
    ("module", ink::MODULE),
    ("raised", ink::RAISED),
];

/// Relative luminance, as WCAG defines it.
pub(crate) fn luminance(color: u32) -> f64 {
    let channel = |shift: u32| {
        let Ok(byte) = u8::try_from((color >> shift) & 0xff) else {
            panic!("A masked channel fits u8");
        };
        let level = f64::from(byte) / 255.0;
        if level <= 0.039_28 {
            level / 12.92
        } else {
            ((level + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

pub(crate) fn contrast(first: u32, second: u32) -> f64 {
    let (high, low) = if luminance(first) >= luminance(second) {
        (luminance(first), luminance(second))
    } else {
        (luminance(second), luminance(first))
    };
    (high + 0.05) / (low + 0.05)
}

/// The colour a `0x` literal writes, where it is 24 bits wide, with or without a zero alpha
/// byte in front. Anything else, such as an `rgba` value, is not a plain fill.
fn hex_literal(after_prefix: &str) -> Option<u32> {
    let digits: String = after_prefix
        .chars()
        .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
        .filter(|c| *c != '_')
        .collect();
    let digits = match digits.len() {
        8 => digits.strip_prefix("00")?,
        _ => digits.as_str(),
    };
    if digits.len() != 6 {
        return None;
    }

    u32::from_str_radix(digits, 16).ok()
}

/// Every plain colour literal on a line that sets a background, as the views paint them.
fn painted_fills() -> Vec<(String, u32)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let Ok(entries) = std::fs::read_dir(&root) else {
        panic!("src is readable");
    };
    let mut fills = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            panic!("a src entry is readable");
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_rust = entry.path().extension().is_some_and(|ext| ext == "rs");
        if !is_rust || name.contains("test") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            panic!("{name} is readable");
        };
        for (number, line) in text.lines().enumerate() {
            if !line.contains(".bg(") {
                continue;
            }
            for literal in line.split("0x").skip(1) {
                if let Some(color) = hex_literal(literal) {
                    fills.push((format!("{name}:{}", number + 1), color));
                }
            }
        }
    }
    fills
}

#[test]
fn a_dashboard_s_text_holds_four_and_a_half_to_one_on_each_surface_it_stands_on() {
    // Goal: every word of a dashboard and of the pages over it can be read.
    // Method: compare each ink of text with the surfaces of the window, a module, a row under the
    // pointer and one selected. No label stands on one selected.
    let surfaces = [ink::WINDOW, ink::MODULE, ink::RAISED];
    let labels = surfaces.map(|surface| (ink::LABEL, surface));
    let text = [ink::TEXT, ink::VALUE].map(|text| (text, ink::SELECTED));
    let values = surfaces.map(|surface| (ink::VALUE, surface));

    for (text, surface) in labels.into_iter().chain(text).chain(values) {
        let ratio = contrast(text, surface);
        assert!(ratio >= TEXT_RATIO, "{text:06x} on {surface:06x}: {ratio}");
    }
}

#[test]
fn text_holds_four_and_a_half_to_one_on_every_fill_a_view_paints() {
    // Goal: no label, value or note the views draw in the two text colours falls below WCAG
    // 1.4.3 on a card, a button, a hovered row or a selected row. Method: read every plain
    // colour literal on a background line of the sources and compare both colours with it.
    let fills = painted_fills();
    assert!(!fills.is_empty());

    for (place, fill) in fills
        .into_iter()
        .chain(SURFACES.map(|(name, fill)| (name.into(), fill)))
    {
        for (name, text) in [("TEXT", TEXT), ("MUTED", MUTED)] {
            let ratio = contrast(text, fill);
            assert!(
                ratio >= TEXT_RATIO,
                "{name} on {fill:06x} at {place} is {ratio:.2}:1"
            );
        }
    }
}

#[test]
fn notices_links_and_the_focus_ring_hold_their_ratios_on_each_surface() {
    // Goal: a warning, a link and the ring around a focused control are seen wherever they stand.
    // Method: compare the two text colors with each surface at the text ratio, and the ring at
    // the ratio of a graphic.
    for (surface, fill) in SURFACES {
        for (name, color) in [("BLUE", BLUE), ("ORANGE", ORANGE)] {
            let ratio = contrast(color, fill);
            assert!(ratio >= TEXT_RATIO, "{name} on {surface} is {ratio:.2}:1");
        }
        assert!(contrast(FOCUS_RING, fill) >= GRAPHIC_RATIO);
    }
}
