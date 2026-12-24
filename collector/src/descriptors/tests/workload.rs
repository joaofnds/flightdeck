//! Known live descriptors in a separate process, including a file whose number survives
//! a rename and is then reused twice between two observations.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::child::spawn_with_streams_only;
use crate::test_process::OwnedChild;

const WITHIN: Duration = Duration::from_secs(10);
const CHILD: &str = "FLIGHTDECK_DESCRIPTOR_CHILD";
const FIRST: &str = "first";
const RENAMED: &str = "renamed";
const TRANSIENT: &str = "transient";
const REPLACEMENT: &str = "replacement";
const LOCAL: &str = "listener";
const CHUNK: usize = 256;
const CHUNKS: usize = 4096;

/// The parent keeps the paths after reaping so a test can check what survives an exit.
/// `OwnedChild` kills and reaps on panic. The parent's scratch directory owns all the files.
pub(super) struct Workload {
    process: OwnedChild,
    control: UnixStream,
    descriptor: i32,
    path: PathBuf,
    transient: PathBuf,
    local: PathBuf,
    listener: SocketAddr,
    peer: SocketAddr,
}

impl Workload {
    pub(super) fn new() -> Self {
        Self::start("hold")
    }

    /// The other process copies from its own source through its own loopback connection
    /// into `path()`, one chunk before readiness and another every 100 ms while waiting.
    pub(super) fn copy() -> Self {
        Self::start("copy")
    }

    fn start(mode: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        // Keep the absolute name short enough for sockaddr_un even with a long TMPDIR.
        let root = scratch::enterable_directory().join(format!("descriptors-{index}"));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();

        let (mut control, worker) = UnixStream::pair().unwrap();
        control.set_read_timeout(Some(WITHIN)).unwrap();
        control.set_write_timeout(Some(WITHIN)).unwrap();
        let process = spawn_with_streams_only(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "descriptors::tests::workload::worker",
                    "--nocapture",
                ])
                .current_dir(&root)
                .env(CHILD, mode)
                .stdin(Stdio::from(OwnedFd::from(worker)))
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        let descriptor = i32::from_ne_bytes(receive(&mut control));
        let listener = receive_address(&mut control);
        let peer = receive_address(&mut control);
        Self {
            process,
            control,
            descriptor,
            path: root.join(FIRST),
            transient: root.join(TRANSIENT),
            local: root.join(LOCAL),
            listener,
            peer,
        }
    }

    pub(super) fn child(&mut self) -> &mut std::process::Child {
        &mut self.process.child
    }

    pub(super) fn pid(&self) -> i32 {
        i32::try_from(self.process.child.id()).unwrap()
    }

    pub(super) fn descriptor(&self) -> i32 {
        self.descriptor
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn transient_path(&self) -> &Path {
        &self.transient
    }

    pub(super) fn local_path(&self) -> &Path {
        &self.local
    }

    pub(super) fn listener(&self) -> SocketAddr {
        self.listener
    }

    /// The ephemeral address seen by the accepted server socket.
    pub(super) fn peer(&self) -> SocketAddr {
        self.peer
    }

    pub(super) fn relisten(&mut self) {
        self.change(b'l');
        self.listener = receive_address(&mut self.control);
        self.peer = receive_address(&mut self.control);
    }

    pub(super) fn rename(&mut self) {
        self.change(b'r');
        self.path.set_file_name(RENAMED);
    }

    /// Open and close `transient_path()` at the same number before opening the replacement.
    pub(super) fn replace(&mut self) {
        self.change(b'x');
        self.path.set_file_name(REPLACEMENT);
    }

    pub(super) fn open_another_file(&mut self) {
        self.change(b'o');
    }

    pub(super) fn close_another_file(&mut self) {
        self.change(b'c');
    }

    fn change(&mut self, command: u8) {
        self.control.write_all(&[command]).unwrap();
        let number = i32::from_ne_bytes(receive(&mut self.control));
        assert_eq!(number, self.descriptor);
    }

    pub(super) fn finish(&mut self) {
        self.control.write_all(b"q").unwrap();
        assert!(self.process.wait(WITHIN).success());
    }
}

fn receive_address(stream: &mut UnixStream) -> SocketAddr {
    let port = u16::from_ne_bytes(receive(stream));
    (Ipv4Addr::LOCALHOST, port).into()
}

fn receive<const N: usize>(stream: &mut impl Read) -> [u8; N] {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes).unwrap();
    bytes
}

/// A timeout gives the copy another turn. If the parent disappears, stop immediately.
fn next_command(control: &mut UnixStream) -> Option<u8> {
    let mut command = [0];
    match control.read(&mut command) {
        Ok(0) => Some(b'q'),
        Ok(1) => Some(command[0]),
        Err(error) => {
            assert!(
                matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ),
                "{error}"
            );
            None
        }
        Ok(count) => panic!("read {count} bytes into a one-byte buffer"),
    }
}

