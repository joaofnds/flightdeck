//! Native Polars plans and typed materialization for recording queries.

mod admission;
mod admitted_file;
mod admitted_table;
mod cells;
mod event_source;
mod file_crc;
pub(crate) mod frame_lease;
mod native_metadata;
mod scan;
mod sources;
mod startup;

#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::{Arc, Mutex};

use polars::lazy::frame::InProcessQuery;
use polars::prelude::{DataFrame, IntoLazy, LazyFrame, SchemaRef};
use polars::sql::SQLContext;

use crate::{Error, Result};

pub use admission::COLUMNS_MAX as PARQUET_COLUMNS_MAX;
pub use admission::EXPANDED_BYTES_MAX as PARQUET_EXPANDED_BYTES_MAX;
pub use admitted_file::{AdmissionRefusal, AdmittedFile};
pub(crate) use admitted_table::RawTableWork;
pub use admitted_table::{AdmittedColumns, AdmittedReadRefusal, AdmittedTable, DecodeLimits};
pub use cells::{Cells, FromCell, Row};
pub use event_source::EventSourcePin;
pub(crate) use file_crc::crc32c_of_file;
pub use file_crc::{
    ChangedAfterSeal, FileCrc, changed_after_seal, changed_after_seal_error, crc32c, crc32c_append,
};
pub use scan::scan;
pub use sources::PARQUET_SOURCES_MAX;
pub use startup::{THREAD_DEFAULTS, ThreadCounts, initialize_process, initialize_process_with};

/// The table functions polars-sql dispatches, which read the file a statement names. It compiles
/// in only those of the features the workspace enables, `read_parquet` among them, and the engine
/// refuses all four, so enabling another feature reads no file either.
const TABLE_FUNCTIONS: [&str; 4] = ["read_csv", "read_ipc", "read_json", "read_parquet"];

/// Refuses `sql` where any part of any relation's name, in any FROM, join or subquery, is a table
/// function's. polars-sql dispatches a relation with arguments on its first part and lowercases
/// it, and a name's last part alone would let `read_parquet.x('<path>')` through, so every part
/// is checked.
fn plan_table_functions(sql: &str) -> Result<()> {
    let relations = polars::sql::extract_table_identifiers(sql, true, false)?;
    for relation in &relations {
        for part in relation.split('.') {
            if TABLE_FUNCTIONS.contains(&part.to_lowercase().as_str()) {
                return Err(Error::Bound("SQL table function"));
            }
        }
    }

    Ok(())
}

pub struct Engine {
    context: Mutex<SQLContext>,
    execution: Mutex<()>,
    interrupt: Arc<InterruptHandle>,
    sources: Mutex<sources::Sources>,
}

#[derive(Default)]
pub struct InterruptHandle {
    query: Mutex<Option<Arc<InProcessQuery>>>,
}

impl Engine {
    #[must_use]
    pub fn new() -> Self {
        Self {
            context: Mutex::new(SQLContext::new()),
            execution: Mutex::new(()),
            interrupt: Arc::new(InterruptHandle::default()),
            sources: Mutex::new(sources::Sources::new()),
        }
    }

    pub fn register(&self, name: &str, frame: DataFrame) -> Result<()> {
        self.register_lazy(name, frame.lazy())
    }

    pub fn register_lazy(&self, name: &str, frame: LazyFrame) -> Result<()> {
        self.context
            .lock()
            .map_err(|_| Error::Bound("query context poisoned"))?
            .register(name, frame);
        Ok(())
    }

    pub fn unregister(&self, name: &str) -> Result<()> {
        self.context
            .lock()
            .map_err(|_| Error::Bound("query context poisoned"))?
            .unregister(name);
        Ok(())
    }

