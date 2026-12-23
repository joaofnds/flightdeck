use gpui::{Context, IntoElement, div, prelude::*, px, rgb};
use num_traits::ToPrimitive;
use recording_files::lines::{GpuStatistic, Line};
use serde_json::Value;

use crate::charts::{GRID, MUTED, PANEL, TEXT};
use crate::live_chart_view::timeline::{self, timeline_heading_text};
use crate::live_dashboard::LiveDashboard;
use crate::live_projection::files_projection::GPU_DRIVER_DETAILS;
use crate::live_projection::{hardware_reading, quantity};

pub fn clock(second: u64, seconds: bool) -> String {
    crate::chart_axes::clock(second, seconds)
}

pub(crate) struct StateReading {
    pub label: &'static str,
    pub reading: &'static str,
    pub changed: bool,
}

impl LiveDashboard {
    /// The prototype's row of three compact cards: memory pressure, thermal pressure, and
    /// cooling and battery. They share the chart grid's columns.
    pub fn overview_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let [pressure, thermal] = self
            .overview_status_panels()
            .map(|panel| panel.map(|panel| self.live_timeline(panel, timeline::BAND_COMPACT, cx)));

        let charts = div()
            .grid()
            .grid_cols(match self.reading_chart_columns() {
                1 => 1,
                2 => 2,
                _ => 3,
            })
            .gap(px(8.0))
            .child(div().flex().min_w_0().children(pressure))
            .child(div().flex().min_w_0().children(thermal))
            .child(self.overview_cooling());
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(self.state_readings())
            .child(charts)
    }

    pub(crate) fn overview_states(&self) -> [StateReading; 3] {
        let summary = self.shown_summary();
        [
            StateReading {
                label: "Memory pressure",
                reading: crate::live_views::pressure(&summary["pressure"]),
                changed: summary["memory_pressure_changed"] == true,
            },
            StateReading {
                label: "Thermal state",
                reading: crate::live_thermal_pressure::thermal_state_text(summary),
                changed: summary["thermal_state_changed"] == true,
            },
            StateReading {
                label: "Thermal pressure",
                reading: crate::live_thermal_pressure::thermal_pressure_text(summary),
                changed: summary["thermal_pressure_changed"] == true,
            },
        ]
    }

    /// Keep a place for each verdict so the charts stay still when an event arrives.
    fn state_readings(&self) -> gpui::Div {
        let time = self
            .shown_second()
            .map_or_else(|| "Unavailable".into(), |s| clock(s, true));
        let compact = self.reading_chart_columns() < 3;
        let rows = self.overview_states().map(|state| {
            let change = state.changed.then(|| {
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(crate::charts::BLUE))
                    .child("Changed")
            });
            div()
                .flex()
                .when(!compact, gpui::Styled::flex_1)
                .items_center()
                .gap(px(8.0))
                .child(div().text_color(rgb(MUTED)).child(state.label))
                .child(state.reading)
                .children(change)
        });
        overview_context_card("states").child(
            div()
                .flex()
                .when(compact, gpui::Styled::flex_col)
                .gap(px(if compact { 4.0 } else { 16.0 }))
                .text_size(px(12.0))
                .line_height(px(18.0))
                .child(div().text_color(rgb(MUTED)).child(time))
                .children(rows),
        )
    }

    /// The timelines the status row draws where the page has them: memory pressure, then the
    /// thermal pressure.
    pub(crate) fn overview_status_panels(&self) -> [Option<&std::rc::Rc<crate::data::Panel>>; 2] {
        [
            "live-memory-pressure",
            crate::live_projection::THERMAL_PRESSURE_ID,
        ]
        .map(|id| self.panels.iter().take(64).find(|panel| panel.id == id))
    }

    /// The prototype's battery state row: the compact charging timeline and a details card
    /// with health, cycle count and the adapter's rating.
    pub fn battery_state(
        &self,
        panel: Option<&std::rc::Rc<crate::data::Panel>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let details = quantity_panel(
            "battery-details",
            "Battery details",
            BATTERY_HELP,
            self.battery_details_quantities(),
        );

        div()
            .grid()
            .grid_cols(match self.reading_chart_columns() {
                1 => 1,
                _ => 2,
            })
            .gap(px(8.0))
            .child(
                div().flex().min_w_0().children(
                    panel.map(|panel| self.live_timeline(panel, timeline::BAND_COMPACT, cx)),
                ),
            )
            .child(details)
            .into_any_element()
    }

    /// The Battery details card's readings, each with its key and its label.
    pub(crate) fn battery_details_quantities(&self) -> Vec<Quantity> {
        let [health, cycles, adapter] = self.battery_details_readings();

        vec![
            ("health", "Health", health),
            ("cycles", "Cycles", cycles),
            ("adapter", "Adapter rating", adapter),
        ]
    }

    /// What the Battery details card reads of the second the page shows: the battery's health,
    /// its cycle count and the adapter's rating, in that order.
    pub(crate) fn battery_details_readings(&self) -> [String; 3] {
        let summary = self.shown_summary();
        let battery = &summary["battery"];

        [
            hardware_reading(battery, "health_percent", "%", 1),
            hardware_reading(battery, "cycle_count", "", 0),
            quantity(battery, "adapter_watts", "W", 1.0),
        ]
    }
}

