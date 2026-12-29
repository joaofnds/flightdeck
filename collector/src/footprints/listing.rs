//! The listing `top -l 1 -stats pid,mem` prints: what the whole Mac uses, then a row naming
//! the columns, then a row for each process with its pid and its footprint.
use super::Error;

/// Gives `row` the pid and the footprint, in bytes, of each process of `output`.
pub(super) fn read(output: &[u8], mut row: impl FnMut(i32, u64)) -> Result<(), Error> {
    let mut lines = output.split(|&byte| byte == b'\n');
    let named = lines.any(|line| columns(line) == Some([b"PID".as_slice(), b"MEM".as_slice()]));
    if !named {
        return Err(Error::Layout);
    }

    let mut rows = 0_u32;
    for line in lines {
        if line.trim_ascii().is_empty() {
            continue;
        }
        let [pid, footprint] = columns(line).ok_or(Error::Layout)?;
        row(pid_of(pid)?, bytes_of(footprint)?);
        rows += 1;
    }
    if rows == 0 {
        return Err(Error::Layout);
    }
    Ok(())
}

/// The two columns of `line`, none where it has another number of them.
fn columns(line: &[u8]) -> Option<[&[u8]; 2]> {
    let mut words = line
        .split(u8::is_ascii_whitespace)
        .filter(|word| !word.is_empty());
    let columns = [words.next()?, words.next()?];
    match words.next() {
        None => Some(columns),
        Some(_) => None,
    }
}

fn pid_of(word: &[u8]) -> Result<i32, Error> {
    i32::try_from(number_of(word)?).map_err(|_| Error::Layout)
}

/// The bytes `word` stands for, a whole number and its unit, as `6896K`. The program rounds down
/// to the unit, which it picks so that the number has at most five digits.
fn bytes_of(word: &[u8]) -> Result<u64, Error> {
    let (unit, number) = word.split_last().ok_or(Error::Layout)?;
    let unit_bytes = match unit {
        b'B' => 1,
        b'K' => 1 << 10,
        b'M' => 1 << 20,
        b'G' => 1 << 30,
        b'T' => 1 << 40,
        _ => return Err(Error::Layout),
    };
    number_of(number)?
        .checked_mul(unit_bytes)
        .ok_or(Error::Layout)
}

fn number_of(word: &[u8]) -> Result<u64, Error> {
    if word.is_empty() {
        return Err(Error::Layout);
    }
    let mut number = 0_u64;
    for byte in word {
        if !byte.is_ascii_digit() {
            return Err(Error::Layout);
        }
        number = number
            .checked_mul(10)
            .and_then(|number| number.checked_add(u64::from(byte - b'0')))
            .ok_or(Error::Layout)?;
    }
    Ok(number)
}
