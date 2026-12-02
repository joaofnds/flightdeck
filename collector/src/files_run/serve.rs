//! The recording process's end of its state channel (`collector::files::channel`): the state the
//! process publishes, and the server that sends it to every client that connects and passes on
//! their requests. The server works in steps at its own pace, accepting, reading and writing
//! only what is ready, so no client can hold up the process, and holds a fixed table of clients
//! with a bounded request each, so no client can grow what it holds.
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use collector::diagnostics;
use collector::files::channel::{
    ChannelPaths, LINE_BYTES_MAX, PROTOCOL, REQUEST_BYTES_MAX, RETRY, STARTING,
};

#[cfg(test)]
mod tests;

/// The clients the server follows at once: an app, a second window and a tool, with room.
const CLIENTS_MAX: usize = 8;

/// The state the process serves, which any of its threads publishes and the server sends, the
/// retry a client asked for, and whether the channel's thread still serves.
pub struct Served {
    line: Mutex<Line>,
    retry: AtomicBool,
    serving: AtomicBool,
}

/// One state line with its newline, and how many lines were published before it, so the server
/// sends a client each line once.
struct Line {
    bytes: [u8; LINE_BYTES_MAX],
    length: usize,
    version: u64,
}

impl Served {
    /// A process that is starting.
    pub fn new() -> Self {
        let served = Self {
            line: Mutex::new(Line {
                bytes: [0; LINE_BYTES_MAX],
                length: 0,
                version: 0,
            }),
            retry: AtomicBool::new(false),
            serving: AtomicBool::new(true),
        };
        served.publish(&[STARTING]);
        served
    }

    /// Makes the line of `parts` the state the process serves, where it differs from the state
    /// served now. A newline in a part becomes a space, and a line past the bound is cut at a
    /// character, so the line is laid out on the stack and publishing allocates nothing.
    pub fn publish(&self, parts: &[&str]) {
        let mut bytes = [0_u8; LINE_BYTES_MAX];
        let length = line_compose(parts, &mut bytes);
        // A thread that panics while it holds the line has copied whole bytes or none, so the
        // line a poisoned lock holds is still a line.
        let mut line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        if line.bytes[..line.length] == bytes[..length] {
            return;
        }
        line.bytes = bytes;
        line.length = length;
        line.version = line.version.strict_add(1);
    }

    /// Whether a client asked for a retry since the last time this was asked, which it forgets.
    pub fn retry_take(&self) -> bool {
        self.retry.swap(false, Ordering::AcqRel)
    }

    /// Whether the channel's thread still serves the state.
    pub fn is_served(&self) -> bool {
        self.serving.load(Ordering::Acquire)
    }

    /// What the channel's thread holds for its life, which says the state is no longer served
    /// when the thread ends, by a return or a panic.
    pub fn serving(&self) -> Serving<'_> {
        Serving(&self.serving)
    }

    /// Copies the line served now into `into`, giving its length and version.
    fn current(&self, into: &mut [u8; LINE_BYTES_MAX]) -> (usize, u64) {
        let line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        into.copy_from_slice(&line.bytes);
        (line.length, line.version)
    }
}

pub struct Serving<'flag>(&'flag AtomicBool);

impl Drop for Serving<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Lays the line of `parts` and its newline out in `line`, a newline in a part as a space, cut
/// at a character where it passes the bound, giving its length with the newline.
fn line_compose(parts: &[&str], line: &mut [u8; LINE_BYTES_MAX]) -> usize {
    let room = LINE_BYTES_MAX - 1;
    let mut length = 0;
    for part in parts {
        for byte in part.bytes() {
            if length == room {
                break;
            }
            line[length] = if byte == b'\n' { b' ' } else { byte };
            length += 1;
        }
    }
    // Every part is text, so only a cut can leave a broken character, and only at the end.
    let length = match std::str::from_utf8(&line[..length]) {
        Ok(_) => length,
        Err(error) => error.valid_up_to(),
    };
    line[length] = b'\n';
    length + 1
}