const SENSOR_HELP: &str = "The sensor's temperature at the selected second, as the collector \
    read it from the SMC. A second without a reading shows Unavailable.";

impl LiveDashboard {
    /// The Energy page's cooling charts: fan speed beside the thermal pressure, then the fans'
    /// readings at the selected time across their width. The prototype leaves no gap between
    /// the two rows.
    pub fn energy_cooling(
        &self,
        panels: &[&Option<std::rc::Rc<crate::data::Panel>>; 2],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let columns = match self.reading_chart_columns() {
            1 => 1,
            _ => 2,
        };
        let cell = |panel: &Option<std::rc::Rc<crate::data::Panel>>, cx: &mut Context<Self>| {
            let chart = panel.as_ref().map(|panel| {
                if panel.kind == "timeline" {
                    self.live_timeline(panel, crate::live_chart_view::timeline::BAND_FULL, cx)
                } else {
                    self.live_chart(panel, cx).into_any_element()
                }
            });
            div().flex().min_w_0().children(chart)
        };

        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .grid()
                    .grid_cols(columns)
                    .gap(px(8.0))
                    .child(cell(panels[0], cx))
                    .child(cell(panels[1], cx)),
            )
            .child(quantity_panel_with_rows(
                "fan-readings",
                "At the selected time",
                FAN_HELP,
                self.energy_cooling_quantities(),
                FAN_ROWS_MIN,
            ))
            .into_any_element()
    }

    /// Each fan channel's speed at the second the page shows, with its key and its label.
    pub(crate) fn energy_cooling_quantities(&self) -> Vec<Quantity> {
        const CHANNELS: [(&str, &str); crate::live_projection::FAN_CHANNELS_MAX] = [
            ("fan0", "Fan channel 0"),
            ("fan1", "Fan channel 1"),
            ("fan2", "Fan channel 2"),
            ("fan3", "Fan channel 3"),
            ("fan4", "Fan channel 4"),
            ("fan5", "Fan channel 5"),
            ("fan6", "Fan channel 6"),
            ("fan7", "Fan channel 7"),
            ("fan8", "Fan channel 8"),
            ("fan9", "Fan channel 9"),
        ];
        let summary = self.shown_summary();
        let count = summary["fan_rpm"].as_array().map_or(0, Vec::len);
        if count == 0 {
            return vec![("fans", "Fans", "Unavailable".into())];
        }
        CHANNELS
            .into_iter()
            .take(count)
            .enumerate()
            .map(|(channel, (key, label))| (key, label, overview_context_fan(summary, channel)))
            .collect()
    }

    pub(crate) fn smc_temperature_note(&self) -> String {
        let Some(sample) = self.files_temperatures() else {
            return "Unavailable at the selected time".into();
        };

        let total = sample.readings.len();
        let measured = sample
            .readings
            .iter()
            .filter(|sensor| sensor.celsius.is_some())
            .count();
        let partial = if sample.complete {
            ""
        } else {
            "Partial sensor list · "
        };
        // Flightdeck 0.6.23 and earlier repeat a list for up to ten seconds.
        let age = std::time::Duration::from_nanos(sample.age_ns);
        let age = if age.is_zero() {
            String::new()
        } else {
            format!(" · Sample age {:.1} s", age.as_secs_f64())
        };

        format!("{partial}{measured} of {total} measured · Hottest first{age}")
    }

    pub(crate) fn smc_temperature_columns(&self) -> u16 {
        // The dashboard and the section inset each side by 24 and 12 points respectively.
        let width = self.viewport_size.width - px(crate::live_views::chrome::SIDEBAR_WIDTH + 74.0);
        (2..=8_u16)
            .take_while(|columns| width >= px(180.0 * f32::from(*columns)))
            .last()
            .unwrap_or(1)
    }

    // Four lines per list item keep even a full second of machine readings well
    // below the list's 4,096-item limit in a single-column window.
    pub(crate) fn smc_temperatures_per_row(&self) -> usize {
        4 * usize::from(self.smc_temperature_columns())
    }

    pub(crate) fn smc_temperature_cells(
        &self,
        first: usize,
    ) -> impl Iterator<Item = (String, String, Option<f32>)> {
        let readings = self
            .files_temperatures()
            .map_or(&[][..], |sample| &sample.readings);

        readings
            .iter()
            .skip(first)
            .take(self.smc_temperatures_per_row())
            .map(|sensor| {
                let bytes = sensor.key.to_be_bytes();
                let key = if bytes.iter().all(u8::is_ascii_graphic) {
                    bytes.map(char::from).into_iter().collect()
                } else {
                    format!("0x{:08X}", sensor.key)
                };
                let reading = match sensor.celsius {
                    Some(celsius) if celsius < 0.1 => "<0.1 °C".into(),
                    Some(celsius) => format!("{celsius:.1} °C"),
                    None => "Unavailable".into(),
                };
                (key, reading, sensor.celsius)
            })
    }

    pub(crate) fn smc_temperature_row(&self, first: usize) -> gpui::Div {
        let cells = self.smc_temperature_cells(first).map(|(key, reading, _)| {
            let selector = format!("smc:{key}:{reading}");
            div()
                .debug_selector(move || selector.clone())
                .flex()
                .justify_between()
                .border_t_1()
                .border_color(rgb(GRID))
                .pt(px(6.0))
                .child(div().text_color(rgb(MUTED)).child(key))
                .child(div().font_weight(gpui::FontWeight::MEDIUM).child(reading))
        });

        div()
            .grid()
            .grid_cols(self.smc_temperature_columns())
            .gap(px(8.0))
            .gap_x(px(16.0))
            .text_size(px(12.0))
            .line_height(px(18.0))
            .text_color(rgb(TEXT))
            .children(cells)
    }

    /// The prototype's temperature row: the component's chart beside a card with its sensor
    /// at the selected time, read from the summary key `sensor_key`.
    pub fn temperature(
        &self,
        sensor_key: &'static str,
        label: &'static str,
        panel: Option<&std::rc::Rc<crate::data::Panel>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let details = quantity_panel(
            "temperature-now",
            "At the selected time",
            SENSOR_HELP,
            self.temperature_quantities(sensor_key, label),
        );

        self.chart_with_details(panel, details, cx)
    }

    pub fn gpu_driver_details(
        &self,
        panel: Option<&std::rc::Rc<crate::data::Panel>>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let details = quantity_panel(
            "gpu-driver-details",
            "Driver at the selected time",
            GPU_DRIVER_HELP,
            self.gpu_driver_quantities(),
        );

        self.chart_with_details(panel, details, cx)
    }

    pub(crate) fn gpu_driver_quantities(&self) -> Vec<Quantity> {
        let summary = self.shown_summary();
        GPU_DRIVER_DETAILS
            .into_iter()
            .map(|(key, label, line)| {
                let reading = match line {
                    Line::GpuDriver(
                        GpuStatistic::DriverInUseBytes | GpuStatistic::TiledSceneBytes,
                    ) => quantity(summary, key, "GiB", 1_073_741_824.0),
                    _ => summary[key]
                        .as_u64()
                        .map_or_else(|| "Unavailable".into(), |value| value.to_string()),
                };
                (key, label, reading)
            })
            .collect()
    }

    fn chart_with_details(
        &self,
        panel: Option<&std::rc::Rc<crate::data::Panel>>,
        details: gpui::Div,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .grid()
            .grid_cols(match self.reading_chart_columns() {
                1 => 1,
                _ => 2,
            })
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .children(panel.map(|panel| self.live_chart(panel, cx))),
            )
            .child(details)
            .into_any_element()
    }

    /// The sensor's temperature at the second the page shows, read from the summary key
    /// `sensor_key`, with its key and the label `label`.
    pub(crate) fn temperature_quantities(
        &self,
        sensor_key: &'static str,
        label: &'static str,
    ) -> Vec<Quantity> {
        let reading = hardware_reading(self.shown_summary(), sensor_key, " °C", 1);

        vec![("temperature", label, reading)]
    }
}

