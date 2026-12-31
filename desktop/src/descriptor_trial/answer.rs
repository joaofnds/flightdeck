//! A controlled child's answers to its trial. The first byte of each says which one follows, so a
//! reason for failing is never read as part of another.
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

pub(super) const READY: u8 = b'r';
pub(super) const OPENED: u8 = b'o';
/// A line of its own, so the reason stays legible after answers its trial never read.
const FAILED: u8 = b'\n';
const FAILURE_BYTES_MAX: u64 = 512;

/// Waits for the start of the answer `expected`, and gives the child's reason where it failed.
pub(super) fn await_answer(control: &mut UnixStream, expected: u8) -> io::Result<()> {
    let mut answer = [0];
    control.read_exact(&mut answer)?;
    match answer[0] {
        FAILED => Err(io::Error::other(unread(control)?)),
        answer if answer == expected => Ok(()),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// What a child that has ended wrote and its trial has not read.
pub(super) fn unread(control: &mut UnixStream) -> io::Result<String> {
    let mut bytes = Vec::new();
    control.take(FAILURE_BYTES_MAX).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).trim().into())
}

pub(super) fn fail(control: &mut UnixStream, reason: &str) -> io::Result<()> {
    control.write_all(&[&[FAILED], reason.as_bytes()].concat())
}

#[cfg(test)]
mod tests {
    use super::super::Opened;
    use super::*;

    /// Both ends of the socket between a trial and a child that failed for `reason`.
    fn failed(reason: &str) -> (UnixStream, UnixStream) {
        let (trial, mut child) = UnixStream::pair().unwrap();
        fail(&mut child, reason).unwrap();
        child.shutdown(std::net::Shutdown::Write).unwrap();
        (trial, child)
    }

    #[test]
    fn a_trial_waiting_for_a_ready_child_hears_why_it_failed() {
        // Goal: the reason arrives whole. Method: fail before the first answer.
        let (mut trial, _child) = failed("no port was free");

        let error = await_answer(&mut trial, READY).unwrap_err();

        assert_eq!(error.to_string(), "no port was free");
    }

    #[test]
    fn a_trial_waiting_for_a_list_hears_why_its_child_failed() {
        // Goal: no reason is taken for the length of a list. Method: fail as a list is due.
        let (mut trial, _child) = failed("no port was free");

        let error = Opened::read(&mut trial).err().unwrap();

        assert_eq!(error.to_string(), "no port was free");
    }

    #[test]
    fn a_reason_stays_legible_after_an_answer_nobody_read() {
        // Goal: a trial that gave up on a slow child still learns why it failed.
        // Method: leave an answer unread, then fail.
        let (mut trial, mut child) = UnixStream::pair().unwrap();
        child.write_all(&[READY]).unwrap();
        fail(&mut child, "no port was free").unwrap();
        drop(child);

        assert_eq!(unread(&mut trial).unwrap(), "r\nno port was free");
    }
}
