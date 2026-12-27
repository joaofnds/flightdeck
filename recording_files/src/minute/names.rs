//! The names of a minute's process groups, from which its Apps and its programs follow
//! (docs/recording-format.md, The names). They come in the order of their Apps' keys, so each
//! shares its start with the one before, as two executables of one bundle do, and a file holds
//! what each does not share.
use std::io;
use std::ops::Range;

use crate::Refusal;
use crate::apps::{AppGrouping, KeyKind, slice};
use crate::bounds::{NAME_BYTES_MAX, PROGRAMS_MAX};
use crate::column::Segments;
use crate::convert::u64_from_usize;
use crate::varint::{Cursor, VARINT_BYTES_MAX, Writer};

#[cfg(test)]
mod tests;

/// The most bytes of one group: its App's kind, then the App's key and the executable's name,
/// each a shared length, a length and its bytes.
const GROUP_BYTES_MAX: usize = 1 + 2 * (2 * VARINT_BYTES_MAX + NAME_BYTES_MAX);

/// Writes the names of the process groups of `grouping`, whose names lie in `text`.
pub(super) fn names_segments(
    grouping: &AppGrouping,
    text: &[u8],
    segments: &mut impl Segments,
) -> io::Result<()> {
    let none = 0..0;
    let (mut key, mut name) = (&none, &none);
    for group in &grouping.groups {
        let app = &grouping.apps[crate::convert::usize_from_u32(group.app)];
        segments.segment(GROUP_BYTES_MAX, |values| {
            values.unsigned(u64::from(app.kind.code()))?;
            text_write(slice(text, key), slice(text, &app.key), values)?;
            // An App outside a bundle is one executable, and its key is the name.
            if app.kind == KeyKind::Bundle {
                text_write(slice(text, name), slice(text, &group.name), values)?;
            }
            Ok(1)
        })?;
        (key, name) = (&app.key, &group.name);
    }
    Ok(())
}

/// Writes `text` as how much of it `before` starts with, how long the rest is and the rest.
fn text_write(before: &[u8], text: &[u8], values: &mut Writer<'_>) -> Result<(), Refusal> {
    let shared = before
        .iter()
        .zip(text)
        .take_while(|(left, right)| left == right)
        .count();
    values.unsigned(u64_from_usize(shared))?;
    values.unsigned(u64_from_usize(text.len().strict_sub(shared)))?;
    values.bytes(&text[shared..])
}

/// Room for the names of one process group, each built from the one before it.
#[derive(Default)]
pub(super) struct NamesRoom {
    key: Vec<u8>,
    name: Vec<u8>,
}

impl NamesRoom {
    pub(super) fn new() -> Self {
        Self {
            key: Vec::with_capacity(NAME_BYTES_MAX),
            name: Vec::with_capacity(NAME_BYTES_MAX),
        }
    }
}

/// A process group as its file names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GroupNamed<'room> {
    pub(super) kind: KeyKind,
    pub(super) key: &'room [u8],
    pub(super) name: &'room [u8],
    /// Whether its App is another than the group before it had.
    pub(super) begins: bool,
}

/// Hands `each` the `count` process groups a column's `bytes` name, in their order. Refuses groups
/// that are out of it, so none comes twice.
pub(super) fn names_read(
    bytes: &[u8],
    count: usize,
    room: &mut NamesRoom,
    mut each: impl FnMut(&GroupNamed<'_>) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    if count > PROGRAMS_MAX.strict_add(1) {
        return Err(Refusal);
    }
    let mut cursor = Cursor::new(bytes);
    room.key.clear();
    room.name.clear();
    let mut before = None;
    for _ in 0..count {
        let kind = u8::try_from(cursor.unsigned()?).map_err(|_| Refusal)?;
        let kind = KeyKind::from_code(kind).ok_or(Refusal)?;
        let key = text_read(&mut cursor, &mut room.key)?;
        // The key grew from the one before, so its App is a later one where a later byte is, or
        // where it only goes on.
        let begins = before != Some(kind) || key != Grown::Same;
        if before > Some(kind) || (before == Some(kind) && key == Grown::Back) {
            return Err(Refusal);
        }
        if kind == KeyKind::Bundle {
            let name = text_read(&mut cursor, &mut room.name)?;
            if !begins && name != Grown::Later {
                return Err(Refusal);
            }
        } else {
            if !begins {
                return Err(Refusal);
            }
            room.name.clear();
            room.name.extend_from_slice(&room.key);
        }
        if kind == KeyKind::Ungrouped && !room.key.is_empty() {
            return Err(Refusal);
        }
        before = Some(kind);
        each(&GroupNamed {
            kind,
            key: &room.key,
            name: &room.name,
            begins,
        })?;
    }
    if cursor.is_empty() {
        Ok(())
    } else {
        Err(Refusal)
    }
}

/// Where a text lies in the order of texts, against the one before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grown {
    Same,
    Later,
    Back,
}

/// Turns `text` from the one before into the next.
fn text_read(cursor: &mut Cursor<'_>, text: &mut Vec<u8>) -> Result<Grown, Refusal> {
    let shared = cursor.index(text.len().strict_add(1))?;
    let length = cursor.index(NAME_BYTES_MAX.strict_add(1))?;
    if shared.strict_add(length) > NAME_BYTES_MAX {
        return Err(Refusal);
    }
    let rest = cursor.take(length)?;
    let grown = match text[shared..].cmp(rest) {
        std::cmp::Ordering::Less => Grown::Later,
        std::cmp::Ordering::Equal => Grown::Same,
        std::cmp::Ordering::Greater => Grown::Back,
    };
    text.truncate(shared);
    text.extend_from_slice(rest);
    Ok(grown)
}

/// The range `text` takes at the end of a file's program text once `bytes` are added to it.
pub(super) fn text_add(
    text: &mut crate::open_file::Rows<u8>,
    bytes: &[u8],
) -> Result<Range<u32>, Refusal> {
    let start = text.len();
    let end = start.strict_add(bytes.len());
    if end > crate::bounds::PROGRAM_TEXT_BYTES_MAX {
        return Err(Refusal);
    }
    text.extend_from_slice(bytes);
    Ok(crate::convert::u32_from_usize(start)..crate::convert::u32_from_usize(end))
}
