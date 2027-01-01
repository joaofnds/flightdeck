//! The arguments a running process was started with, as macOS keeps them, which say where an app
//! that runs records.
use std::path::PathBuf;

/// The most bytes macOS keeps of a process's arguments and environment, `ARG_MAX`.
const ARGUMENTS_BYTES_MAX: usize = 1024 * 1024;

/// The files the process `pid` records into in place of its user's own, which its `--files`
/// names. None where it names none, and where the process has exited since macOS listed its app,
/// as one that crashed has.
pub(super) fn files(pid: i32) -> Result<Option<PathBuf>, String> {
    let mut bytes = vec![0_u8; ARGUMENTS_BYTES_MAX];
    let mut size = bytes.len();
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // SAFETY: the call reads the three numbers of `name` and writes at most `size` bytes of
    // `bytes`, and `size` whole.
    let status = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            3,
            bytes.as_mut_ptr().cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 {
        let error = std::io::Error::last_os_error();
        // macOS answers this for a process that has exited, waited for or not. It answers it for
        // another user's process too, whose app it never lists for this user.
        if error.raw_os_error() == Some(libc::EINVAL) {
            return Ok(None);
        }
        return Err(format!(
            "macOS gives no arguments of process {pid}: {error}"
        ));
    }
    let given = bytes.get(..size).and_then(arguments_of);
    let arguments =
        given.ok_or_else(|| format!("the arguments of process {pid} are unreadable"))?;
    Ok(files_of(&arguments))
}

/// The arguments in what `kern.procargs2` gives of a process: the count of them, the path the
/// process was executed by, zeros up to the next word, and each argument ending in a zero, with
/// the environment after them.
fn arguments_of(bytes: &[u8]) -> Option<Vec<String>> {
    let (count, rest) = bytes.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    if count > rest.len() {
        return None;
    }
    let executed_end = rest.iter().position(|byte| *byte == 0)?;
    let padded = &rest[executed_end..];
    let first = padded.iter().position(|byte| *byte != 0)?;

    let mut rest = &padded[first..];
    let mut arguments = Vec::with_capacity(count);
    for _ in 0..count {
        let end = rest.iter().position(|byte| *byte == 0)?;
        arguments.push(String::from_utf8(rest[..end].to_vec()).ok()?);
        rest = &rest[end + 1..];
    }
    Some(arguments)
}

fn files_of(arguments: &[String]) -> Option<PathBuf> {
    let mut words = arguments.iter().skip_while(|word| *word != "--files");
    words.nth(1).map(PathBuf::from)
}

#[cfg(test)]
#[path = "control_installed_arguments_tests.rs"]
mod tests;
