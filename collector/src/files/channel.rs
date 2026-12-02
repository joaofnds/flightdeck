//! The recording process's state channel (docs/recording-format.md, How the app follows the
//! recording process): a Unix socket in the user's temporary directory that the process serves
//! its state on for its whole life, whoever started it, and the lines both sides speak on it.
//! The process serves and the app follows, so both take the channel from here.
use std::io;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// The first line the process sends each client, naming the protocol, so an app that meets a
/// recording process of another build says so rather than misread it.
pub const PROTOCOL: &str = "flightdeck recording process 2";
/// The state before the recording is under way: the process opens and recovers the recording.
pub const STARTING: &str = "starting";
/// The state while appending goes on.
pub const RECORDING: &str = "recording";
/// The start of the state that says appending paused, followed by why. It resumes on its own.
pub const PAUSED: &str = "paused: ";
/// The start of the state that says the recording was refused at its start, followed by why. The
/// process goes on serving it until a client asks it to retry.
pub const REFUSED: &str = "refused: ";
/// The start of the state that says why the process is about to exit, its last.
pub const STOPPED: &str = "stopped: ";
/// The line a client sends to ask a process whose start was refused to start again.
pub const RETRY: &str = "retry";
/// The longest line the process sends, with its newline, so a client reads each within a bound.
pub const LINE_BYTES_MAX: usize = 512;
/// The longest line a client sends, with its newline.
pub const REQUEST_BYTES_MAX: usize = 64;
/// How a process exits that finds another process serving the recording's channel, which the
/// app follows in its place.
pub const EXIT_SERVED_ELSEWHERE: i32 = 3;
/// How a process exits that cannot serve the recording's channel, whose reason it can then give
/// only to its diagnostics.
pub const EXIT_UNSERVED: i32 = 4;
/// The longest path a Unix socket takes, `sun_path` of <sys/un.h> less its terminating zero.
pub const SOCKET_PATH_BYTES_MAX: usize = 103;

const _: () = assert!(PROTOCOL.len() < LINE_BYTES_MAX);
const _: () = assert!(RETRY.len() < REQUEST_BYTES_MAX);

/// Where the channel of a recording lies: the socket, and the lock that decides which process
/// serves it.
#[derive(Debug, PartialEq, Eq)]
pub struct ChannelPaths {
    pub socket: PathBuf,
    pub lock: PathBuf,
}

/// The channel of the recording at `recording`, made absolute against the working directory, in
/// the user's temporary directory, which macOS keeps private to the user and gives the same to
/// every process of the user, however it was started.
pub fn channel_paths(recording: &Path) -> io::Result<ChannelPaths> {
    channel_paths_in(
        &user_temporary_directory()?,
        &std::path::absolute(recording)?,
    )
}

/// The channel of the recording at the absolute `recording` in `directory`, named by a hash of
/// the recording's path, so the processes of two recordings never meet, or the reason the
/// socket's path would pass what the kernel takes.
pub fn channel_paths_in(directory: &Path, recording: &Path) -> io::Result<ChannelPaths> {
    if !recording.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = format!(
        "flightdeck-recording-{:016x}",
        fnv1a(recording.as_os_str().as_encoded_bytes())
    );
    let socket = directory.join(format!("{name}.socket"));
    if socket.as_os_str().len() > SOCKET_PATH_BYTES_MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "the recording's state channel {} passes {SOCKET_PATH_BYTES_MAX} bytes",
                socket.display()
            ),
        ));
    }
    Ok(ChannelPaths {
        lock: directory.join(format!("{name}.lock")),
        socket,
    })
}

/// The user's temporary directory, as `confstr` gives it, which a variable of the environment
/// cannot move, so a process launchd starts finds the one the app finds.
fn user_temporary_directory() -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // <unistd.h> of the macOS 27.2 SDK.
    const _CS_DARWIN_USER_TEMP_DIR: i32 = 65_537;
    // PATH_MAX of <sys/syslimits.h>.
    const PATH_BYTES_MAX: usize = 1_024;
    unsafe extern "C" {
        fn confstr(name: i32, buffer: *mut u8, length: usize) -> usize;
    }
    let mut buffer = [0_u8; PATH_BYTES_MAX];
    // SAFETY: `confstr` writes at most `buffer.len()` bytes into the buffer it is given.
    let length = unsafe { confstr(_CS_DARWIN_USER_TEMP_DIR, buffer.as_mut_ptr(), buffer.len()) };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    // The length counts the terminating zero, and one past the buffer means it was cut.
    if length > buffer.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let text = std::ffi::OsStr::from_bytes(&buffer[..length - 1]);
    Ok(PathBuf::from(text))
}

/// The 64-bit FNV-1a hash of `bytes`, which names a recording's channel the same in every build.
fn fnv1a(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}
