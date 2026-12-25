//! The colors of a board's Apps from one run of Flightdeck to the next, so that quitting it, or an
//! update, repaints no App the user knows by its color.
use std::collections::BTreeMap;

use recording_files::apps::KeyKind;

use super::{AppKeyed, BoardColors, COLORS, OWNERS_MAX, Palette};

/// The longest name kept, past any App's own. An App with a longer one gets its color anew in each
/// run.
const NAME_BYTES_MAX: usize = 256;
/// The most the colors take in the file that keeps them, where every byte of a name is escaped.
pub const COLORS_KEPT_BYTES_MAX: usize = OWNERS_MAX * (NAME_BYTES_MAX * 6 + 64);

/// The color that is each App's own, by the App's name. The colors stand as they are drawn, since a
/// later Flightdeck may order its own otherwise.
pub type ColorsKept = BTreeMap<String, String>;

impl BoardColors {
    pub(in super::super) fn kept(&self) -> ColorsKept {
        let owned = self.apps.owned().take(OWNERS_MAX);
        let kept = owned.filter_map(|(app, color)| Some((kept_name(app)?, color.to_owned())));
        kept.collect()
    }

    /// The board's colors before it drew anything, with each App of `kept` to have its own.
    pub(in super::super) fn of_kept(kept: &ColorsKept) -> Self {
        let mut apps = Palette::of(&COLORS);
        for (name, color) in kept {
            if let Some(app) = kept_app(name) {
                apps.own(&app, color);
            }
        }
        Self::with(apps)
    }

    /// The board's colors over another recording, whose Apps have the colors they have in this one.
    pub(in super::super) fn elsewhere(&self) -> Self {
        Self::with(self.apps.clone())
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
