//! The dashboards Flightdeck ships, each on a page of its own, and how the user arranged each.
use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::Value;

use crate::live_board::{Column, Module, Place, Placed, Sort};
use crate::live_board_bar::tab_show;
use crate::live_board_table::BoardState;
use crate::live_graphs::shipped;
use crate::live_simple::{Part, SIMPLE_ROUTE};

/// A dashboard as Flightdeck ships it. All of them place the graphs of one set, so an App keeps
/// one color on every page and turning to another reads again only what the last left out.
pub(crate) struct Shipped {
    pub(crate) route: &'static str,
    pub(crate) title: &'static str,
    /// The reading its table of Apps is sorted by before the user sorts it.
    sort: Column,
    /// Where its modules stand, none for the one whose description has the graphs too.
    modules: Option<&'static str>,
}

/// The page of the dashboard of the whole Mac, which the window opens at.
pub(crate) const EVERYTHING_ROUTE: &str = "everything";
/// The page of the dashboard about Apps.
pub(crate) const APPS_ROUTE: &str = "apps-dashboard";
/// The page of what keeps coming back.
pub(crate) const REPEATS_ROUTE: &str = "repeats-dashboard";

/// The dashboards in the order of their tabs.
pub(crate) const DASHBOARDS: [Shipped; 6] = [
    Shipped {
        route: EVERYTHING_ROUTE,
        title: "Everything",
        sort: Column::Processor,
        modules: None,
    },
    Shipped {
        route: APPS_ROUTE,
        title: "Apps",
        sort: Column::Processor,
        modules: Some(include_str!("live_board_apps.json")),
    },
    Shipped {
        route: "memory-dashboard",
        title: "Memory",
        sort: Column::Memory,
        modules: Some(include_str!("live_board_memory.json")),
    },
    Shipped {
        route: "disk-dashboard",
        title: "Disk and network",
        sort: Column::Disk,
        modules: Some(include_str!("live_board_disk.json")),
    },
    Shipped {
        route: "power-dashboard",
        title: "Heat and power",
        sort: Column::Power,
        modules: Some(include_str!("live_board_power.json")),
    },
    Shipped {
        route: REPEATS_ROUTE,
        title: "Keeps coming back",
        sort: Column::Processor,
        modules: Some(include_str!("live_board_repeats.json")),
    },
];

impl Shipped {
    /// The dashboard of the page `route`, none for a page that has none. The Simple page has that
    /// of Everything, whose graphs it shows one at a time.
    pub(crate) fn of(route: &str) -> Option<&'static Self> {
        let route = if route == SIMPLE_ROUTE {
            EVERYTHING_ROUTE
        } else {
            route
        };
        DASHBOARDS.iter().find(|dashboard| dashboard.route == route)
    }

    /// Where its modules stand.
    pub(crate) fn modules(&self) -> &'static [Placed] {
        static PLACED: LazyLock<BTreeMap<&str, Vec<Placed>>> = LazyLock::new(|| {
            let placed = DASHBOARDS.iter().filter_map(|dashboard| {
                let modules = serde_json::from_str(dashboard.modules?)
                    .map_err(|error| error.to_string())
                    .and_then(|modules: Value| shipped().graphs.arranged(&modules));
                match modules {
                    Ok(modules) => Some((dashboard.route, modules)),
                    Err(error) => unreachable!("{} is described wrong: {error}", dashboard.title),
                }
            });
            placed.collect()
        });
        PLACED
            .get(self.route)
            .map_or(&shipped().modules, Vec::as_slice)
    }
}

/// The place `module` takes where a dashboard first shows it, that of `first` before any other's,
/// none where no dashboard places it.
pub(crate) fn place_shipped(module: &Module, first: &'static Shipped) -> Option<Place> {
    let mut dashboards = std::iter::once(first).chain(&DASHBOARDS);
    dashboards.find_map(|dashboard| {
        let mut modules = dashboard.modules().iter();
        let (_, place) = modules.find(|(other, _)| other == module)?;
        Some(*place)
    })
}

