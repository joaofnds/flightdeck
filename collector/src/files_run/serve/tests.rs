use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use collector::files::channel::{
    ChannelPaths, LINE_BYTES_MAX, PROTOCOL, RECORDING, REQUEST_BYTES_MAX, RETRY, STARTING,
    channel_paths,
};

use super::{Bind, Served, Server};

#[test]
fn a_client_reads_the_protocol_and_the_state() {
    // Goal: an app that connects learns at once which protocol it speaks and what the process
    // is doing.
    // Method: connect to a new server, let it step, and read two lines.
    let channel = Channel::new();
    let mut server = channel.bind();
    let client = channel.connect();

    server.step();

    assert_eq!(client.lines(2), [PROTOCOL, STARTING]);
}

#[test]
fn every_client_reads_a_change_of_state() {
    // Goal: several apps, or an app and a tool, follow one process alike.
    // Method: connect two clients, publish a new state, step, and read both.
    let channel = Channel::new();
    let mut server = channel.bind();
    let first = channel.connect();
    let second = channel.connect();
    server.step();

    channel.served.publish(&[RECORDING]);
    server.step();

    assert_eq!(first.lines(3), [PROTOCOL, STARTING, RECORDING]);
    assert_eq!(second.lines(3), [PROTOCOL, STARTING, RECORDING]);
}

#[test]
fn a_client_reads_each_change_once() {
    // Goal: a client reads a state once however often the server steps or the process
    // publishes the state it already serves.
    // Method: step twice with no change and publish the state served again, then publish a
    // change, and read what reached the client.
    let channel = Channel::new();
    let mut server = channel.bind();
    let client = channel.connect();
    server.step();
    server.step();
    channel.served.publish(&[STARTING]);
    server.step();

    channel.served.publish(&[RECORDING]);
    server.step();

    assert_eq!(client.lines(3), [PROTOCOL, STARTING, RECORDING]);
}

#[test]
fn a_client_s_retry_reaches_the_process() {
    // Goal: the app's Retry asks a process whose start was refused to start again.
    // Method: send a retry, step, and take the request the server passes on.
    let channel = Channel::new();
    let mut server = channel.bind();
    let mut client = channel.connect();
    server.step();

    client
        .stream
        .write_all(format!("{RETRY}\n").as_bytes())
        .unwrap();
    server.step();

    assert!(channel.served.retry_take());
}

#[test]
fn a_reason_past_the_line_s_bound_is_cut_at_a_character() {
    // Goal: a reason of any length reaches the client whole up to the line's bound, never as a
    // broken character.
    // Method: publish a reason of three-byte characters past the bound, and read it.
    let channel = Channel::new();
    let mut server = channel.bind();
    let client = channel.connect();
    let reason = "\u{2026}".repeat(LINE_BYTES_MAX);

    channel.served.publish(&["paused: ", &reason]);
    server.step();

    let lines = client.lines(2);
    assert!(lines[1].len() < LINE_BYTES_MAX, "{}", lines[1].len());
    assert!(lines[1].len() >= LINE_BYTES_MAX - 4, "{}", lines[1].len());
}

#[test]
fn a_second_server_finds_the_channel_held() {
    // Goal: one process serves a recording's channel, and another learns it serves elsewhere.
    // Method: bind the channel twice.
    let channel = Channel::new();
    let _server = channel.bind();

    let second = Server::bind(&channel.paths, Arc::clone(&channel.served)).unwrap();

    assert!(matches!(second, Bind::Held));
}

#[test]
fn a_server_that_ends_removes_its_socket() {
    // Goal: a process that stops leaves no socket behind.
    // Method: bind a server, drop it, and look for its socket.
    let channel = Channel::new();
    let server = channel.bind();

    drop(server);

    assert!(!channel.paths.socket.exists());
}

#[test]
fn a_socket_left_by_a_killed_server_is_replaced() {
    // Goal: a process killed before it removed its socket does not keep the next from serving.
    // Method: leave a socket nobody serves at the channel's path, then bind and connect.
    let channel = Channel::new();
    drop(std::os::unix::net::UnixListener::bind(&channel.paths.socket).unwrap());
    let mut server = channel.bind();
    let client = channel.connect();

    server.step();

    assert_eq!(client.lines(1), [PROTOCOL]);
}

mod when_a_client_misbehaves {
    use super::*;

    #[test]
    fn a_client_that_never_reads_is_let_go_rather_than_waited_for() {
        // Goal: an app that stops reading never stops the process.
        // Method: publish changes past what the socket holds to a client that never reads,
        // stepping after each, then read what reached it to its end.
        let channel = Channel::new();
        let mut server = channel.bind();
        let mut client = channel.connect();
        let long = "x".repeat(LINE_BYTES_MAX - 16);

        for change in 0..256 {
            channel
                .served
                .publish(&["paused: ", &long, &change.to_string()]);
            server.step();
        }

        assert!(client.ended());
    }

    #[test]
    fn a_request_past_its_bound_lets_the_client_go_and_serves_the_others() {
        // Goal: a client cannot grow what the process holds for it.
        // Method: send a line past the request bound from one client, then publish a change.
        let channel = Channel::new();
        let mut server = channel.bind();
        let mut flooding = channel.connect();
        let following = channel.connect();
        server.step();

        flooding
            .stream
            .write_all(&[b'r'; REQUEST_BYTES_MAX])
            .unwrap();
        server.step();
        channel.served.publish(&[RECORDING]);
        server.step();

        assert!(flooding.ended());
        assert_eq!(following.lines(3), [PROTOCOL, STARTING, RECORDING]);
    }
}

/// A channel of its own for a test, in the user's temporary directory where every channel lies,
/// whose lock and socket go when the test ends.
struct Channel {
    paths: ChannelPaths,
    served: Arc<Served>,
}

impl Channel {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let recording = PathBuf::from(format!(
            "/collector-serve-tests/{}/{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self {
            paths: channel_paths(&recording).unwrap(),
            served: Arc::new(Served::new()),
        }
    }

    fn bind(&self) -> Box<Server> {
        match Server::bind(&self.paths, Arc::clone(&self.served)).unwrap() {
            Bind::Bound(server) => server,
            Bind::Held => panic!("the test's channel is held"),
        }
    }

    fn connect(&self) -> Client {
        let stream = UnixStream::connect(&self.paths.socket).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        Client { stream }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        for path in [&self.paths.lock, &self.paths.socket] {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => eprintln!("{} stayed: {error}", path.display()),
            }
        }
    }
}

/// A test's end of a connection to a server.
struct Client {
    stream: UnixStream,
}

impl Client {
    /// The next `count` lines the server sent, each within the read timeout.
    fn lines(&self, count: usize) -> Vec<String> {
        let mut reader = BufReader::new(&self.stream);
        let mut lines = Vec::with_capacity(count);
        for _line in 0..count {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.pop(), Some('\n'), "{lines:?}");
            lines.push(line);
        }
        lines
    }

    /// Whether the server closed the connection, which a read that reaches its end within the
    /// read timeout shows. The timeout is set as the client connects, since macOS refuses to
    /// set it on a socket whose peer has closed.
    fn ended(&mut self) -> bool {
        let mut ignored = Vec::new();
        self.stream.read_to_end(&mut ignored).is_ok()
    }
}
