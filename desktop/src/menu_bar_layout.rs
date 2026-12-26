//! Where each part of the menu bar's item stands, from what the user chose. It draws nothing.
use collector::files::told::CORES_MAX;

use crate::menu_bar_choice::{Choice, Form, Names, Reading, Spacing, Text, TextSize};
use crate::menu_bar_showing::{Mac, widest};

/// How tall the bars, the rings and the graphs are. macOS leaves an item about 22 points.
pub(crate) const HEIGHT: f64 = 18.0;
/// The room at each end of the item, which macOS lights up with it while it is pressed.
pub(crate) const PADDING: f64 = 6.0;
/// The symbol of an item that shows no reading, which the user still clicks.
pub(crate) const SYMBOL_ALONE: &str = "gauge.with.dots.needle.50percent";
pub(crate) const SYMBOL_ALONE_HEIGHT: f64 = 15.0;
pub(crate) const SYMBOL_HEIGHT: f64 = 13.0;
/// Room for one letter over the other.
const LETTERS_WIDTH: f64 = 6.0;
const BAR_WIDTH: f64 = 8.0;
/// Bars that stand alone need no more to be told apart.
const BAR_WIDTH_ALONE: f64 = 7.0;
/// The bar of one core, and the room to the next.
pub(crate) const CORE_WIDTH: f64 = 2.0;
const CORE_GAP: f64 = 1.0;
/// The warning beside what the item shows, and the room after it.
pub(crate) const MARK_WIDTH: f64 = 16.0;
const MARK_GAP: f64 = 6.0;

/// The parts of the item, from the left, and how wide it is with them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layout {
    pub width: f64,
    pub pieces: Vec<Piece>,
}

/// One part of the item, `left` of its left edge and in the middle of its height.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Piece {
    pub part: Part,
    pub left: f64,
    pub width: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// The three letters of a reading, one over the other.
    Letters(Reading),
    Symbol(Reading),
    /// What stands there while the user shows no reading.
    SymbolAlone,
    Form(Reading, Form),
}

/// How wide macOS draws a text and a symbol.
pub(crate) trait Ruler {
    fn number(&self, text: &str, size: f64, weight: Text) -> f64;
    fn symbol(&self, name: &str, height: f64) -> f64;
}

/// The size of a number the user wants `size` large, which is smaller where two stand one over the
/// other.
pub(crate) const fn number_size(lines: usize, size: TextSize) -> f64 {
    match (lines, size) {
        (1, TextSize::Regular) => 13.0,
        (1, TextSize::Small) => 11.0,
        (_, TextSize::Regular) => 9.0,
        (_, TextSize::Small) => 8.0,
    }
}

/// How far the parts of an item stand apart.
struct Gaps {
    /// From one reading to the next.
    readings: f64,
    /// From one part of a reading to the next.
    parts: f64,
}

impl Gaps {
    fn of(choice: &Choice) -> Self {
        // Nothing but bars reads as one gauge, whose bars stand close.
        if bars_stand_alone(choice) {
            return Self {
                readings: 3.0,
                parts: 3.0,
            };
        }
        match choice.spacing {
            Spacing::Compact => Self {
                readings: 5.0,
                parts: 3.0,
            },
            Spacing::Regular => Self {
                readings: 8.0,
                parts: 4.0,
            },
        }
    }
}

fn bars_stand_alone(choice: &Choice) -> bool {
    let bars = choice.shown().all(|one| one.forms() == [Form::Bar]);
    choice.names == Names::None && bars
}

impl Layout {
    /// The item that shows `choice` on `mac`, with room for the warning where it is `marked`.
    pub(crate) fn of(choice: &Choice, mac: Mac, marked: bool, ruler: &impl Ruler) -> Self {
        let mut row = Row {
            pieces: Vec::new(),
            right: PADDING,
        };
        if marked {
            row.right += MARK_WIDTH + MARK_GAP;
        }
        let gaps = Gaps::of(choice);
        for (index, one) in choice.shown().enumerate() {
            if index > 0 {
                row.right += gaps.readings;
            }
            let named = match choice.names {
                Names::None => None,
                Names::Letters => Some((Part::Letters(one.reading), LETTERS_WIDTH)),
                Names::Symbols => {
                    let width = ruler.symbol(one.reading.symbol(), SYMBOL_HEIGHT);
                    Some((Part::Symbol(one.reading), width))
                }
            };
            let forms = one.forms().iter().map(|form| {
                let width = match form {
                    Form::Bar if bars_stand_alone(choice) => BAR_WIDTH_ALONE,
                    Form::Bar => BAR_WIDTH,
                    Form::Ring => HEIGHT,
                    Form::Cores => cores_width(mac.cores),
                    Form::Number => {
                        let texts = widest(one, named.is_some(), mac);
                        let size = number_size(one.figure.lines(), choice.text_size);
                        number_width(&texts, size, choice.text, ruler)
                    }
                    Form::Graph => f64::from(choice.graph_width.points()),
                };
                (Part::Form(one.reading, *form), width)
            });
            let parts: Vec<_> = named.clone().into_iter().chain(forms).collect();
            row.push(parts, gaps.parts);
        }
        if row.pieces.is_empty() {
            let width = ruler.symbol(SYMBOL_ALONE, SYMBOL_ALONE_HEIGHT);
            row.push(vec![(Part::SymbolAlone, width)], 0.0);
        }
        Self {
            width: row.right + PADDING,
            pieces: row.pieces,
        }
    }
}

/// How much room a bar for each of `cores` takes, for as many as the recorder tells of.
fn cores_width(cores: u64) -> f64 {
    let told = usize::try_from(cores).unwrap_or(CORES_MAX);
    core_left(told.clamp(1, CORES_MAX)) - CORE_GAP
}

/// How many cores have a bar in `width`.
pub(crate) fn cores_within(width: f64) -> usize {
    let cores = (0..CORES_MAX).take_while(|core| core_left(*core) < width);
    cores.count()
}

/// How far the bar of `core` stands from the first.
pub(crate) fn core_left(core: usize) -> f64 {
    let Ok(core) = u16::try_from(core) else {
        unreachable!("the recorder tells of far fewer cores than {core}");
    };
    f64::from(core) * (CORE_WIDTH + CORE_GAP)
}

/// How wide the widest of `texts` is, written `size` large.
fn number_width(texts: &[String], size: f64, weight: Text, ruler: &impl Ruler) -> f64 {
    let widths = texts.iter().map(|text| ruler.number(text, size, weight));
    // A text drawn into less than its width loses its last digit.
    widths.fold(0.0, f64::max).ceil()
}

/// The parts put down so far.
struct Row {
    pieces: Vec<Piece>,
    /// Where the last one ends.
    right: f64,
}

impl Row {
    fn push(&mut self, parts: Vec<(Part, f64)>, gap: f64) {
        for (index, (part, width)) in parts.into_iter().enumerate() {
            if index > 0 {
                self.right += gap;
            }
            self.pieces.push(Piece {
                part,
                left: self.right,
                width,
            });
            self.right += width;
        }
    }
}

#[cfg(test)]
#[path = "menu_bar_layout_tests.rs"]
mod tests;