/// The loopback connect can return before the server sees the handshake complete.
fn accepted(listener: &TcpListener) -> (TcpStream, SocketAddr) {
    listener.set_nonblocking(true).unwrap();
    for _attempt in 0..1_000 {
        match listener.accept() {
            Ok((socket, peer)) => {
                socket.set_nonblocking(false).unwrap();
                socket.set_read_timeout(Some(WITHIN)).unwrap();
                return (socket, peer);
            }
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    panic!("loopback connection never became ready");
}

#[test]
fn worker() {
    // Goal: hold real sockets and a file until the parent is done observing them.
    // Method: run only in the exact child test, acknowledging changes over its stdin socket.
    let Ok(mode) = std::env::var(CHILD) else {
        return;
    };

    let mut control = worker_control();
    let _local = UnixListener::bind(std::env::current_dir().unwrap().join(LOCAL)).unwrap();

    // Closing the old sockets must leave no lower number for the replacement file.
    let mut name = FIRST;
    let mut file = File::create_new(name).unwrap();
    let (mut listener, mut client, mut server) = worker_listen();
    let mut another = None;
    let mut source = (mode == "copy").then(|| {
        fs::write("source", vec![42; CHUNK * CHUNKS]).unwrap();
        File::open("source").unwrap()
    });

    // At most one MiB and about 410 seconds, long enough for a five-minute measurement.
    for index in 0..CHUNKS {
        if let Some(source) = &mut source {
            worker_copy(source, &mut client, &mut server, &mut file);
        }
        if index == 0 {
            control.write_all(&file.as_raw_fd().to_ne_bytes()).unwrap();
            worker_send_ports(&mut control, &listener, &server);
        }
        let Some(command) = next_command(&mut control) else {
            continue;
        };
        match command {
            b'q' => return,
            b'l' => (listener, client, server) = worker_listen(),
            b'o' => another = Some(File::open(name).unwrap()),
            b'c' => drop(another.take().unwrap()),
            b'r' => {
                fs::rename(name, RENAMED).unwrap();
                name = RENAMED;
            }
            b'x' => {
                let number = file.as_raw_fd();
                drop(file);
                assert_eq!(File::create_new(TRANSIENT).unwrap().as_raw_fd(), number);
                name = REPLACEMENT;
                file = File::create_new(name).unwrap();
            }
            other => panic!("unexpected command {other}"),
        }
        control.write_all(&file.as_raw_fd().to_ne_bytes()).unwrap();
        if command == b'l' {
            worker_send_ports(&mut control, &listener, &server);
        }
    }
    panic!("worker exceeded its observation window");
}

fn worker_control() -> UnixStream {
    let control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned().unwrap());

    control.set_write_timeout(Some(WITHIN)).unwrap();
    control
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();

    control
}

fn worker_listen() -> (TcpListener, TcpStream, TcpStream) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let client = TcpStream::connect_timeout(&address, WITHIN).unwrap();
    let (server, peer) = accepted(&listener);

    assert!(peer.eq(&client.local_addr().unwrap()));
    client.set_write_timeout(Some(WITHIN)).unwrap();

    (listener, client, server)
}

fn worker_send_ports(control: &mut UnixStream, listener: &TcpListener, server: &TcpStream) {
    let address = listener.local_addr().unwrap();
    let peer = server.peer_addr().unwrap();

    control.write_all(&address.port().to_ne_bytes()).unwrap();
    control.write_all(&peer.port().to_ne_bytes()).unwrap();
}

fn worker_copy(source: &mut File, client: &mut TcpStream, server: &mut TcpStream, file: &mut File) {
    let bytes = receive::<CHUNK>(source);
    client.write_all(&bytes).unwrap();
    let received = receive::<CHUNK>(server);
    assert_eq!(received, bytes);

    file.write_all(&received).unwrap();
}

#[test]
fn two_children_hold_distinct_files_and_one_reuses_its_number() {
    // Goal: a concurrent copy leaves the controlled descriptor changes independent.
    // Method: run both children and check the names that passed through one descriptor.
    let mut held = Workload::new();
    let mut copying = Workload::copy();
    assert_ne!(held.pid(), copying.pid());
    assert!(!held.path().eq(copying.path()));
    assert!(!held.listener().eq(&copying.listener()));
    assert!(!held.peer().eq(&held.listener()));
    assert!(held.local_path().exists());
    let first = held.path().to_owned();
    let number = held.descriptor();
    held.rename();
    assert!(!first.exists());
    assert!(held.path().is_file());
    assert!(!held.transient_path().exists());
    let listener = held.listener();
    held.relisten();
    assert_ne!(held.listener(), listener);
    held.replace();
    assert_eq!(held.descriptor(), number);
    assert!(held.transient_path().is_file());
    assert!(held.path().is_file());
    held.finish();
    copying.finish();
    assert!(copying.path().metadata().unwrap().len() >= 256);
}
