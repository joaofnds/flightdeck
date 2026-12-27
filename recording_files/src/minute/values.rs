//! How a column of readings becomes codes (docs/recording-format.md, A column's codes). The column
//! says how it does, so a reader needs no list of the steps the recorder used, and a file sealed
//! from readings kept to no step still holds every digit of them.
use std::io;

use crate::Refusal;
use crate::convert::{f64_from_u64, u16_from_usize, usize_from_u64};
use crate::machine::{Kind, detail, machine_reading};
use crate::sparse::Codes;
use crate::steps::{SOME, machine_step};
use crate::varint::{zigzag, zigzag_decode};

#[cfg(test)]
mod tests;

/// The steps of a degree a column of temperatures counts in.
const TENTHS: f32 = 10.0;
/// The first of the integers a float stands one apart from the next at, whose last bits so hold a
/// smaller one added to it.
const WHOLES: f64 = 4_503_599_627_370_496.0;
/// The most tenths a column holds, which an `f32` keeps apart.
const TENTHS_MAX: u64 = 1 << 24;

/// How a column keeps its values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layout {
    /// Each value in steps: 0 for none, 1 for `SOME` and one more than its steps for any other.
    /// Where the step is one, the value as it is.
    Steps(i64),
    /// Each value as its change in steps from its owner's value before it.
    Changes(i64),
    /// Each float, a tenth of a degree the narrower float holds, as its change in tenths.
    Tenths,
    /// The same of the bits of the narrower float, one more than its tenths, and 0 for the
    /// reading that was not available, which holds -1.
    TenthsBits,
}

impl Layout {
    /// The layout of a counter's `values`, or of an amount's that ranks as one, each kept to
    /// `step` where all of them are.
    pub(super) fn of_counter(step: i64, values: impl Iterator<Item = i64>) -> Self {
        let mut held = true;
        for value in values {
            held &= value >= 0 && (value == SOME || value.strict_rem(step) == 0);
        }
        Self::Steps(if held { step } else { 1 })
    }

    /// The layout of a gauge's `values`, each kept to `step` where all of them are.
    pub(super) fn of_gauge(step: i64, values: impl Iterator<Item = i64>) -> Self {
        let mut held = true;
        for value in values {
            held &= value.strict_rem(step) == 0;
        }
        Self::Changes(if held { step } else { 1 })
    }

    /// The layout of whole-Mac `values` of reading `reading`.
    pub(super) fn of_machine(reading: u16, values: impl Iterator<Item = i64> + Clone) -> Self {
        let step = machine_step(reading);
        // A reading that is no measurement of its own, such as a state, holds as a gauge does.
        match machine_reading(reading).map_or(Kind::Gauge, |reading| reading.kind) {
            Kind::Counter => Self::of_counter(step, values),
            Kind::Gauge
                if reading == detail::TEMPERATURE_CELSIUS
                    && values.clone().all(|value| tenths_of_bits(value).is_some()) =>
            {
                Self::TenthsBits
            }
            Kind::Gauge => Self::of_gauge(step, values),
            Kind::Float if values.clone().all(|value| tenths_of(value).is_some()) => Self::Tenths,
            Kind::Float => {
                // A float widened from a narrower one ends in zero bits, and so does a load, which
                // macOS counts in 2048ths.
                let held = values.fold(0, |held, value| held | value);
                Self::Changes(1_i64.strict_shl(held.trailing_zeros().min(62)))
            }
        }
    }

    fn codes(self) -> [u64; 2] {
        match self {
            Self::Steps(step) => [0, step.cast_unsigned()],
            Self::Changes(step) => [1, step.cast_unsigned()],
            Self::Tenths => [2, 0],
            Self::TenthsBits => [3, 0],
        }
    }

    fn of_codes([layout, step]: [u64; 2]) -> Result<Self, Refusal> {
        let step = i64::try_from(step).map_err(|_| Refusal)?;
        match layout {
            0 if step > 0 => Ok(Self::Steps(step)),
            1 if step > 0 => Ok(Self::Changes(step)),
            2 if step == 0 => Ok(Self::Tenths),
            3 if step == 0 => Ok(Self::TenthsBits),
            _ => Err(Refusal),
        }
    }
}

/// Turns a column's values into its codes in their order.
pub(super) struct ValuesWriter {
    layout: Layout,
    before: u64,
}

