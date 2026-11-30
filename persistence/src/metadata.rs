use std::io::{self, Read, Write};

use collector::ring::{Identity, RunIdentity};

use crate::{TableManifest, WindowIdentity};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub identity: WindowIdentity,
    pub publication_first: u64,
    pub publication_end: u64,
    pub events_first: u64,
    pub events_end: u64,
    pub wall_ns: Option<TimeBounds>,
    pub continuous_ns: Option<TimeBounds>,
    pub awake_ns: Option<TimeBounds>,
    pub losses: Losses,
    pub data_directory: String,
    pub tables: Vec<TableManifest>,
    /// The bounded physical parts the window's event table is stored as.
    pub event_batches: u32,
    /// The CRC32C the seal recorded of each file of the window: one for each entry of `tables`,
    /// in its order, where the events entry's is its index file's, then one for each event
    /// batch, in ordinal order. Empty until the seal records them.
    pub(crate) file_crcs: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeBounds {
    pub min: u64,
    pub max: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Losses {
    pub publications: u64,
    pub events: u64,
    pub unknown: bool,
}

/// A manifest bound describes every tick; any unavailable clock makes it unavailable.
pub(crate) fn clock_bounds(values: impl Iterator<Item = Option<u64>>) -> Option<TimeBounds> {
    let mut result: Option<TimeBounds> = None;
    for (index, value) in values.enumerate() {
        assert!(index < crate::window::WINDOW_TICKS_MAX);
        let value = value?;
        result = Some(match result {
            Some(bounds) => TimeBounds {
                min: bounds.min.min(value),
                max: bounds.max.max(value),
            },
            None => TimeBounds {
                min: value,
                max: value,
            },
        });
    }
    result
}

const MAGIC: &[u8; 8] = b"FDSEAL01";
/// Version 3 records a CRC32C of each file. A reader accepts this version only.
pub(crate) const ENCODING_VERSION: u64 = 3;
/// The bytes of a manifest: what version 2 bounded at 4096, and a word for the CRC of each of
/// the most tables and the most event batches.
pub(crate) const METADATA_BYTES_MAX: usize =
    4096 + 8 * (TABLES_MAX + crate::event_recovery::metadata::BATCHES_MAX);
const TABLES_MAX: usize = 16;
const DIRECTORY_BYTES_MAX: usize = 256;
const _: () = {
    assert!(crate::schema::TABLES.len() + crate::schema::DERIVED_TABLES.len() <= TABLES_MAX);
};

impl Manifest {
    pub(crate) fn write(&self, file: &mut impl Write) -> io::Result<()> {
        self.validate()?;
        file.write_all(MAGIC)?;
        file.write_all(&u64::from(crate::SCHEMA_VERSION).to_le_bytes())?;
        file.write_all(&ENCODING_VERSION.to_le_bytes())?;
        for identity in [
            self.identity.run.recording,
            self.identity.run.run,
            self.identity.run.boot,
        ] {
            for word in identity.0 {
                file.write_all(&word.to_le_bytes())?;
            }
        }
        let words = [
            self.identity.window,
            self.publication_first,
            self.publication_end,
            self.events_first,
            self.events_end,
            self.losses.publications,
            self.losses.events,
            u64::from(self.losses.unknown),
        ];
        for word in words {
            file.write_all(&word.to_le_bytes())?;
        }
        for bounds in [self.wall_ns, self.continuous_ns, self.awake_ns] {
            write_bounds(file, bounds)?;
        }
        write_string(file, &self.data_directory)?;
        file.write_all(
            &u64::try_from(self.tables.len())
                .map_err(invalid)?
                .to_le_bytes(),
        )?;
        for table in &self.tables {
            write_string(file, table.name)?;
            file.write_all(&table.rows.to_le_bytes())?;
        }
        file.write_all(&u64::from(self.event_batches).to_le_bytes())?;
        // A seal writes its manifest only once it has recorded the CRC of every file.
        assert_eq!(self.file_crcs.len(), self.files());
        for crc in &self.file_crcs {
            file.write_all(&u64::from(*crc).to_le_bytes())?;
        }

        Ok(())
    }

    pub(crate) fn read(file: &mut impl Read) -> io::Result<Self> {
        let mut bytes = Vec::with_capacity(METADATA_BYTES_MAX + 1);
        file.take(collector::u64_from_usize(METADATA_BYTES_MAX) + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > METADATA_BYTES_MAX {
            return Err(invalid("metadata size"));
        }
        let mut decoder = Decoder {
            bytes: &bytes,
            position: 0,
        };
        if decoder.take(8)? != MAGIC {
            return Err(invalid("metadata version"));
        }
        if decoder.word()? != u64::from(crate::SCHEMA_VERSION) {
            return Err(invalid("schema version"));
        }
        if decoder.word()? != ENCODING_VERSION {
            return Err(invalid("encoding version"));
        }
        let identity = WindowIdentity {
            run: RunIdentity {
                recording: decoder.identity()?,
                run: decoder.identity()?,
                boot: decoder.identity()?,
            },
            window: decoder.word()?,
        };
        let mut manifest = Self {
            identity,
            publication_first: decoder.word()?,
            publication_end: decoder.word()?,
            events_first: decoder.word()?,
            events_end: decoder.word()?,
            losses: Losses {
                publications: decoder.word()?,
                events: decoder.word()?,
                unknown: decoder.boolean()?,
            },
            wall_ns: decoder.bounds()?,
            continuous_ns: decoder.bounds()?,
            awake_ns: decoder.bounds()?,
            data_directory: decoder.string()?.to_owned(),
            tables: Vec::with_capacity(TABLES_MAX),
            event_batches: 0,
            file_crcs: Vec::new(),
        };
        let count = decoder.word()?;
        if count > u64::try_from(TABLES_MAX).map_err(invalid)? {
            return Err(invalid("table count"));
        }
        for _index in 0..count {
            let name = table_name(decoder.string()?).ok_or_else(|| invalid("unknown table"))?;
            manifest.tables.push(TableManifest {
                name,
                rows: decoder.word()?,
            });
        }
        manifest.event_batches = u32::try_from(decoder.word()?).map_err(invalid)?;
        manifest.file_crcs = Self::read_crcs(&mut decoder, &manifest)?;
        if decoder.position != bytes.len() {
            return Err(invalid("trailing metadata"));
        }
        manifest.validate()?;
        Ok(manifest)
    }

    /// The CRC words that follow the count of event batches, one for each file of `manifest`.
    fn read_crcs(decoder: &mut Decoder<'_>, manifest: &Self) -> io::Result<Vec<u32>> {
        if manifest.event_batches
            > u32::try_from(crate::event_recovery::metadata::BATCHES_MAX).map_err(invalid)?
        {
            return Err(invalid("event table batches"));
        }
        let mut crcs = Vec::with_capacity(manifest.files());
        for _file in 0..manifest.files() {
            crcs.push(u32::try_from(decoder.word()?).map_err(|_| invalid("file CRC"))?);
        }
        Ok(crcs)
    }

    pub(crate) fn validate(&self) -> io::Result<()> {
        if u64::from(self.event_batches)
            > collector::u64_from_usize(crate::event_recovery::metadata::BATCHES_MAX)
        {
            return Err(invalid("event table batches"));
        }
        if self.publication_first >= self.publication_end {
            return Err(invalid("publication range"));
        }
        if self.events_first > self.events_end {
            return Err(invalid("event range"));
        }
        for bounds in [self.wall_ns, self.continuous_ns, self.awake_ns]
            .into_iter()
            .flatten()
        {
            if bounds.min > bounds.max {
                return Err(invalid("time bounds"));
            }
        }
        if self.data_directory.len() > DIRECTORY_BYTES_MAX {
            return Err(invalid("directory length"));
        }
        if self.tables.len() > TABLES_MAX {
            return Err(invalid("table count"));
        }
        for (index, table) in self.tables.iter().enumerate() {
            if table_name(table.name).is_none() {
                return Err(invalid("unknown table"));
            }
            if self.tables[..index]
                .iter()
                .any(|earlier| earlier.name == table.name)
            {
                return Err(invalid("duplicate table"));
            }
        }
        for table in crate::schema::TABLES {
            if !self.tables.iter().any(|held| held.name == table.name()) {
                return Err(invalid("incomplete tables"));
            }
        }
        Ok(())
    }
}

impl Manifest {
    /// The CRC the seal recorded of the file of `table`, where the events table's is its index
    /// file's. Every window lists every table of the schema, as `read` checks.
    #[must_use]
    pub fn table_crc(&self, table: crate::schema::Table) -> crate::engine::FileCrc {
        let Some((_, crc)) = self.listed_table(table.name()) else {
            panic!("a window lists every table of the schema");
        };
        crc
    }

    /// The table `name` and the CRC the seal recorded of its file, or `None` where the window
    /// holds no such table, as a window sealed without a derived table does.
    #[must_use]
    pub fn listed_table(&self, name: &str) -> Option<(&TableManifest, crate::engine::FileCrc)> {
        let position = self.tables.iter().position(|table| table.name == name)?;
        let crc = crate::engine::FileCrc::recorded(self.sealed_crcs()[position]);
        Some((&self.tables[position], crc))
    }

    /// The CRC the seal recorded of the event batch at `ordinal`, which must be one of the
    /// window's batches.
    #[must_use]
    pub fn batch_crc(&self, ordinal: usize) -> crate::engine::FileCrc {
        assert!(ordinal < collector::usize_from_u32(self.event_batches));
        crate::engine::FileCrc::recorded(self.sealed_crcs()[self.tables.len() + ordinal])
    }

    /// Records the CRC of every file, in the order `file_crcs` describes, once the seal has
    /// read back each file after its last full sync.
    pub(crate) fn record_crcs(&mut self, crcs: Vec<u32>) {
        assert_eq!(crcs.len(), self.files());
        self.file_crcs = crcs;
    }

    /// The files the window's CRCs cover, a table each and an event batch each.
    pub(crate) fn files(&self) -> usize {
        self.tables.len() + collector::usize_from_u32(self.event_batches)
    }

    /// The CRCs of a manifest a seal recorded them in, which only a sealed window's is.
    fn sealed_crcs(&self) -> &[u32] {
        assert_eq!(self.file_crcs.len(), self.files());
        &self.file_crcs
    }
}

#[cfg(feature = "fixtures")]
impl Manifest {
    /// A window of `tables` over `publications`, with no events, clocks or losses and no CRC
    /// recorded, for another crate's tests, which cannot build a manifest field by field.
    #[must_use]
    pub fn fixture(
        identity: WindowIdentity,
        publications: std::ops::Range<u64>,
        data_directory: String,
        tables: Vec<TableManifest>,
    ) -> Self {
        Self {
            identity,
            publication_first: publications.start,
            publication_end: publications.end,
            events_first: 0,
            events_end: 0,
            wall_ns: None,
            continuous_ns: None,
            awake_ns: None,
            losses: Losses::default(),
            data_directory,
            tables,
            event_batches: 0,
            file_crcs: Vec::new(),
        }
    }

    /// This manifest with `crcs` recorded as its seal records them, one for each of its files,
    /// for another crate's tests.
    #[must_use]
    pub fn with_file_crcs(mut self, crcs: Vec<u32>) -> Self {
        self.record_crcs(crcs);
        self
    }
}

/// The name of a table a window holds or derives, as the schema spells it.
fn table_name(name: &str) -> Option<&'static str> {
    let held = crate::schema::TABLES
        .iter()
        .map(|table| table.name())
        .find(|held| *held == name);
    held.or_else(|| {
        crate::schema::DERIVED_TABLES
            .into_iter()
            .find(|derived| *derived == name)
    })
}

struct Decoder<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Decoder<'a> {
    fn take(&mut self, count: usize) -> io::Result<&'a [u8]> {
        let end = self
            .position
            .checked_add(count)
            .ok_or_else(|| invalid("metadata size"))?;
        let value = self
            .bytes
            .get(self.position..end)
            .ok_or_else(|| invalid("truncated metadata"))?;
        self.position = end;
        Ok(value)
    }

    fn word(&mut self) -> io::Result<u64> {
        let mut word = [0; 8];
        word.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(word))
    }

    fn boolean(&mut self) -> io::Result<bool> {
        match self.word()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("boolean")),
        }
    }

    fn identity(&mut self) -> io::Result<Identity> {
        Ok(Identity([self.word()?, self.word()?]))
    }

    fn bounds(&mut self) -> io::Result<Option<TimeBounds>> {
        let present = self.boolean()?;
        let min = self.word()?;
        let max = self.word()?;
        if present {
            Ok(Some(TimeBounds { min, max }))
        } else {
            if min != 0 {
                return Err(invalid("absent bound payload"));
            }
            if max != 0 {
                return Err(invalid("absent bound payload"));
            }
            Ok(None)
        }
    }

    fn string(&mut self) -> io::Result<&'a str> {
        let length = usize::try_from(self.word()?).map_err(invalid)?;
        if length > DIRECTORY_BYTES_MAX {
            return Err(invalid("string size"));
        }
        std::str::from_utf8(self.take(length)?).map_err(invalid)
    }
}

fn write_bounds(file: &mut impl Write, bounds: Option<TimeBounds>) -> io::Result<()> {
    let words = match bounds {
        Some(bounds) => [1, bounds.min, bounds.max],
        None => [0, 0, 0],
    };
    for word in words {
        file.write_all(&word.to_le_bytes())?;
    }
    Ok(())
}

fn write_string(file: &mut impl Write, value: &str) -> io::Result<()> {
    file.write_all(&u64::try_from(value.len()).map_err(invalid)?.to_le_bytes())?;
    file.write_all(value.as_bytes())
}

pub(crate) fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}
