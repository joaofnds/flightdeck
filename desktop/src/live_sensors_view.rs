//! The module of every temperature sensor the Mac has.
use gpui::{AnyElement, Context, Pixels};

use super::board_cells::{Cells, Order};
use crate::live_board::Module;
use crate::live_dashboard::LiveDashboard;
use crate::live_sensors::{SensorsListed, sensors, sensors_detail};
use crate::live_words::sensor_words;

pub(crate) const SENSORS_TITLE: &str = "Temperature sensors";

/// The least room a sensor takes.
const COLUMN_WIDTH_MIN: f32 = 86.0;

impl LiveDashboard {
    /// Which sensors the page lists. The files hold their readings apart from the lines.
    pub(crate) fn sensors_listed(&self) -> SensorsListed {
        let mut modules = self.board.dashboard.modules.iter();
        let stands = self.board_shown()
            && !self.simple_shown()
            && modules.any(|(module, _)| *module == Module::Sensors);
        if stands {
            SensorsListed::Every
        } else {
            SensorsListed::None
        }
    }

    /// The module of the sensors, in a module `width` wide.
    pub(super) fn sensors(&self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let survey = self.files_board_temperatures();
        // Before the first reading the module says nothing, as the graphs do.
        let detail = if self.files_summary().is_some() {
            self.sensors_said()
        } else {
            String::new()
        };
        let listed = survey.into_iter().flat_map(sensors);
        let cells = Cells {
            title: SENSORS_TITLE,
            detail,
            listed: listed
                .map(|(name, reading)| (name.into(), reading))
                .collect(),
            words: |name| Some(sensor_words(name)),
            order: Order::Across,
            column_width_min: COLUMN_WIDTH_MIN,
            scroll: self.board.sensors.clone(),
        };
        self.board_cells(cells, width, cx)
    }

    /// What the module says of the sensors together.
    fn sensors_said(&self) -> String {
        let when = self.board_readouts_when();
        let let_go = self.readouts_span().is_some();
        sensors_detail(self.files_board_temperatures(), (&when, let_go))
    }

    /// What the module says, for a command that reads it, null where the page has none.
    #[cfg(feature = "automation")]
    pub(super) fn sensors_report(&self) -> serde_json::Value {
        if self.sensors_listed() == SensorsListed::None {
            return serde_json::Value::Null;
        }
        let survey = self.files_board_temperatures();
        let listed = survey.into_iter().flat_map(sensors);
        let listed = listed
            .map(|(name, reading)| serde_json::json!({"name": name, "reading": reading}))
            .collect::<Vec<_>>();
        serde_json::json!({
            "detail": self.sensors_said(),
            "sensors": listed,
        })
    }
}
