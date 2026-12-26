//! What stands in the place of macOS's layers in a test, and keeps what it is told to show.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{Bounds, Pixels};

use super::stage::{Actor, Scene, Stage};
use super::time::Way;

/// What the layers were last told to show, by chart.
pub(crate) type Showing = Rc<RefCell<BTreeMap<String, Layer>>>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Layer {
    pub version: u64,
    pub way: Way,
    pub plot: Bounds<Pixels>,
}

pub(crate) struct Told(pub Showing);

impl Stage for Told {
    fn present(&mut self, scene: &Scene<'_>) {
        let layer = |actor: &Actor<'_>| {
            let plotted = actor.plotted.as_ref()?;
            let layer = Layer {
                version: plotted.version,
                way: (**plotted.way).clone(),
                plot: actor.plot,
            };
            Some((actor.key.to_owned(), layer))
        };
        *self.0.borrow_mut() = scene.actors.iter().filter_map(layer).collect();
    }

    #[cfg(feature = "automation")]
    fn stands(&self, _: &str) -> Option<f64> {
        None
    }
}
