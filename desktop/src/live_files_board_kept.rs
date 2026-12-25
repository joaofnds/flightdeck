//! The colors of a board's Apps from one run of Flightdeck to the next, so that quitting it, or an
//! update, repaints no App the user knows by its color.
use std::collections::BTreeMap;

use recording_files::apps::KeyKind;

use super::{AppKeyed, BoardColors, COLORS, FIRSTS_MAX, First, Holders};

/// The longest name kept, past any App's own. An App with a longer one gets its color anew in each
/// run.
const NAME_BYTES_MAX: usize = 1024;
/// The most the colors take in the file that keeps them, where every byte of a name is escaped.
pub const COLORS_KEPT_BYTES_MAX: usize = FIRSTS_MAX * (NAME_BYTES_MAX * 6 + 64);

/// The color that is each App's own, by the App's name. The colors stand as they are drawn, since a
/// later Flightdeck may order its own otherwise.
pub type ColorsKept = BTreeMap<String, String>;

impl BoardColors {
    pub(in super::super) fn kept(&self) -> ColorsKept {
        let firsts = self.apps.firsts.iter();
        let kept = firsts
            .filter_map(|(app, first)| Some((kept_name(app)?, COLORS[first.place].to_owned())));
        kept.collect()
    }

    /// The board's colors before it drew anything, with each App of `kept` to have its own.
    pub(in super::super) fn of_kept(kept: &ColorsKept) -> Self {
        let firsts = kept.iter().filter_map(|(name, color)| {
            let place = COLORS.iter().position(|own| own == color)?;
            let first = First {
                place,
                given: 0,
                drawn: 0,
            };
            Some((kept_app(name)?, first))
        });
        let apps = Holders {
            firsts: firsts.take(FIRSTS_MAX).collect(),
            ..Holders::default()
        };
        Self {
            apps,
            ..Self::default()
        }
    }

    /// The board's colors over another recording, whose Apps have the colors they have in this one.
    pub(in super::super) fn elsewhere(&self) -> Self {
        let apps = Holders {
            firsts: self.apps.firsts.clone(),
            turns: self.apps.turns,
            ..Holders::default()
        };
        Self {
            apps,
            ..Self::default()
        }
    }
}

/// How the file names `app`, none for one it does not keep.
fn kept_name((kind, key): &AppKeyed) -> Option<String> {
    let kind = match kind {
        KeyKind::Bundle => "bundle",
        KeyKind::Executable => "executable",
        KeyKind::Ungrouped | KeyKind::Process => return None,
    };
    // macOS cuts a long process name where its field ends, which can split a character.
    let Ok(name) = str::from_utf8(key) else {
        return None;
    };
    (name.len() <= NAME_BYTES_MAX).then(|| format!("{kind}:{name}"))
}

/// The App the file names `name`, none where a later Flightdeck wrote a kind this one lacks.
fn kept_app(name: &str) -> Option<AppKeyed> {
    let (kind, key) = name.split_once(':')?;
    let kind = match kind {
        "bundle" => KeyKind::Bundle,
        "executable" => KeyKind::Executable,
        _ => return None,
    };
    Some((kind, key.as_bytes().to_vec()))
}