    /// Returns a stable SQL relation for one admitted immutable file, without Hive inference.
    /// The context retains at most 128 saved scan relations; call again before reusing old SQL.
    pub fn parquet_source(&self, path: &Path, crc: FileCrc) -> Result<String> {
        // Other context operations acquire no source lock, so this order cannot be reversed.
        let mut sources = self
            .sources
            .lock()
            .map_err(|_| Error::Bound("query sources poisoned"))?;
        let mut context = self
            .context
            .lock()
            .map_err(|_| Error::Bound("query context poisoned"))?;

        sources.parquet_source(&mut context, path, crc)
    }

    /// Returns the relation `derive` builds over one admitted immutable file for `kind`.
    /// The relation is derived once and reused while the file's registration is retained,
    /// so `derive` must depend only on the file's contents and `kind`. Refusals are not kept.
    pub fn parquet_relation(
        &self,
        path: &Path,
        crc: FileCrc,
        kind: &'static str,
        derive: impl FnOnce(&Self, &str) -> Result<String>,
    ) -> Result<String> {
        let source = self.parquet_source(path, crc)?;
        let retained = self
            .sources
            .lock()
            .map_err(|_| Error::Bound("query sources poisoned"))?
            .relation(&source, kind);
        if let Some(relation) = retained {
            return Ok(relation);
        }

        let relation = derive(self, &source)?;

        self.sources
            .lock()
            .map_err(|_| Error::Bound("query sources poisoned"))?
            .relation_retain(&source, kind, &relation);

        Ok(relation)
    }

    /// Plans `sql`, refusing a statement that names a SQL table function, since that reads a file
    /// no admission and no CRC check has seen.
    pub fn plan(&self, sql: &str) -> Result<LazyFrame> {
        crate::work::record(|counts| counts.sql_plans += 1);
        plan_table_functions(sql)?;
        Ok(self
            .context
            .lock()
            .map_err(|_| Error::Bound("query context poisoned"))?
            .execute(sql)?)
    }

    pub fn query(&self, sql: &str) -> Result<DataFrame> {
        self.collect(self.plan(sql)?)
    }

    pub fn schema(&self, source: &str) -> Result<SchemaRef> {
        Ok(self
            .plan(&format!("SELECT * FROM {source}"))?
            .collect_schema()?)
    }

    #[must_use]
    pub fn interrupt_handle(&self) -> Arc<InterruptHandle> {
        Arc::clone(&self.interrupt)
    }

    pub fn collect(&self, plan: LazyFrame) -> Result<DataFrame> {
        crate::work::record(|counts| counts.collections += 1);
        crate::work::ingestion::record_content(crate::work::ingestion::Kind::NativeCollect, 0);
        let execution = self
            .execution
            .lock()
            .map_err(|_| Error::Bound("query execution poisoned"))?;
        let query = Arc::new(plan.collect_concurrently()?);
        self.interrupt.query_install(Arc::clone(&query))?;

        let result = query.fetch_blocking().map_err(Error::from);
        self.interrupt.query_clear()?;
        drop(execution);

        result
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl InterruptHandle {
    /// Whether the engine runs a query that `interrupt` stops. Polars may start a query's
    /// work before the engine holds the query, and an interrupt in that gap stops nothing.
    pub fn running(&self) -> Result<bool> {
        let query = self
            .query
            .lock()
            .map_err(|_| Error::Bound("query interruption poisoned"))?;

        Ok(query.is_some())
    }

    pub fn interrupt(&self) -> Result<()> {
        let query = self
            .query
            .lock()
            .map_err(|_| Error::Bound("query interruption poisoned"))?;

        if let Some(query) = &*query {
            query.cancel();
        }

        Ok(())
    }

    fn query_install(&self, query: Arc<InProcessQuery>) -> Result<()> {
        let mut current = self
            .query
            .lock()
            .map_err(|_| Error::Bound("query interruption poisoned"))?;

        assert!(current.is_none());
        *current = Some(query);

        Ok(())
    }

    fn query_clear(&self) -> Result<()> {
        let mut current = self
            .query
            .lock()
            .map_err(|_| Error::Bound("query interruption poisoned"))?;

        assert!(current.is_some());
        *current = None;

        Ok(())
    }
}
