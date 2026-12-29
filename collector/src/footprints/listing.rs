//! One snapshot from top. A pipe read can end anywhere, even in a number.
use super::Error;

/// A complete snapshot includes exactly the promised number of newline-terminated
/// rows. A partial one may have already filled part of the caller's staging area.
pub(super) fn read(
    output: &[u8],
    child: i32,
    mut row: impl FnMut(i32, u64),
) -> Result<Option<u64>, Error> {
    if !output.ends_with(b"\n") {
        return Ok(None);
    }
    let mut lines = output.split(|&byte| byte == b'\n');
    let mut heading = words(lines.next().ok_or(Error::Layout)?);
    if heading.next() != Some(b"Processes:") {
        return Err(Error::Layout);
    }
    let expected = number_of(heading.next().ok_or(Error::Layout)?)?;
    if expected == 0 || !matches!(heading.next(), Some(b"total," | b"total")) {
        return Err(Error::Layout);
    }
    loop {
        let Some(line) = lines.next() else {
            return Ok(None);
        };
        let mut columns = words(line);
        match columns.next() {
            Some(b"PID") if columns.eq([b"MEM".as_slice(), b"TIME"]) => break,
            Some(b"Processes:" | b"PID") => return Err(Error::Layout),
            _ => {}
        }
    }

    let mut previous = None;
    let mut cpu_ns = None;
    let mut count = 0;
    for line in lines {
        if line.trim_ascii().is_empty() {
            continue;
        }
        let mut fields = words(line);
        let pid = pid_of(fields.next().ok_or(Error::Layout)?)?;
        // Explicit descending order makes duplicates detectable without a pid table.
        if previous.is_some_and(|last| pid >= last) {
            return Err(Error::Layout);
        }
        previous = Some(pid);
        let memory = fields.next().ok_or(Error::Layout)?;
        let time = fields.next().ok_or(Error::Layout)?;
        // Very long running processes display "NNN hrs".
        if let Some(unit) = fields.next() {
            if unit != b"hrs" || fields.next().is_some() || pid == child {
                return Err(Error::Layout);
            }
            number_of(time)?;
        }
        if pid == child {
            cpu_ns = Some(time_ns(time)?);
        }
        row(pid, bytes_of(memory)?);
        count += 1;
    }
    match count.cmp(&expected) {
        std::cmp::Ordering::Less => Ok(None),
        std::cmp::Ordering::Equal => cpu_ns.map(Some).ok_or(Error::Layout),
        std::cmp::Ordering::Greater => Err(Error::Layout),
    }
}

fn words(line: &[u8]) -> impl Iterator<Item = &[u8]> {
    line.split(u8::is_ascii_whitespace)
        .filter(|word| !word.is_empty())
}

/// Only the short-lived child's own TIME is used. Top floors it to centiseconds.
fn time_ns(time: &[u8]) -> Result<u64, Error> {
    let [m1, m2, b':', s1, s2, b'.', c1, c2] = time else {
        return Err(Error::Layout);
    };
    let seconds = number_of(&[*s1, *s2])?;
    if seconds >= 60 {
        return Err(Error::Layout);
    }
    let minutes = number_of(&[*m1, *m2])?;
    let hundredths = number_of(&[*c1, *c2])?;
    Ok(((minutes * 60 + seconds) * 100 + hundredths) * 10_000_000)
}

fn pid_of(word: &[u8]) -> Result<i32, Error> {
    i32::try_from(number_of(word)?).map_err(|_| Error::Layout)
}

/// The bytes `word` stands for, a whole number and its unit, as `6896K`. The program rounds down
/// to the unit, which it picks so that the number has at most four digits.
fn bytes_of(word: &[u8]) -> Result<u64, Error> {
    let word = word
        .strip_suffix(b"+")
        .or_else(|| word.strip_suffix(b"-"))
        .unwrap_or(word);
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