/// What binding a recording's channel came to.
pub enum Bind {
    /// The server, boxed, since its table of clients is large beside the other answer.
    Bound(Box<Server>),
    /// Another process holds the channel's lock, so it serves the recording.
    Held,
}

/// The listening socket of a recording's channel, held by its lock, and the clients connected.
pub struct Server {
    listener: UnixListener,
    socket: PathBuf,
    /// Held for the server's life, so no other process binds the channel. The kernel lets go of
    /// it when the process exits, by a crash too.
    _lock: File,
    served: Arc<Served>,
    clients: [Option<Client>; CLIENTS_MAX],
}

struct Client {
    stream: UnixStream,
    request: [u8; REQUEST_BYTES_MAX],
    request_length: usize,
    /// The version of the line the client was sent last.
    version: u64,
}

impl Server {
    /// Takes the channel's lock, then replaces any socket a process left that ended without
    /// removing it, and listens, or finds another process holding the lock. The lock is taken
    /// before the socket is touched, so two processes never remove each other's socket.
    pub fn bind(paths: &ChannelPaths, served: Arc<Served>) -> io::Result<Bind> {
        // <fcntl.h> and <sys/file.h> of the macOS 27.2 SDK.
        const O_NOFOLLOW: i32 = 0x0100;
        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;
        unsafe extern "C" {
            fn flock(descriptor: i32, operation: i32) -> i32;
        }
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(O_NOFOLLOW)
            .open(&paths.lock)?;
        // SAFETY: `flock` takes the descriptor of the file just opened, which lives through it.
        if unsafe { flock(lock.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::WouldBlock {
                return Ok(Bind::Held);
            }
            return Err(error);
        }
        match std::fs::remove_file(&paths.socket) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&paths.socket)?;
        listener.set_nonblocking(true)?;
        Ok(Bind::Bound(Box::new(Self {
            listener,
            socket: paths.socket.clone(),
            _lock: lock,
            served,
            clients: std::array::from_fn(|_| None),
        })))
    }

    /// Accepts the clients waiting, sends each new client the protocol and the state, passes
    /// on the requests that arrived, and sends each client the state where it changed. A client
    /// that cannot take a line at once, ends, or breaks the protocol is let go.
    pub fn step(&mut self) {
        let mut line = [0_u8; LINE_BYTES_MAX];
        let (length, version) = self.served.current(&mut line);
        let line = &line[..length];
        for slot in &mut self.clients {
            let Some(client) = slot else {
                continue;
            };
            let kept = client.requests_take(&self.served) && client.update(line, version);
            if !kept {
                *slot = None;
            }
        }
        self.step_accept(line, version);
    }

    /// Accepts the clients waiting, as many as the table has room for, and sends each the
    /// protocol and `line`, the state at `version`.
    fn step_accept(&mut self, line: &[u8], version: u64) {
        for _accept in 0..CLIENTS_MAX {
            let stream = match self.listener.accept() {
                Ok((stream, _address)) => stream,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return,
                Err(error) => {
                    diagnostics::error(format_args!(
                        "collector: accepting a client of the recording's state failed with \
                         {error}"
                    ));
                    return;
                }
            };
            let Some(slot) = self.clients.iter_mut().find(|slot| slot.is_none()) else {
                diagnostics::error(format_args!(
                    "collector: the recording's state has {CLIENTS_MAX} clients, so another \
                     is turned away"
                ));
                continue;
            };
            match Client::admitted(stream, line, version) {
                Ok(client) => *slot = Some(client),
                Err(error) => diagnostics::error(format_args!(
                    "collector: a client of the recording's state is turned away: {error}"
                )),
            }
        }
    }
}

/// A server that ends removes its socket, which only it may, since it holds the channel's lock
/// until it is dropped.
impl Drop for Server {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.socket) {
            diagnostics::error(format_args!(
                "collector: removing the recording's state socket failed with {error}"
            ));
        }
    }
}

