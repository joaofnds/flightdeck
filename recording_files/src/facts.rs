//! The machine's facts as an open file's header holds them (docs/recording-format.md, The open
//! file): each fact a presence byte, then its text as a length and bytes, or its number as a
//! varint, in the order of `Facts`, so a fact whose read failed is absent and never made up.
use crate::Refusal;
use crate::bounds::NAME_BYTES_MAX;
use crate::convert::u64_from_usize;
use crate::varint::{Cursor, Writer};

#[cfg(test)]
mod tests;

/// The facts of the machine a run records, each none where its read failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts<'text> {
    pub model: Option<&'text [u8]>,
    pub chip: Option<&'text [u8]>,
    pub architecture: Option<&'text [u8]>,
    pub cpu_cores: Option<u32>,
    pub gpu_cores: Option<u32>,
    pub memory_bytes: Option<u64>,
    /// The chip's two performance levels, the fastest first, as macOS names them.
    pub levels: Option<[Level<'text>; 2]>,
    /// The wall clock when the machine booted, in nanoseconds.
    pub boot_wall_ns: Option<u64>,
}

impl Facts<'_> {
    /// Whether a page can show every text they hold, which macOS gives in UTF-8.
    pub(crate) fn readable(&self) -> bool {
        let levels = self.levels.iter().flatten().map(|level| level.name);
        let texts = [self.model, self.chip, self.architecture];
        (texts.into_iter().flatten().chain(levels)).all(|text| std::str::from_utf8(text).is_ok())
    }
}

/// One performance level of the chip's CPUs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level<'text> {
    pub name: &'text [u8],
    pub logical_cpus: u32,
}

/// Writes `facts` into `buffer` and returns the bytes written.
pub fn facts_encode(facts: &Facts<'_>, buffer: &mut [u8]) -> Result<usize, Refusal> {
    let mut writer = Writer::new(buffer);
    for text in [facts.model, facts.chip, facts.architecture] {
        text_encode(text, &mut writer)?;
    }
    for number in [
        facts.cpu_cores.map(u64::from),
        facts.gpu_cores.map(u64::from),
        facts.memory_bytes,
    ] {
        number_encode(number, &mut writer)?;
    }
    match facts.levels {
        Some(levels) => {
            writer.byte(1)?;
            for level in levels {
                text_encode(Some(level.name), &mut writer)?;
                writer.unsigned(u64::from(level.logical_cpus))?;
            }
        }
        None => writer.byte(0)?,
    }
    number_encode(facts.boot_wall_ns, &mut writer)?;
    Ok(writer.length())
}

/// The facts `bytes` hold, refusing bytes that end early or run past the last fact.
pub fn facts_decode(bytes: &[u8]) -> Result<Facts<'_>, Refusal> {
    let mut cursor = Cursor::new(bytes);
    let model = text_decode(&mut cursor)?;
    let chip = text_decode(&mut cursor)?;
    let architecture = text_decode(&mut cursor)?;
    let cpu_cores = number_decode(&mut cursor)?.map(u32_of).transpose()?;
    let gpu_cores = number_decode(&mut cursor)?.map(u32_of).transpose()?;
    let memory_bytes = number_decode(&mut cursor)?;
    let levels = match cursor.byte()? {
        0 => None,
        1 => Some([level_decode(&mut cursor)?, level_decode(&mut cursor)?]),
        _ => return Err(Refusal),
    };
    let boot_wall_ns = number_decode(&mut cursor)?;
    if !cursor.is_empty() {
        return Err(Refusal);
    }
    Ok(Facts {
        model,
        chip,
        architecture,
        cpu_cores,
        gpu_cores,
        memory_bytes,
        levels,
        boot_wall_ns,
    })
}

fn text_encode(text: Option<&[u8]>, writer: &mut Writer<'_>) -> Result<(), Refusal> {
    match text {
        Some(text) => {
            if text.len() > NAME_BYTES_MAX {
                return Err(Refusal);
            }
            writer.byte(1)?;
            writer.unsigned(u64_from_usize(text.len()))?;
            writer.bytes(text)
        }
        None => writer.byte(0),
    }
}

fn number_encode(number: Option<u64>, writer: &mut Writer<'_>) -> Result<(), Refusal> {
    match number {
        Some(number) => {
            writer.byte(1)?;
            writer.unsigned(number)
        }
        None => writer.byte(0),
    }
}

fn text_decode<'bytes>(cursor: &mut Cursor<'bytes>) -> Result<Option<&'bytes [u8]>, Refusal> {
    match cursor.byte()? {
        0 => Ok(None),
        1 => {
            let length = cursor.index(NAME_BYTES_MAX.strict_add(1))?;
            Ok(Some(cursor.take(length)?))
        }
        _ => Err(Refusal),
    }
}

fn number_decode(cursor: &mut Cursor<'_>) -> Result<Option<u64>, Refusal> {
    match cursor.byte()? {
        0 => Ok(None),
        1 => Ok(Some(cursor.unsigned()?)),
        _ => Err(Refusal),
    }
}

fn level_decode<'bytes>(cursor: &mut Cursor<'bytes>) -> Result<Level<'bytes>, Refusal> {
    let name = text_decode(cursor)?.ok_or(Refusal)?;
    let logical_cpus = cursor.unsigned_u32()?;
    Ok(Level { name, logical_cpus })
}

fn u32_of(number: u64) -> Result<u32, Refusal> {
    u32::try_from(number).map_err(|_| Refusal)
}
