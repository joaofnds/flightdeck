//! Viewer-only recording interpretation. No collector calls this allocating adapter.
#[cfg(test)]
mod allocation_tests;
pub mod app_process_groups_history;
pub mod apps;
pub mod byte_budget;
mod byte_display;
mod cancellation;
mod cpu_detail;
mod cpu_history;
mod cpu_history_sample;
mod data;
mod live;
mod live_app_history;
pub mod live_app_response;
pub mod live_apps;
mod live_fan_history;
mod live_raw;
mod metric_view;
mod metrics;
pub mod recording;
pub mod ring_tick;
#[cfg(test)]
mod root_fixture;
mod selection;
mod session;
pub mod store;

pub use cancellation::Cancellation;
pub use live::LiveSession;
pub use live::app_parts::WindowParts;
pub use live::app_ranks::WindowRanks;
pub(crate) use live::attribution_history as app_attribution_history;
pub use live::attribution_history::{
    APP_ATTRIBUTION_HISTORIES_RESPONSE_BYTES_MAX, AppAttributionHistories, AppAttributionMetric,
};
pub use live::window::{ObservationKey, Window};
/// The most bytes the live App history caches, which every App history response reports.
pub use live_app_history::BYTES_MAX as APP_HISTORY_BYTES_MAX;
pub(crate) use selection::ChartPoint;
pub use selection::{EarlierTail, Selection, SelectionFields, TrendPoint, Trends};
#[cfg(any(test, feature = "fixtures"))]
pub use session::reach_of_readings;
pub use session::{
    CHARTED_SECONDS, CONTEXT_AFTER_SECONDS, EARLIER_STRIDE_SECONDS, LEAD_IN_SECONDS,
    LOADED_SECONDS, NumberReach, Session, number_path, number_reach, tail_limit_second,
};