impl ValuesWriter {
    /// Hands `push` the codes that say how the column keeps its values, which come before them.
    pub(super) fn new(
        layout: Layout,
        push: &mut dyn FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Self> {
        for code in layout.codes() {
            push(code)?;
        }
        Ok(Self { layout, before: 0 })
    }

    /// Starts the values of another owner, whose first change is from zero.
    pub(super) fn owner(&mut self) {
        self.before = 0;
    }

    /// The code of `value`, one of those the layout was made for. Refuses any other, which a pass
    /// over a file that changed since hands out.
    pub(super) fn code(&mut self, value: i64) -> Result<u64, Refusal> {
        let counted = match self.layout {
            Layout::Steps(1) => return Ok(value.cast_unsigned()),
            Layout::Steps(_) if value == 0 => return Ok(0),
            Layout::Steps(_) if value == SOME => return Ok(1),
            Layout::Steps(step) => {
                if value < 0 || value.strict_rem(step) != 0 {
                    return Err(Refusal);
                }
                return Ok(value.strict_div(step).strict_add(1).cast_unsigned());
            }
            Layout::Changes(step) => {
                if value.strict_rem(step) != 0 {
                    return Err(Refusal);
                }
                value.strict_div(step).cast_unsigned()
            }
            Layout::Tenths => tenths_of(value).ok_or(Refusal)?,
            Layout::TenthsBits => tenths_of_bits(value).ok_or(Refusal)?,
        };
        let change = counted.wrapping_sub(self.before).cast_signed();
        self.before = counted;
        Ok(zigzag(change))
    }
}

/// Turns a column's codes back into its values in their order.
#[derive(Clone)]
pub(super) struct ValuesReader {
    layout: Layout,
    before: u64,
}

impl ValuesReader {
    pub(super) fn read(codes: &mut Codes<'_>) -> Result<Self, Refusal> {
        let layout = Layout::of_codes([codes.next()?, codes.next()?])?;
        Ok(Self { layout, before: 0 })
    }

    /// Starts the values of another owner.
    pub(super) fn owner(&mut self) {
        self.before = 0;
    }

    /// The value of `code`. Refuses one past what the layout's values reach.
    #[inline]
    pub(super) fn value(&mut self, code: u64) -> Result<i64, Refusal> {
        let step = match self.layout {
            Layout::Steps(1) => return Ok(code.cast_signed()),
            Layout::Steps(_) if code < 2 => return Ok(code.cast_signed()),
            Layout::Steps(step) => {
                let steps = i64::try_from(code.strict_sub(1)).map_err(|_| Refusal)?;
                return steps.checked_mul(step).ok_or(Refusal);
            }
            Layout::Changes(step) => Some(step),
            Layout::Tenths | Layout::TenthsBits => None,
        };
        let counted = self
            .before
            .wrapping_add(zigzag_decode(code).cast_unsigned());
        self.before = counted;
        if let Some(step) = step {
            return counted.cast_signed().checked_mul(step).ok_or(Refusal);
        }
        if counted > TENTHS_MAX {
            return Err(Refusal);
        }
        Ok(match self.layout {
            Layout::TenthsBits if counted == 0 => -1,
            Layout::TenthsBits => i64::from(celsius_of(counted.strict_sub(1)).to_bits()),
            Layout::Steps(_) | Layout::Changes(_) | Layout::Tenths => {
                f64::from(celsius_of(counted)).to_bits().cast_signed()
            }
        })
    }
}

/// The float of `tenths` tenths of a degree, rounded as the recorder rounds one.
fn celsius_of(tenths: u64) -> f32 {
    assert!(tenths <= TENTHS_MAX);
    // An f32 holds every integer up to `TENTHS_MAX`, and a u16 each half of one.
    let [high, low] = [tenths.strict_shr(16), tenths & 0xFFFF]
        .map(|half| f32::from(u16_from_usize(usize_from_u64(half))));
    (high * 65_536.0 + low) / TENTHS
}

/// The tenths of a degree the float whose bits are `value` stands for, none where it is not the
/// float the recorder keeps of any.
fn tenths_of(value: i64) -> Option<u64> {
    let celsius = f64::from_bits(value.cast_unsigned());
    if !(0.0..=f64_from_u64(TENTHS_MAX) / f64::from(TENTHS)).contains(&celsius) {
        return None;
    }
    let wholes = celsius * f64::from(TENTHS) + WHOLES;
    let tenths = wholes.to_bits().strict_sub(WHOLES.to_bits());
    let kept = f64::from(celsius_of(tenths)).to_bits();
    (tenths <= TENTHS_MAX && kept == value.cast_unsigned()).then_some(tenths)
}

/// One more than the tenths of a degree the narrower float whose bits are `value` stands for, and
/// 0 for -1.
fn tenths_of_bits(value: i64) -> Option<u64> {
    if value == -1 {
        return Some(0);
    }
    let celsius = f32::from_bits(u32::try_from(value).ok()?);
    let tenths = tenths_of(f64::from(celsius).to_bits().cast_signed())?;
    (tenths < TENTHS_MAX).then(|| tenths.strict_add(1))
}