// Reserve space for two readings during startup without naming an unseen fan.
const FAN_ROWS_MIN: usize = 2;

const FAN_HELP: &str = "Each fan channel's speed at the selected second.";

const GPU_DRIVER_HELP: &str = "The GPU driver's readings at this second. Split scenes and \
    recoveries are counts as reported. The units of allocated PB size and the time base \
    of the last recovery are unknown, so both show the raw numbers.";

const BATTERY_HELP: &str = "Health compares the full-charge capacity with the design \
    capacity. The adapter rating is the charger's limit, not a measurement of the power drawn.";

const COOLING_HELP: &str = "The SoC temperature, each fan channel's speed and the battery's \
    charge at the selected second, as the collector read them from the SMC and the battery.";

struct ContextReading {
    key: &'static str,
    label: &'static str,
}

impl LiveDashboard {
    fn overview_cooling(&self) -> gpui::Div {
        quantity_panel_with_rows(
            "cooling-battery",
            "Cooling and battery",
            COOLING_HELP,
            self.overview_cooling_quantities(),
            FAN_ROWS_MIN + 2,
        )
    }

    /// The "Cooling and battery" card's readings, each with its key and its label.
    pub(crate) fn overview_cooling_quantities(&self) -> Vec<Quantity> {
        let summary = self.shown_summary();
        let soc = hardware_reading(summary, "soc_celsius", " °C", 1);
        let charge = hardware_reading(&summary["battery"], "charge_percent", "%", 1);
        let mut readings = self.energy_cooling_quantities();
        readings.insert(0, ("soc", "SoC temperature", soc));
        readings.push(("charge", "Battery charge", charge));
        readings
    }
}

