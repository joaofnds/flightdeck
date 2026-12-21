//! A controlled trial owns the grants it enrolled with. A caller cannot attach
//! another store to pending observations or keep a separate control for a save.

use super::{Choices, Failure, Gap, History, Report, Source};
use recording_files::lifecycle::AppendPosition;
use recording_files::lifecycle::sensitive::Error;
use recording_files::lifecycle::sensitive::descriptors::{Enrollment, Store};
use recording_files::read::Place;
use recording_files::retention::ClockReading;
use recording_files::second::{ProcessIdentity, Second};
use std::io;
use std::process::Child;

pub struct Trial<const SOURCES: usize> {
    history: History,
    stores: [(Store, Enrollment); SOURCES],
}

#[derive(Debug, PartialEq, Eq)]
pub enum SaveError {
    Gap(Gap),
    Storage(Error),
}

impl<const SOURCES: usize> Trial<SOURCES> {
    pub fn new(stores: [Store; SOURCES], children: &mut [&mut Child]) -> io::Result<Self> {
        if !(1..=2).contains(&SOURCES) {
            return Err(io::ErrorKind::InvalidInput.into());
        }

        let mut choices = Choices::default();
        let mut enrolled = Vec::with_capacity(SOURCES);
        for store in stores {
            let enabled = match store.source() {
                Source::Files => &mut choices.files,
                Source::Network => &mut choices.network,
            };
            if *enabled {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let enrollment = store.enroll().map_err(|_| io::ErrorKind::InvalidInput)?;
            enrolled.push((store, enrollment));
            *enabled = true;
        }

        Ok(Self {
            stores: enrolled
                .try_into()
                .map_err(|_| io::ErrorKind::InvalidInput)?,
            history: History::new(choices, children)?,
        })
    }

    pub fn enrollment(&self) -> &[Result<ProcessIdentity, Failure>] {
        self.history.enrollment()
    }

    /// The bounded acquisition step does no file I/O.
    pub fn record(&mut self, position: AppendPosition, second: &Second) {
        self.history.record(position, second);
    }

    /// Flush outside acquisition. Even a successful earlier scan loses its
    /// permission to be saved when its source is revoked or the trial stops.
    pub fn save(
        &mut self,
        now: &ClockReading,
        place: Place,
        identity: ProcessIdentity,
        source: Source,
    ) -> Result<Report, SaveError> {
        if self.history.control.acquiring() == Choices::default() {
            return Err(SaveError::Gap(Gap::Off));
        }

        let (report, bytes) = self
            .history
            .held(place, identity, source)
            .map_err(SaveError::Gap)?;
        let (store, enrollment) = self
            .stores
            .iter_mut()
            .find(|(store, _)| store.source() == source)
            .ok_or(SaveError::Gap(Gap::Off))?;
        let result = store.save(enrollment, now, place, identity, &report, bytes);
        if !store.recording() {
            self.history.control.revoke(source);
            self.history.maintain();
        }
        result.map_err(SaveError::Storage)?;

        Ok(report)
    }

    pub fn revoke(&mut self, source: Source) -> Result<(), Error> {
        self.history.control.revoke(source);
        self.history.maintain();
        let (store, _) = self
            .stores
            .iter_mut()
            .find(|(store, _)| store.source() == source)
            .ok_or(Error::Denied)?;

        store.revoke()
    }

    pub fn stop(&mut self, now: &ClockReading) -> Result<(), Error> {
        self.history.control.stop();
        // This trial's earlier holds can now be read only from the saved copy.
        self.history.maintain_at(None);
        let mut result = Ok(());
        for (store, _) in &mut self.stores {
            if store.recording() {
                // Both grants must be stopped even if one write fails.
                result = result.and(store.stop(now));
            }
        }

        result
    }
}
