//! Exercise the desktop's held page against an actual private test recording.
use std::net::SocketAddr;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use super::{
    Archive, ClockReading, Error, NANOSECONDS_PER_SECOND, RetentionPeriod, Source, Ticket,
};
use crate::directory::Directory;

/// One invented peer in a newly created test folder. Stop after the first
/// observation, then reopen with the same grant, as after a restart.
pub struct Endpoint {
    history: Archive,
    hold: Ticket,
}

impl Endpoint {
    pub fn new(path: &Path) -> Result<Self, Error> {
        std::fs::DirBuilder::new().mode(0o700).create(path)?;
        let directory = Directory::open(path)?;
        let mut history = Archive::start(
            &directory,
            Source::Network,
            super::Layout::Single,
            1,
            &at(0),
        )?;
        let hold = history.begin(&at(0))?;
        history.seal(&at(0), &hold, b"192.0.2.1:443")?;
        history.stop(&at(0))?;
        drop(history);
        let history = Archive::open(
            &directory,
            Source::Network,
            super::Layout::Single,
            Some(1),
            &at(0),
            RetentionPeriod::DEFAULT,
        )?;
        Ok(Self { history, hold })
    }

    /// The clock here is controlled by the test. Expiry removes the row on
    /// disk before the dashboard learns that the peer is no longer available.
    pub fn read(
        &mut self,
        seconds: u64,
        period: RetentionPeriod,
    ) -> Result<Option<SocketAddr>, Error> {
        let now = at(seconds);
        self.history.tick(&now)?;
        if self.history.access.is_none() {
            return Ok(None);
        }
        self.history.change(&now, period, true)?;
        let mut peer = None;
        let result = self.history.reveal(&now, &self.hold, |bytes| {
            peer = std::str::from_utf8(bytes)
                .ok()
                .and_then(|text| text.parse().ok());
            peer.is_some()
        });
        match result {
            Ok(true) => Ok(peer),
            Ok(false) => Err(Error::Damaged),
            Err(Error::Expired | Error::Denied) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn revoke(&mut self) -> Result<(), Error> {
        self.history.revoke()
    }
}

fn at(seconds: u64) -> ClockReading {
    ClockReading {
        boot: 1,
        continuous_ns: seconds.strict_mul(NANOSECONDS_PER_SECOND),
        wall_ns: 0,
    }
}