/// The prototype's list of labelled readings, ten pixels apart.
fn quantity_list(rows: impl IntoIterator<Item = gpui::Div>) -> gpui::Div {
    div().flex().flex_col().gap(px(10.0)).children(rows)
}

/// A labelled reading of a card: its key, its label and its text.
pub(crate) type Quantity = (&'static str, &'static str, String);

/// A prototype panel of labelled readings: its heading with an About control, then each reading
/// as a key, a label and its value.
pub(crate) fn quantity_panel(
    key: &'static str,
    title: &str,
    help: &str,
    readings: Vec<Quantity>,
) -> gpui::Div {
    quantity_panel_with_rows(key, title, help, readings, 0)
}

fn quantity_panel_with_rows(
    key: &'static str,
    title: &str,
    help: &str,
    readings: Vec<Quantity>,
    minimum: usize,
) -> gpui::Div {
    let blanks =
        (readings.len()..minimum).map(|_| quantity_row().border_color(rgb(PANEL)).child(" "));
    let rows = readings.into_iter().map(|(key, label, reading)| {
        overview_context_reading(&ContextReading { key, label }, reading)
    });
    overview_context_card(key)
        .child(timeline_heading_text(title, help.to_owned(), "About"))
        .child(quantity_list(rows.chain(blanks)))
}

pub(crate) fn overview_context_card(key: &'static str) -> gpui::Div {
    div()
        .debug_selector(move || format!("overview-context:{key}"))
        .min_w_0()
        .flex()
        .flex_col()
        .rounded(px(12.0))
        .border_1()
        .border_color(rgb(crate::charts::LINE))
        .bg(rgb(PANEL))
        .px(px(12.0))
        .pt(px(8.0))
        .pb(px(8.0))
        .text_color(rgb(TEXT))
}

fn quantity_row() -> gpui::Div {
    div()
        .flex()
        .justify_between()
        .gap(px(12.0))
        .py(px(8.0))
        .border_b_1()
        .border_color(rgb(GRID))
        .text_size(px(13.0))
}

fn overview_context_reading(specification: &ContextReading, reading: String) -> gpui::Div {
    let key = specification.key;
    let selector = format!("overview-context:{key}:{reading}");
    quantity_row()
        .debug_selector(move || selector.clone())
        .child(div().text_color(rgb(MUTED)).child(specification.label))
        .child(div().font_weight(gpui::FontWeight::BOLD).child(reading))
}

fn overview_context_fan(summary: &Value, channel: usize) -> String {
    assert!(channel < crate::live_projection::FAN_CHANNELS_MAX);
    let Some(value) = summary["fan_rpm"].get(channel).and_then(Value::as_f64) else {
        return "Unavailable".into();
    };

    if !value.is_finite() {
        return "Unavailable".into();
    }

    if value < 0.0 {
        return "Unavailable".into();
    }

    match value.to_f32() {
        Some(value) => format!("{} rpm", crate::live_projection::fixed_text(value, 0)),
        None => "Unavailable".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_clock_is_fixed_width_and_refuses_unrepresentable_time() {
        // Local timezone varies, but valid clock labels retain their HH:MM[:SS] shape.
        let short = clock(1_700_000_000, false);
        let long = clock(1_700_000_000, true);
        assert_eq!(short.len(), 5);
        assert_eq!(long.len(), 8);
        assert_eq!(&short[2..3], ":");
        assert_eq!(&long[5..6], ":");
        assert_eq!(clock(u64::MAX, true), "Unavailable");
    }
}
