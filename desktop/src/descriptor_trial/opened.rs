//! The child's own handles are independent of the scanner and the archive.
//! Each list travels over the private control socket. Earlier lists are
//! prefixes until a replacement, which sends both sides of the change.
use super::answer::{OPENED, await_answer};
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Opened {
    pub(crate) files: Vec<String>,
    pub(crate) network: Vec<String>,
}

impl Opened {
    pub(super) fn request(control: &mut UnixStream) -> io::Result<Self> {
        control.write_all(b"?")?;
        Self::read(control)
    }

    pub(super) fn read(control: &mut UnixStream) -> io::Result<Self> {
        await_answer(control, OPENED)?;
        let mut length = [0; 2];
        control.read_exact(&mut length)?;
        let mut bytes = vec![0; usize::from(u16::from_be_bytes(length))];
        control.read_exact(&mut bytes)?;

        serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
    }

    pub(super) fn held(
        file: &File,
        local: &UnixListener,
        listener: &TcpListener,
        client: &TcpStream,
        server: &TcpStream,
        pairs: &[(File, TcpListener)],
    ) -> io::Result<Self> {
        // The launcher gives us only stdin and two null streams. The copy
        // of stdin takes slot 3 and scratch holds its lock in slot 4.
        let root = scratch::directory().display();
        let mut files = vec![
            "FD 1 · /dev/null".into(),
            "FD 2 · /dev/null".into(),
            format!("FD 4 · {root}.lock"),
            format!("FD {} · {root}/trial-file", file.as_raw_fd()),
            format!("FD {} · Unix · {root}/trial-socket", local.as_raw_fd()),
        ];
        let mut network = vec![listening(listener)?];
        for stream in [client, server] {
            network.push(format!(
                "FD {} · TCP {} → {} · Established",
                stream.as_raw_fd(),
                stream.local_addr()?,
                stream.peer_addr()?
            ));
        }
        for (index, (extra, socket)) in pairs.iter().enumerate() {
            files.push(format!(
                "FD {} · {root}/trial-file-{index}",
                extra.as_raw_fd()
            ));
            network.push(listening(socket)?);
        }

        Ok(Self { files, network })
    }

    // Keep every count and descriptor number the same. A stale archive
    // will differ only in the file path and the listening endpoint.
    pub(super) fn replace_pair(
        &mut self,
        control: &mut UnixStream,
        pairs: &mut Vec<(File, TcpListener)>,
    ) -> io::Result<()> {
        self.send(control)?;
        let (file, socket) = pairs.pop().ok_or(io::ErrorKind::InvalidInput)?;
        let numbers = (file.as_raw_fd(), socket.as_raw_fd());
        // Bind before closing so the kernel cannot give us the same port.
        let next = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        drop((file, socket));
        let path = scratch::directory().join("trial-file-replacement");
        let file = File::create_new(&path)?;
        let socket = next.try_clone()?;
        if (file.as_raw_fd(), socket.as_raw_fd()) != numbers {
            return Err(io::Error::other("child did not reuse both descriptors"));
        }
        *self.files.last_mut().ok_or(io::ErrorKind::InvalidData)? =
            format!("FD {} · {}", file.as_raw_fd(), path.display());
        *self.network.last_mut().ok_or(io::ErrorKind::InvalidData)? = listening(&socket)?;
        pairs.push((file, socket));
        Ok(())
    }

    fn send(&self, control: &mut UnixStream) -> io::Result<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| io::ErrorKind::InvalidData)?;
        let length = u16::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?;
        control.write_all(&[OPENED])?;
        control.write_all(&length.to_be_bytes())?;
        control.write_all(&bytes)
    }

    pub(super) fn send_and_wait(&self, control: &mut UnixStream) -> io::Result<()> {
        self.send(control)?;
        // The parent still controls the exact point of exit during tick 5.
        if control.read(&mut [0])? != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }

        Ok(())
    }
}

fn listening(listener: &TcpListener) -> io::Result<String> {
    Ok(format!(
        "FD {} · TCP {} · Listening",
        listener.as_raw_fd(),
        listener.local_addr()?
    ))
}
