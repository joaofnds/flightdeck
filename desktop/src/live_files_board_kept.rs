//! The colors of a board's Apps from one run of Flightdeck to the next, so that quitting it, or an
//! update, repaints no App the user knows by its color.
use std::collections::BTreeMap;

use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;

use super::{APP_COLORS, AppKeyed, AppsPalette, BoardColors, OWNERS_MAX, Palette};

/// The longest name kept, past any App's own. An App with a longer one gets its color anew in each
/// run.
const NAME_BYTES_MAX: usize = 256;
/// The most the colors and the sizes take in the file that keeps them, where every byte of a name
/// is escaped.
pub const COLORS_KEPT_BYTES_MAX: usize = 2 * OWNERS_MAX * (NAME_BYTES_MAX * 6 + 64);

/// The color that is each App's own, by the App's name. The colors stand as they are drawn, since a
/// later Flightdeck may order its own otherwise.
pub type ColorsKept = BTreeMap<String, String>;
/// How large each App was in the graphs, in percent, by the App's name. A newcomer keeps clear of
/// the colors of the large ones, in the next run too.
pub type SizesKept = BTreeMap<String, u8>;

impl BoardColors {
    /// Whether `kept` holds the colors as they are. The window asks at each tick, so this writes no
    /// name to tell. The palette and the file have the Apps in the same order.
    pub(in super::super) fn kept_is(&self, kept: &ColorsKept) -> bool {
        let palette = self.apps.held();
        let owned = palette.owned().take(OWNERS_MAX);
        let owned = owned.filter_map(|(app, color, _)| Some((kept_parts(app)?, color)));
        let kept = kept.iter().map(|(name, color)| {
            let parts = name.split_once(':').unwrap_or(("", name));
            (parts, color.as_str())
        });
        owned.eq(kept)
    }

    pub(in super::super) fn kept(&self) -> ColorsKept {
        let palette = self.apps.held();
        let owned = palette.owned().take(OWNERS_MAX);
        let kept = owned.filter_map(|(app, color, _)| Some((kept_name(app)?, color.to_owned())));
        kept.collect()
    }

    pub(in super::super) fn kept_sizes(&self) -> SizesKept {
        let palette = self.apps.held();
        let owned = palette.owned().take(OWNERS_MAX);
        let kept = owned.filter_map(|(app, _, size)| {
            let percent = (size * 100.0).round().to_u8()?;
            (percent > 0).then_some((kept_name(app)?, percent))
        });
        kept.collect()
    }

    /// The board's colors before it drew anything, with each App of `colors` to have its own, as
    /// large as `sizes` has it.
    pub(in super::super) fn of_kept(colors: &ColorsKept, sizes: &SizesKept) -> Self {
        let percent = |name: &String| sizes.get(name).copied().unwrap_or(0).min(100);
        let mut kept: Vec<_> = colors.iter().collect();
        // Those of an earlier set of colors choose from this one, the largest first.
        kept.sort_by_key(|(name, _)| std::cmp::Reverse(percent(name)));
        let mut apps = Palette::of(APP_COLORS);
        for (name, color) in kept {
            if let Some(app) = kept_app(name) {
                apps.own(&app, (color, f64::from(percent(name)) / 100.0));
            }
        }
        Self::with(AppsPalette::of(apps))
    }

    /// The colors of another board, whose Apps have the colors they have on this one from here on.
    pub(in super::super) fn elsewhere(&self) -> Self {
        Self::with(self.apps.clone())
    }
}

/// How the file names `app`, none for one it does not keep.
fn kept_name(app: &AppKeyed) -> Option<String> {
    let (kind, name) = kept_parts(app)?;
    Some(format!("{kind}:{name}"))
}

/// The word for the kind of `app` and its name, none for one the file does not keep.
fn kept_parts((kind, key): &AppKeyed) -> Option<(&'static str, &str)> {
    let kind = match kind {
        KeyKind::Bundle => "bundle",
        KeyKind::Executable => "executable",
        KeyKind::Ungrouped | KeyKind::Process | KeyKind::Started => return None,
    };
    // macOS cuts a long process name where its field ends, which can split a character.
    let Ok(name) = str::from_utf8(key) else {
        return None;
    };
    (name.len() <= NAME_BYTES_MAX).then_some((kind, name))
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
