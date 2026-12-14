//! What the readouts of the charts the files drew read of the files besides the charts' lines:
//! which processes behind a point of a disk chart the files knew the bytes of.
use recording_files::apps::KeyKind;
use recording_files::read::{OwnerReading, RankedOwners};

use super::{FilesChart, FilesError, chosen_groups, files_app_key};
use crate::live_chart_view::{APP_DISK_PANEL, DiskCoverage};
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::{ChosenGroups, files_point_seconds, measure_index};

impl LiveDashboard {
    /// Which processes behind `line` of the disk chart `panel_id` the files drew knew the bytes
    /// of at its point `index`. None where the files drew no such point or could not say, which
    /// the error that stopped them says.
    pub(crate) fn files_disk_coverage(
        &self,
        panel_id: &str,
        line: usize,
        index: usize,
    ) -> Option<DiskCoverage> {
        let chart = self.files_chart_shown()?;
        match chart.disk_coverage(panel_id, line, index) {
            Ok(coverage) => coverage,
            Err(error) => {
                eprintln!("Coverage of a disk chart: {error}");
                None
            }
        }
    }
}

impl FilesChart {
    /// Which processes behind `line` of the disk chart `panel_id` the charts drew knew the bytes
    /// of over the seconds of its point `index`: the App's on the Apps page's App disk chart, and
    /// the named group's reads or writes on its group disk chart. None where the charts drew no
    /// such point or the owner had no process in it.
    fn disk_coverage(
        &self,
        panel_id: &str,
        line: usize,
        index: usize,
    ) -> Result<Option<DiskCoverage>, FilesError> {
        let Some(seconds) = files_point_seconds(&self.points, &self.panels_seconds, index) else {
            return Ok(None);
        };
        let second_count = seconds.end - seconds.start;
        let (ranked, owner) = if panel_id == APP_DISK_PANEL {
            let Some(app) = &self.app else {
                return Ok(None);
            };
            let measure = measure_index("disk_bytes");
            let owner = files_app_key(app).map_err(FilesError::Request)?;
            (self.points.ranked_apps_in(measure, seconds), owner)
        } else {
            assert_eq!(panel_id, crate::live_process_history::DISK_PANEL);
            let groups = chosen_groups(self.read_executable.as_deref());
            let ChosenGroups::Named(name) = groups.map_err(FilesError::Request)? else {
                unreachable!("the files draw the disk chart of a group the page names alone");
            };
            let measure = measure_index(["disk_read_bytes", "disk_written_bytes"][line]);
            let owner = (KeyKind::Executable, name);
            (self.points.ranked_groups_in(measure, seconds), owner)
        };
        let ranked = ranked.map_err(FilesError::Read)?;
        let Some(reading) = owner_reading(&ranked, &owner) else {
            return Ok(None);
        };
        // Omitted rows have no known owner. They can make a subtotal incomplete without
        // being members of this App or group. Over a span one member may also occur twice.
        let counts = reading.evidence;
        let losses =
            u128::from(counts.missing) + u128::from(counts.refused) + u128::from(counts.dropped);
        let coverage = match (second_count, reading.known) {
            (1, Some(measured)) if losses == u128::from(reading.unknown) => DiskCoverage::Counted {
                measured,
                unavailable: reading.unknown,
            },
            _ => DiskCoverage::Uncounted {
                partial: counts.incomplete(),
            },
        };
        Ok(Some(coverage))
    }
}

/// What `owner` read, of the owners `ranked`, none where they hold no such owner.
fn owner_reading(ranked: &RankedOwners, (kind, key): &(KeyKind, Vec<u8>)) -> Option<OwnerReading> {
    let owner = ranked
        .ranked()
        .iter()
        .find(|owner| owner.kind == *kind && owner.key == *key)?;
    Some(ranked.reading(owner))
}
