//! The shared-memory rings an older version's recording kept, which hold their memory until the
//! Mac restarts unless someone removes them. Its run list, `runs`, names them.
use std::ffi::{CStr, c_char, c_int};
use std::io::{self, Read};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;

use super::{Identity, parse_identity, private};

/// The run list plus one byte, which tells a full list from an oversized one.
const RUNS_BYTES_MAX: usize = 4096;
/// The runs a list names at most.
const RUNS_MAX: usize = 2;
/// The longest name macOS gives a shared-memory object, `PSHMNAMLEN` in `sys/posix_shm.h`.
const PSHMNAMLEN: usize = 31;
const O_RDONLY: c_int = 0;

unsafe extern "C" {
    fn shm_open(name: *const c_char, oflag: c_int, ...) -> c_int;
}

/// Require every registered ring to have gone away before removing a recording.
pub(super) fn verify(root: &Path, identity: Identity) -> io::Result<()> {
    let mut file = match private::PrivateDirectory::open(root)?.open_file("runs") {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut bytes = [0; RUNS_BYTES_MAX + 1];
    let mut length = 0;
    while length < bytes.len() {
        let count = file.read(&mut bytes[length..])?;
        if count == 0 {
            break;
        }
        length += count;
    }
    if length > RUNS_BYTES_MAX {
        return Err(invalid());
    }
    let text = std::str::from_utf8(&bytes[..length]).map_err(|_| invalid())?;

    for name in names_of(text, identity)? {
        absent(&name)?;
    }
    Ok(())
}

pub(super) fn receipt(path: &Path, ring: &str, identity: Identity) -> io::Result<()> {
    super::upgrade::single_file(path)?;
    let mut text = String::new();
    private::open_private_file(path, false)?
        .take(257)
        .read_to_string(&mut text)?;
    let run = text
        .strip_prefix("flightdeck-retired-1\n")
        .and_then(|line| line.strip_suffix('\n'))
        .ok_or_else(invalid)?;
    if text.len() > 256 || names_of_run(run, identity)?.strip_prefix('/') != Some(ring) {
        return Err(invalid());
    }
    Ok(())
}

/// The ring names of the run list `text`: a header, a count of evictions and a line for each run,
/// which names the recording, the run and the boot, the collector's pid and the ring last.
fn names_of(text: &str, identity: Identity) -> io::Result<Vec<String>> {
    let mut lines = text.lines();
    if lines.next() != Some("flightdeck-runs-1") {
        return Err(invalid());
    }
    lines
        .next()
        .ok_or_else(invalid)?
        .parse::<u64>()
        .map_err(|_| invalid())?;

    let mut names = Vec::with_capacity(RUNS_MAX);
    for (index, line) in lines.take(RUNS_MAX + 1).enumerate() {
        if index == RUNS_MAX {
            return Err(invalid());
        }
        names.push(names_of_run(line, identity)?.to_owned());
    }
    Ok(names)
}

/// The ring name of the run line `line`.
fn names_of_run(line: &str, identity: Identity) -> io::Result<&str> {
    let mut fields = line.split(' ');
    let mut next = || fields.next().ok_or_else(invalid);
    if parse_identity(next()?)? != identity {
        return Err(invalid());
    }
    for _identity in 0..2 {
        parse_identity(next()?)?;
    }
    next()?.parse::<u32>().map_err(|_| invalid())?;
    let ring_name = next()?;
    if fields.next().is_some() {
        return Err(invalid());
    }

    let named = (2..=PSHMNAMLEN).contains(&ring_name.len())
        && ring_name.starts_with('/')
        && ring_name[1..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.');
    if !named {
        return Err(invalid());
    }
    Ok(ring_name)
}

/// A name can be reused. It grants no right to unlink shared memory and
/// a surviving ring could still contain unpersisted readings.
fn absent(name: &str) -> io::Result<()> {
    let mut buffer = [0; PSHMNAMLEN + 1];
    if name.len() > PSHMNAMLEN {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    buffer[..name.len()].copy_from_slice(name.as_bytes());
    let name = CStr::from_bytes_with_nul(&buffer[..=name.len()])
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let object = unsafe { shm_open(name.as_ptr(), O_RDONLY) };
    if object < 0 {
        let error = io::Error::last_os_error();
        return match error.kind() {
            io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        };
    }
    drop(unsafe { OwnedFd::from_raw_fd(object) });
    Err(io::Error::other("A prior shared-memory ring still exists"))
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "00000000000000010000000000000002 00000000000000030000000000000004 \
                       00000000000000050000000000000006 42";

    #[test]
    fn names_the_ring_of_each_run_a_list_holds() {
        // Goal: find both rings because either can prevent retirement.
        // Method: read a list of two runs.
        let text = format!("flightdeck-runs-1\n0\n{RUN} /fd.a.1\n{RUN} /fd.b.2\n");

        let names = names_of(&text, Identity([1, 2])).unwrap();

        assert_eq!(names, ["/fd.a.1", "/fd.b.2"]);
    }

    #[test]
    fn refuses_a_list_that_is_not_a_run_list() {
        // Goal: a damaged list removes nothing, since its names may name anything.
        // Method: read a list with another header, one with a run of extra fields, one with a
        // name outside the ring names, and one with more runs than a list keeps.
        let texts = [
            format!("flightdeck-runs-2\n0\n{RUN} /fd.a.1\n"),
            format!("flightdeck-runs-1\n0\n{RUN} /fd.a.1 more\n"),
            format!("flightdeck-runs-1\n0\n{RUN} /fd/../a\n"),
            format!("flightdeck-runs-1\n0\n{RUN} /a\n{RUN} /b\n{RUN} /c\n"),
        ];

        for text in texts {
            assert_eq!(
                names_of(&text, Identity([1, 2])).unwrap_err().kind(),
                io::ErrorKind::InvalidData,
                "{text}"
            );
        }
    }
}