impl Client {
    /// A client of this user, sent the protocol and `line`, the state at `version`, or the
    /// reason it is turned away.
    fn admitted(stream: UnixStream, line: &[u8], version: u64) -> io::Result<Self> {
        if peer_user(&stream)? != own_user() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "it runs as another user",
            ));
        }
        stream.set_nonblocking(true)?;
        no_broken_pipe_signal(&stream)?;
        let mut client = Self {
            stream,
            request: [0; REQUEST_BYTES_MAX],
            request_length: 0,
            version: 0,
        };
        let mut protocol = [0_u8; LINE_BYTES_MAX];
        let length = line_compose(&[PROTOCOL], &mut protocol);
        if !client.send(&protocol[..length]) || !client.update(line, version) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(client)
    }

    /// Passes on the requests the client has sent, giving whether to keep it: a client that
    /// ended, failed or sent a request past the bound is let go.
    fn requests_take(&mut self, served: &Served) -> bool {
        let read = self.stream.read(&mut self.request[self.request_length..]);
        match read {
            Ok(0) => return false,
            Ok(count) => self.request_length += count,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                return true;
            }
            Err(_) => return false,
        }
        for _request in 0..REQUEST_BYTES_MAX {
            let Some(end) = self.request[..self.request_length]
                .iter()
                .position(|byte| *byte == b'\n')
            else {
                break;
            };
            // A request of another form, such as one of a later protocol, changes nothing.
            if &self.request[..end] == RETRY.as_bytes() {
                served.retry.store(true, Ordering::Release);
            }
            self.request.copy_within(end + 1..self.request_length, 0);
            self.request_length -= end + 1;
        }
        self.request_length < REQUEST_BYTES_MAX
    }

    /// Sends `line` where the client has not had `version`, giving whether to keep the client.
    fn update(&mut self, line: &[u8], version: u64) -> bool {
        if self.version == version {
            return true;
        }
        self.version = version;
        self.send(line)
    }

    /// Writes `line` whole at once, giving whether it went. A client whose socket has no room
    /// for it is not reading, and the process never waits for one.
    fn send(&mut self, line: &[u8]) -> bool {
        matches!(self.stream.write(line), Ok(count) if count == line.len())
    }
}

/// The user the process at the other end of `stream` runs as.
fn peer_user(stream: &UnixStream) -> io::Result<u32> {
    unsafe extern "C" {
        fn getpeereid(socket: i32, user: *mut u32, group: *mut u32) -> i32;
    }
    let mut user = 0;
    let mut group = 0;
    // SAFETY: `getpeereid` writes only the two integers it is given, which live through it.
    if unsafe { getpeereid(stream.as_raw_fd(), &raw mut user, &raw mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(user)
}

fn own_user() -> u32 {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    // SAFETY: `getuid` takes nothing and always succeeds.
    unsafe { getuid() }
}

/// Makes a write to a client that went away fail with `EPIPE` rather than raise `SIGPIPE`,
/// which would end the process.
fn no_broken_pipe_signal(stream: &UnixStream) -> io::Result<()> {
    // <sys/socket.h> of the macOS 27.2 SDK.
    const SOL_SOCKET: i32 = 0xffff;
    const SO_NOSIGPIPE: i32 = 0x1022;
    unsafe extern "C" {
        fn setsockopt(
            socket: i32,
            level: i32,
            name: i32,
            value: *const std::ffi::c_void,
            length: u32,
        ) -> i32;
    }
    let on: i32 = 1;
    let length = u32::try_from(size_of::<i32>()).map_err(io::Error::other)?;
    // SAFETY: `setsockopt` reads `length` bytes of the integer it is given, which lives through it.
    let set = unsafe {
        setsockopt(
            stream.as_raw_fd(),
            SOL_SOCKET,
            SO_NOSIGPIPE,
            (&raw const on).cast(),
            length,
        )
    };
    if set != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
