//! Bounded, separate-process persistence of the collector's published measurements.
pub mod aligned_pages;
#[cfg(test)]
mod allocation_tests;
pub mod app_tables;
mod battery;
pub mod canonical;
#[cfg(test)]
mod changed_after_seal_fixture;
pub mod disks;
mod encoder;
pub mod engine;
pub mod event_observation;
pub mod event_recovery;
pub mod event_table;
pub mod identity;
mod identity_encoder;
mod metadata;
mod optional_column;
mod owned_identity;
pub mod query;
mod reader;
pub mod resources;
pub mod retention;
pub mod schema;
pub mod sealed_apps;
mod store;
mod system;
mod temperatures;
pub mod tick_rows;
pub mod transaction;
mod window;
pub mod window_ticks;
pub mod worker;

pub use owned_identity::IdentitySource;

pub use engine::changed_after_seal;
pub use metadata::{Losses, Manifest, TimeBounds};
pub use reader::{require_numeric_source, tick_buffer};
pub use store::{
    BatchFact, FileIdentity, FiniteEventRows, FiniteEvents, IndexFact, InheritedAttempt,
    InventoryStep, InventoryWork, LossPublication, NormalProof, NormalPublication,
    OrdinaryRecovery, OriginalFile, OriginalInventory, OriginalPlacement, ProofStep,
    PublicationLedger, PublicationStep, PublicationWork, RegisteredAttempt, RegisteredFile,
    RowPublication, RowPublicationStep, Store, commitment_path, ownership_contended,
    read_committed, reread_committed,
};

pub use encoder::{
    Encoder, TableManifest, WRITE_BUFFER_BYTES, encode_derived, frame, frame_bytes, table_columns,
};
pub use schema::SCHEMA_VERSION;
pub use window::{Limits, NumberedEvent, Observation, STAGED_BYTES_MAX, Window, WindowIdentity};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Bound(&'static str),
    Engine(polars::error::PolarsError),
    Io(std::io::Error),
    /// A selected second the retention period no longer covers.
    SecondExpired,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bound(message) => write!(formatter, "persistence bound: {message}"),
            Self::Engine(error) => write!(formatter, "persistence engine: {error}"),
            Self::Io(error) => write!(formatter, "persistence I/O: {error}"),
            Self::SecondExpired => write!(formatter, "the selected second has expired"),
        }
    }
}
impl std::error::Error for Error {}
impl From<polars::error::PolarsError> for Error {
    fn from(error: polars::error::PolarsError) -> Self {
        if from_changed_after_seal(&error) {
            return Self::Io(engine::changed_after_seal_error());
        }
        Self::Engine(error)
    }
}

/// Whether `error`, inside the contexts Polars wraps a scan's error in, refuses a saved minute's
/// file changed after its seal, so that refusal reaches every consumer as one kind.
fn from_changed_after_seal(error: &polars::error::PolarsError) -> bool {
    use polars::error::PolarsError;
    // More contexts than a plan wraps one scan's error in.
    const CONTEXTS_MAX: usize = 64;
    let mut current = error;
    for _context in 0..CONTEXTS_MAX {
        match current {
            PolarsError::IO { error, .. } => return changed_after_seal(error),
            PolarsError::Context { error, .. } | PolarsError::ExprContext { error, .. } => {
                current = error;
            }
            _ => return false,
        }
    }
    false
}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

pub mod work;
