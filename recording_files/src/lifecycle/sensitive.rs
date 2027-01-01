//! Private histories with independent permissions, retention and deletion.
use crate::retention::{ClockReading, NANOSECONDS_PER_SECOND, RetentionPeriod};

pub mod descriptors;
mod endpoint;
mod storage;
#[cfg(test)]
mod tests;

pub use endpoint::Endpoint;

use std::io;
use std::sync::{Arc, Weak};

use storage::{Access, Layout, Storage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Files,
    Network,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Busy,
    Damaged,
    Denied,
    Expired,
    Full,
    Missing,
    PendingDeletion,
    Stopped,
    Storage,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            _ => Self::Storage,
        }
    }
}

struct Archive {
    storage: Storage,
    access: Option<Access>,
    session: Arc<()>,
    next_cleanup: u64,
}

struct Ticket {
    session: Weak<()>,
    identity: [u8; 17],
    grant: u128,
    boot: u128,
    time_ns: u64,
}

impl Archive {
    fn open(
        parent: &crate::directory::Directory,
        source: Source,
        layout: Layout,
        grant: Option<u128>,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<Self, Error> {
        let storage = Storage::open(parent, source, layout)?;
        Self::recover(storage, grant, now, period)
    }

    fn recover(
        storage: Storage,
        grant: Option<u128>,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<Self, Error> {
        let saved = storage.saved()?;
        // A caller holding an obsolete ID has no authority over a new choice.
        if storage.layout == Layout::Minutes
            && let (Some(state), Some(request)) = (saved, grant)
            && state.grant != request
        {
            return Err(Error::Denied);
        }
        let allowed = saved.filter(|state| Some(state.grant) == grant);
        let mut archive = Self::load(storage, allowed, now)?;
        if let Some(state) = archive.access {
            archive.change(now, period, state.stopped)?;
        }
        Ok(archive)
    }

    fn load(storage: Storage, allowed: Option<Access>, now: &ClockReading) -> Result<Self, Error> {
        let mut archive = Self {
            storage,
            access: allowed.filter(|state| state.valid_at(now)),
            session: Arc::new(()),
            next_cleanup: now.continuous_ns,
        };
        if archive.access.is_none() {
            archive.revoke()?;
        }
        Ok(archive)
    }

    // Only an explicit opt-in with a fresh identifier can start acquisition.
    // Reopening never upgrades a missing or ambiguous witness to a grant.
    fn start(
        parent: &crate::directory::Directory,
        source: Source,
        layout: Layout,
        grant: u128,
        now: &ClockReading,
    ) -> Result<Self, Error> {
        if grant == 0 || now.boot == 0 {
            return Err(Error::Denied);
        }
        let storage = Storage::open(parent, source, layout)?;
        Self::grant(storage, grant, now, RetentionPeriod::DEFAULT)
    }

    fn grant(
        storage: Storage,
        grant: u128,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<Self, Error> {
        let layout = storage.layout;
        if storage.saved()?.is_some() && layout == Layout::Minutes {
            return Err(Error::Busy);
        }
        let mut archive = Self::load(storage, None, now)?;
        archive.publish(Access::starting(grant, now, period))?;
        if layout == Layout::Minutes
            && let Err(error) = archive.storage.allow(grant)
        {
            archive.revoke()?;
            return Err(error);
        }
        Ok(archive)
    }

    /// A restart of the Mac keeps the user's choice and deletes what it saved, since the clock that
    /// ages it starts anew. The permission is only read, so a choice turned off at any moment of
    /// this stays off.
    fn carry_over(
        mut storage: Storage,
        grant: u128,
        now: &ClockReading,
        period: RetentionPeriod,
    ) -> Result<Self, Error> {
        if now.boot == 0 {
            return Err(Error::Denied);
        }
        let state = Access::starting(grant, now, period);
        storage.carry_over(&state)?;
        Ok(Self {
            storage,
            access: Some(state),
            session: Arc::new(()),
            next_cleanup: now.continuous_ns,
        })
    }

    fn revoke(&mut self) -> Result<(), Error> {
        self.session = Arc::new(());
        self.access = None;
        self.storage.erase()
    }

    fn publish(&mut self, state: Access) -> Result<(), Error> {
        if let Some(current) = &mut self.access
            && current.period == state.period
            && self.storage.layout == Layout::Minutes
        {
            return self.storage.advance(current, state);
        }
        if let Err(error) = self.storage.save(Some(&state)) {
            self.revoke()?;
            return Err(error);
        }
        self.access = Some(state);
        self.storage
            .clean(self.access.as_ref())
            .map_err(|_| Error::PendingDeletion)?;
        Ok(())
    }

    fn change(
        &mut self,
        now: &ClockReading,
        period: RetentionPeriod,
        stopped: bool,
    ) -> Result<(), Error> {
        let state = self.access.ok_or(Error::Denied)?;
        if state.boot != now.boot
            || now.continuous_ns < state.last_ns
            || self.storage.saved()? != self.access
        {
            self.revoke()?;
            return Err(Error::Denied);
        }
        let floor = state
            .earliest_ns
            .max(earliest(now, state.period))
            .max(earliest(now, period));
        self.publish(Access {
            last_ns: now.continuous_ns,
            earliest_ns: floor,
            period,
            stopped,
            ..state
        })
    }

    // The trial drives this from its controlled clock even after capture
    // stops. No catch-up loop on wake. One pass checks every overdue row.
    fn tick(&mut self, now: &ClockReading) -> Result<(), Error> {
        if now.continuous_ns < self.next_cleanup
            && self
                .access
                .is_none_or(|state| state.boot == now.boot && state.last_ns <= now.continuous_ns)
        {
            return Ok(());
        }
        self.next_cleanup = now
            .continuous_ns
            .saturating_add(60 * NANOSECONDS_PER_SECOND);
        self.maintain(now)
    }

    fn maintain(&mut self, now: &ClockReading) -> Result<(), Error> {
        let Some(state) = self.access else {
            return self.revoke();
        };
        self.change(now, state.period, state.stopped)
    }

    fn stop(&mut self, now: &ClockReading) -> Result<(), Error> {
        let state = self.access.ok_or(Error::Denied)?;
        self.session = Arc::new(());
        self.change(now, state.period, true)
    }

    fn write_access(&mut self, now: &ClockReading) -> Result<Access, Error> {
        self.maintain(now)?;
        let state = self.access.ok_or(Error::Denied)?;
        if state.stopped {
            return Err(Error::Stopped);
        }
        Ok(state)
    }

    fn begin(&mut self, now: &ClockReading) -> Result<Ticket, Error> {
        let state = self.write_access(now)?;
        Ok(Ticket {
            session: Arc::downgrade(&self.session),
            time_ns: now.continuous_ns,
            grant: state.grant,
            boot: state.boot,
            identity: self.storage.identity,
        })
    }

    fn seal(&mut self, now: &ClockReading, ticket: &Ticket, data: &[u8]) -> Result<(), Error> {
        let state = self.write_access(now)?;
        if !ticket.session.ptr_eq(&Arc::downgrade(&self.session)) {
            return Err(Error::Denied);
        }
        if ticket.time_ns < state.earliest_ns {
            return Err(Error::Expired);
        }
        self.storage.seal(&state, ticket.time_ns, data)
    }

    fn reveal(
        &mut self,
        now: &ClockReading,
        hold: &Ticket,
        show: impl FnOnce(&[u8]) -> bool,
    ) -> Result<bool, Error> {
        self.maintain(now)?;
        let state = self.access.ok_or(Error::Denied)?;
        if hold.grant != state.grant
            || hold.boot != state.boot
            || hold.identity != self.storage.identity
        {
            return Err(Error::Denied);
        }
        let time = hold.time_ns;
        if time < state.earliest_ns || time > state.last_ns {
            return Err(Error::Expired);
        }
        self.storage.reveal(&state, time, show)
    }
}

impl Access {
    fn starting(grant: u128, now: &ClockReading, period: RetentionPeriod) -> Self {
        Self {
            grant,
            boot: now.boot,
            granted_ns: now.continuous_ns,
            last_ns: now.continuous_ns,
            earliest_ns: now.continuous_ns,
            period,
            stopped: false,
        }
    }

    fn check_sample(&self, sampled_ns: u64, floor: u64) -> Result<(), Error> {
        if self.granted_ns.saturating_sub(sampled_ns) >= NANOSECONDS_PER_SECOND {
            return Err(Error::Missing);
        }
        if floor.saturating_sub(sampled_ns) >= NANOSECONDS_PER_SECOND {
            return Err(Error::Expired);
        }
        Ok(())
    }

    fn valid_at(&self, now: &ClockReading) -> bool {
        self.grant != 0
            && self.boot != 0
            && self.boot == now.boot
            && self.granted_ns <= self.earliest_ns
            && self.earliest_ns <= self.last_ns
            && self.last_ns <= now.continuous_ns
    }
}

/// Limit both unsaved observations and archived lists to twelve hours.
pub const HISTORY_SECONDS_MAX: u64 = 12 * 3_600;

fn earliest(now: &ClockReading, period: RetentionPeriod) -> u64 {
    let duration = period
        .seconds()
        .min(HISTORY_SECONDS_MAX)
        .strict_mul(NANOSECONDS_PER_SECOND);
    now.continuous_ns.saturating_sub(duration.strict_sub(1))
}
