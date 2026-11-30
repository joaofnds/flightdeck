use std::collections::VecDeque;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use polars::prelude::LazyFrame;
use polars::sql::SQLContext;

use super::AdmittedReadRefusal;
use super::event_source::EventSourcePin;
use crate::resources::ByteBudget;
use crate::{Error, Result};

pub const PARQUET_SOURCES_MAX: usize = 128;

pub(super) struct Sources {
    // Hard links share one fingerprint and therefore one registration to retain or evict.
    entries: VecDeque<Source>,
}

struct Source {
    fingerprint: Fingerprint,
    /// What the registration was checked against, which a later caller must name.
    crc: Option<super::FileCRC>,
    event_budget: Option<Arc<ByteBudget>>,
    event_pin: Option<EventSourcePin>,
    alias: String,
    path: PathBuf,
    // Evicted with its registration, since the relation names the registered alias.
    relation: Option<Relation>,
}

struct Relation {
    kind: &'static str,
    text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fingerprint {
    device: u64,
    inode: u64,
    length: u64,
    modified_seconds: i64,
    modified_nanoseconds: i64,
    changed_seconds: i64,
    changed_nanoseconds: i64,
}

impl Sources {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(PARQUET_SOURCES_MAX),
        }
    }

    pub fn parquet_source(
        &mut self,
        context: &mut SQLContext,
        path: &Path,
        crc: super::FileCRC,
    ) -> Result<String> {
        assert!(self.entries.len() <= PARQUET_SOURCES_MAX);
        crate::query::validate_root(path)?;

        let fingerprint = Fingerprint::from(&path.metadata()?);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.fingerprint == fingerprint && entry.event_budget.is_none())
        {
            let cached = &self.entries[index];
            // A hard link is the same bytes, so another CRC is a check passed for another file.
            if cached.crc != Some(crc) {
                return Err(super::changed_after_seal_error().into());
            }
            if cached.path.as_path() != path {
                if cached.fingerprint != Fingerprint::from(&cached.path.metadata()?) {
                    return Err(Error::Bound("changed cached query source"));
                }
            }

            let source = self
                .entries
                .remove(index)
                .ok_or(Error::Bound("query source cache index"))?;
            let alias = source.alias.clone();
            self.entries.push_back(source);

            return Ok(alias);
        }

        let frame = super::scan::scan(path, crc)?;
        if fingerprint != Fingerprint::from(&path.metadata()?) {
            return Err(Error::Bound("changed query source"));
        }

        let alias = fingerprint.alias();

        if self.entries.len() == PARQUET_SOURCES_MAX {
            let evicted = self
                .entries
                .pop_front()
                .ok_or(Error::Bound("query source cache empty"))?;
            context.unregister(&evicted.alias);
        }

        context.register(&alias, frame);
        self.entries.push_back(Source {
            fingerprint,
            crc: Some(crc),
            event_budget: None,
            event_pin: None,
            alias: alias.clone(),
            path: path.to_owned(),
            relation: None,
        });
        assert!(self.entries.len() <= PARQUET_SOURCES_MAX);

        Ok(alias)
    }

    pub fn event_source(
        &mut self,
        context: &mut SQLContext,
        pin: &EventSourcePin,
        budget: &Arc<ByteBudget>,
        derive: impl FnOnce() -> std::result::Result<LazyFrame, AdmittedReadRefusal>,
    ) -> std::result::Result<(String, EventSourcePin), AdmittedReadRefusal> {
        assert!(self.entries.len() <= PARQUET_SOURCES_MAX);
        let fingerprint = pin.marker_fingerprint();
        let directory = pin.marker_directory();
        if let Some(index) = self.entries.iter().position(|entry| {
            entry.fingerprint == fingerprint
                && entry
                    .event_pin
                    .as_ref()
                    .is_some_and(|kept| kept.marker_directory() == directory)
                && entry
                    .event_budget
                    .as_ref()
                    .is_some_and(|kept| Arc::ptr_eq(kept, budget))
        }) {
            return self.event_source_cached(index, pin);
        }

        let frame = derive()?;
        if !pin.validate()? {
            return Err(Error::Bound("changed event query source").into());
        }
        let alias = format!(
            "{}_events_{:016x}_{:016x}_{:x}",
            fingerprint.alias(),
            directory.0,
            directory.1,
            Arc::as_ptr(budget).addr()
        );
        if self.entries.len() == PARQUET_SOURCES_MAX {
            let evicted = self
                .entries
                .pop_front()
                .ok_or(Error::Bound("event source cache empty"))?;
            context.unregister(&evicted.alias);
        }
        context.register(&alias, frame);
        self.entries.push_back(Source {
            fingerprint,
            crc: None,
            event_budget: Some(Arc::clone(budget)),
            event_pin: Some(pin.clone()),
            alias: alias.clone(),
            path: pin.marker().to_owned(),
            relation: None,
        });
        assert!(self.entries.len() <= PARQUET_SOURCES_MAX);
        Ok((alias, pin.clone()))
    }

    fn event_source_cached(
        &mut self,
        index: usize,
        pin: &EventSourcePin,
    ) -> std::result::Result<(String, EventSourcePin), AdmittedReadRefusal> {
        let cached = &self.entries[index];
        if cached.event_pin.as_ref() != Some(pin) || !pin.validate()? {
            return Err(Error::Bound("changed cached event query source").into());
        }
        let source = self
            .entries
            .remove(index)
            .ok_or(Error::Bound("event source cache index"))?;
        let alias = source.alias.clone();
        let pin = source
            .event_pin
            .as_ref()
            .ok_or(Error::Bound("missing cached event source pin"))?
            .clone();
        self.entries.push_back(source);
        Ok((alias, pin))
    }

    pub fn relation(&self, alias: &str, kind: &str) -> Option<String> {
        let relation = self
            .entries
            .iter()
            .find(|entry| entry.alias == alias)?
            .relation
            .as_ref()?;
        if relation.kind != kind {
            return None;
        }

        Some(relation.text.clone())
    }

    pub fn relation_retain(&mut self, alias: &str, kind: &'static str, text: &str) {
        // An alias evicted during derivation keeps nothing; its next request derives again.
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.alias == alias) {
            entry.relation = Some(Relation {
                kind,
                text: text.to_owned(),
            });
        }
    }
}

impl From<&Metadata> for Fingerprint {
    fn from(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            length: metadata.len(),
            modified_seconds: metadata.mtime(),
            modified_nanoseconds: metadata.mtime_nsec(),
            changed_seconds: metadata.ctime(),
            changed_nanoseconds: metadata.ctime_nsec(),
        }
    }
}

impl Fingerprint {
    pub(super) fn from_file(file: &std::fs::File) -> Result<Self> {
        crate::work::record(|counts| counts.source_metadata_checks += 1);
        Ok(Self::from(&file.metadata()?))
    }

    pub(super) fn read(path: &Path) -> Result<Self> {
        let file = collector::recording::private::open_private_file(path, false)?;
        Self::from_file(&file)
    }

    fn alias(&self) -> String {
        // The complete tuple gives rebinding a stable name without hashing or SQL path literals.
        format!(
            "flightdeck_parquet_{:016x}_{:016x}_{:016x}_{:016x}_{:016x}_{:016x}_{:016x}",
            self.device,
            self.inode,
            self.length,
            self.modified_seconds,
            self.modified_nanoseconds,
            self.changed_seconds,
            self.changed_nanoseconds,
        )
    }
}
