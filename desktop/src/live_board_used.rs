//! What the Apps of a board used over the range, added up once for each read. The keys and the
//! headings say it in every frame, and a drag of the range draws many frames a second.
use std::collections::BTreeMap;

use num_traits::ToPrimitive;
use recording_files::read::By;

use super::{LiveDashboard, Page};
use crate::live_board::Column;
use crate::live_projection::{AppKeyed, BoardApp};
use crate::live_simple::Part;

/// What the Apps used of one part over the range, as the table says it. The graph draws no span the
/// range cuts, so its own means leave out what an App did at the ends.
#[derive(Debug, PartialEq)]
pub(crate) struct AppsUsed {
    /// Each App the graph of the part draws on a layer of its own, from the lowest up, none for
    /// one the table does not tell the part of.
    layers: Vec<Option<f32>>,
    /// Those the graph draws among the others, together.
    pub(crate) others: f32,
    /// Every App together.
    pub(crate) all: f32,
}

impl AppsUsed {
    /// What `apps` used in the unit the graph gives `column`, whose layers are of `layers`, none
    /// where the table tells the part of no App.
    fn of(column: Column, apps: &[BoardApp], layers: &[&AppKeyed]) -> Option<Self> {
        let places = layers.iter().enumerate();
        let places: BTreeMap<&AppKeyed, usize> = places.map(|(place, app)| (*app, place)).collect();
        let used = apps.iter().filter_map(|app| {
            let used = column.graphed(app)?.to_f32()?;
            Some((places.get(&app.key).copied(), used))
        });

        let mut told = false;
        let mut sums = Self {
            layers: vec![None; layers.len()],
            others: 0.0,
            all: 0.0,
        };
        for (place, used) in used {
            told = true;
            sums.all += used;
            match place {
                Some(place) => sums.layers[place] = Some(used),
                None => sums.others += used,
            }
        }
        told.then_some(sums)
    }

    /// What the App of the layer `layer` used, counted from the lowest, none for a layer of
    /// several.
    pub(crate) fn layer(&self, layer: usize) -> Option<f32> {
        self.layers.get(layer).copied().flatten()
    }
}

impl Page {
    /// Adds up what the Apps of the table used over the range, for the graphs as they were last
    /// drawn.
    pub(super) fn apps_used_add(&mut self) {
        let apps = self.board.range.as_ref().map(|table| &table.apps);
        let apps = apps.map_or(&[][..], Vec::as_slice);
        let parts = Part::ALL.into_iter().filter_map(|part| {
            let layers = (0..).map_while(|layer| self.layer_app(part.chart(), layer));
            let layers: Vec<&AppKeyed> = layers.collect();
            let used = AppsUsed::of(part.column()?, apps, &layers)?;
            Some((part.chart(), used))
        });
        let parts = parts.collect();
        self.apps_used = parts;
    }

    /// The App or the process of the layer `layer` of the graph `graph`, counted from the lowest,
    /// none for a layer of several and in a graph that splits neither.
    fn layer_app(&self, graph: &str, layer: usize) -> Option<&AppKeyed> {
        let split = self.graphs.split(graph);
        split.filter(|split| split.by != By::Executable)?;
        self.app_colors.board_app_at(graph, layer)
    }
}

impl LiveDashboard {
    /// What the Apps used of the part `graph` splits over the range the charts show, whatever
    /// second the page shows. None where the table tells it of no App.
    pub(crate) fn files_board_apps_used(&self, graph: &str) -> Option<&AppsUsed> {
        self.files_chart_shown()?.apps_used.get(graph)
    }

    /// As `layer_app`, of the charts the page shows.
    pub(crate) fn board_app_at(&self, graph: &str, layer: usize) -> Option<&AppKeyed> {
        self.files_chart_shown()?.layer_app(graph, layer)
    }
}

#[cfg(test)]
#[path = "live_board_used_tests.rs"]
mod tests;