/// How a dashboard the page does not show was left.
#[derive(Clone)]
pub(crate) struct Left {
    modules: Vec<Placed>,
    kept: Option<Value>,
    sort: Sort,
    flow: Part,
}

impl Left {
    fn first(dashboard: &Shipped) -> Self {
        Self {
            modules: dashboard.modules().to_vec(),
            kept: None,
            sort: Sort {
                column: dashboard.sort,
                reversed: false,
            },
            flow: Part::of(dashboard.sort).unwrap_or_default(),
        }
    }
}

/// The title and the route of each page, in the order of the tabs.
pub(crate) fn pages() -> impl Iterator<Item = (&'static str, &'static str)> {
    let dashboards = DASHBOARDS.iter().map(|page| (page.title, page.route));
    std::iter::once(("Simple", SIMPLE_ROUTE)).chain(dashboards)
}

/// Where the tab of the page `route` stands among the tabs.
pub(crate) fn tab_place(route: &str) -> usize {
    // The tab of the Simple page stands before those of the dashboards.
    let dashboard = DASHBOARDS.iter().position(|page| page.route == route);
    dashboard.map_or(0, |index| index + 1)
}

impl BoardState {
    /// Shows the dashboard of the page `route` as it was left, and leaves the one shown. A page
    /// without a dashboard changes nothing.
    pub(crate) fn turn_to(&mut self, route: &str) {
        if Shipped::of(route).is_some() {
            tab_show(&self.tabs, tab_place(route));
            self.arrange_as(route);
        }
    }

    /// Arranges the modules as the dashboard of the page `route` was left, which `turn_to` shows,
    /// and leaves its tab where it is.
    pub(crate) fn arrange_as(&mut self, route: &str) {
        let Some(next) = Shipped::of(route) else {
            return;
        };
        if next.route == self.shipped.route {
            return;
        }

        let left = self.left.remove(next.route);
        let left = left.unwrap_or_else(|| Left::first(next));
        let shown = Left {
            modules: std::mem::replace(&mut self.dashboard.modules, left.modules),
            kept: std::mem::replace(&mut self.kept, left.kept),
            sort: std::mem::replace(&mut self.sort, left.sort),
            flow: std::mem::replace(&mut self.flow, left.flow),
        };
        self.left.insert(self.shipped.route, shown);
        self.shipped = next;
    }

    /// Gives `dashboard` the arrangement `kept` of it. One that can't be read leaves the shipped
    /// one and says why, and stays kept as it is until the user edits.
    pub(crate) fn restore(
        &mut self,
        dashboard: &'static Shipped,
        kept: Value,
    ) -> Result<(), String> {
        let arranged = self.dashboard.graphs.arranged(&kept);
        let (modules, read) = match arranged {
            Ok(modules) => (modules, Ok(())),
            Err(error) => (dashboard.modules().to_vec(), Err(error)),
        };
        if dashboard.route == self.shipped.route {
            self.dashboard.modules = modules;
            self.kept = Some(kept);
        } else {
            let left = self.left.entry(dashboard.route);
            let left = left.or_insert_with(|| Left::first(dashboard));
            left.modules = modules;
            left.kept = Some(kept);
        }
        read
    }

    /// What the app keeps of each dashboard, none for one as Flightdeck ships it.
    pub(crate) fn kept_each(&self) -> impl Iterator<Item = (&'static str, Option<&Value>)> {
        DASHBOARDS.iter().map(|dashboard| {
            let kept = if dashboard.route == self.shipped.route {
                self.kept.as_ref()
            } else {
                let left = self.left.get(dashboard.route);
                left.and_then(|left| left.kept.as_ref())
            };
            (dashboard.route, kept)
        })
    }
}

#[cfg(test)]
#[path = "live_dashboards_tests.rs"]
mod tests;
