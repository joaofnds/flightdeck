//! Conversions between the integer types the crate counts in. A `usize` holds a `u32` and a
//! `u64` holds a `usize` on every 64-bit Mac, and the format's bounds keep every count, index and
//! offset the crate writes within a `u32`, so each conversion here asserts rather than make up a
//! value where it would fail. A value read from a file is converted with a checked conversion
//! that refuses it instead, since a file's bytes are not the code's to assert.

const _: () = assert!(size_of::<u32>() <= size_of::<usize>());
const _: () = assert!(size_of::<usize>() == size_of::<u64>());

/// Widens `value`, which a `usize` holds on every 64-bit Mac.
#[must_use]
pub(crate) fn usize_from_u32(value: u32) -> usize {
    match usize::try_from(value) {
        Ok(widened) => widened,
        Err(error) => unreachable!("{error}"),
    }
}

/// Widens `value`, which a `u64` holds on every 64-bit Mac.
#[must_use]
pub(crate) fn u64_from_usize(value: usize) -> u64 {
    match u64::try_from(value) {
        Ok(widened) => widened,
        Err(error) => unreachable!("{error}"),
    }
}

/// Narrows `value`, a count, index or offset the code computed within the format's bounds,
/// every one of which a `u32` holds.
#[must_use]
pub(crate) fn u32_from_usize(value: usize) -> u32 {
    match u32::try_from(value) {
        Ok(narrowed) => narrowed,
        Err(error) => unreachable!("{value} passes the format's bounds: {error}"),
    }
}

/// Narrows `value`, an index the code computed below a bound a `u16` holds.
#[must_use]
pub(crate) fn u16_from_usize(value: usize) -> u16 {
    match u16::try_from(value) {
        Ok(narrowed) => narrowed,
        Err(error) => unreachable!("{value} passes its bound: {error}"),
    }
}

/// Converts `value`, which a `usize` holds on every 64-bit Mac.
#[must_use]
pub(crate) fn usize_from_u64(value: u64) -> usize {
    match usize::try_from(value) {
        Ok(converted) => converted,
        Err(error) => unreachable!("{error}"),
    }
}

/// Narrows `value`, a count, index or offset the code computed within the format's bounds,
/// every one of which a `u32` holds.
#[must_use]
pub(crate) fn u32_from_u64(value: u64) -> u32 {
    match u32::try_from(value) {
        Ok(narrowed) => narrowed,
        Err(error) => unreachable!("{value} passes the format's bounds: {error}"),
    }
}

/// The float nearest `value`, rounded where its magnitude passes 2^53, without a cast.
#[must_use]
pub(crate) fn f64_from_i64(value: i64) -> f64 {
    let magnitude = f64_from_u64(value.unsigned_abs());
    if value < 0 { -magnitude } else { magnitude }
}

/// The float nearest `value`, rounded where it passes 2^53, as the viewer's `number` converts a
/// count without a cast.
#[must_use]
pub(crate) fn f64_from_u64(value: u64) -> f64 {
    let bytes = value.to_le_bytes();
    let low = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let high = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}
