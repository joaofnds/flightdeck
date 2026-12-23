//! What the user set in the live window and expects to find again: where the window stands
//! and how large it is, the page it shows, the stretch of time the charts show, and the chart
//! series hidden from their legends. One file holds them, so they outlast closing the window
//! and quitting the app.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use gpui::{
    App, Bounds, DisplayId, Entity, Global, Pixels, Size, Window, WindowBounds, point, px, size,
};
use serde::{Deserialize, Serialize};

use crate::live_dashboard::LiveDashboard;
use crate::live_projection::EVERYTHING_ROUTE;
use crate::live_routes::ROUTES;
use crate::performance::DEFAULT_PAGE;
use crate::time_range::Range;

#[cfg(test)]
#[path = "live_preferences_tests.rs"]
mod tests;

pub(super) const FILE_NAME: &str = "preferences.json";
pub(super) const DIRECTORY_MODE: u32 = 0o700;
/// The most series kept hidden.
const HIDDEN_SERIES_MAX: usize = 256;
/// The longest key of a hidden series kept, in bytes.
const SERIES_KEY_BYTES_MAX: usize = 256;
/// The largest file read. JSON writes a byte of a key as at most six.
const FILE_BYTES_MAX: usize = 1024 * 1024;
/// The shortest side of a live window in points, which macOS holds the window to.
pub(super) const WINDOW_SIDE_MIN: f32 = 200.0;
/// The longest side of a frame in points. Past it the frame is damaged.
const WINDOW_SIDE_MAX: f32 = 32_768.0;

/// The most kept of how the user arranged the dashboards, as the file holds it.
const DASHBOARDS_BYTES_MAX: usize = 128 * 1024;

const _: () = assert!(
    HIDDEN_SERIES_MAX * (SERIES_KEY_BYTES_MAX * 6 + 8) + DASHBOARDS_BYTES_MAX + 4096
        < FILE_BYTES_MAX
);
const _: () = assert!(WINDOW_SIDE_MIN < WINDOW_SIDE_MAX);

/// Reads the preferences at `path` and keeps them for every live window this run opens.
/// Preferences that cannot be read are reported, and none are kept, so the file that holds
/// them is never written over.
pub(super) fn install(path: PathBuf, cx: &mut App) {
    let Loaded {
        preferences,
        damage,
    } = match load(&path) {
        Ok(loaded) => loaded,
        Err(error) => {
            let unread = format!("Flightdeck keeps no preferences this run: {error}");
            eprintln!("{unread}");
            cx.set_global(Unread(unread));
            return;
        }
    };
    if let Some(damage) = damage {
        eprintln!("{damage}");
        cx.set_global(Unread(damage));
    }

    cx.set_global(Store {
        path,
        saved: preferences.clone(),
        current: preferences,
        failed: None,
    });
    cx.on_app_quit(install_quit_callback).detach();
}

/// Why the preferences the user set before are not those of this run.
struct Unread(String);

impl Global for Unread {}

/// What the first window says where the preferences could not be read.
pub(super) fn unread(cx: &App) -> Option<String> {
    cx.try_global::<Unread>().map(|unread| unread.0.clone())
}

/// How the user arranged the dashboard of the page `route`, as it was kept, none where they left
/// it as Flightdeck ships it.
pub(super) fn dashboard(route: &str, cx: &App) -> Option<serde_json::Value> {
    let store = cx.try_global::<Store>()?;
    store.current.dashboards.get(route).cloned()
}

fn install_quit_callback(cx: &mut App) -> std::future::Ready<()> {
    if cx.has_global::<Store>() {
        cx.global_mut::<Store>().save();
    }
    std::future::ready(())
}

/// The page a live window opens on: the one the launch named, else the one the user left
/// open, else the default page.
pub(super) fn page(named_page: Option<String>, cx: &App) -> String {
    if let Some(page) = named_page {
        return page;
    }

    let Some(page) = cx
        .try_global::<Store>()
        .and_then(|store| store.current.page.as_ref())
    else {
        return DEFAULT_PAGE.to_owned();
    };

    page.clone()
}

/// The range a live window opens at: the one the launch named, else the one the user left it
/// at, else the default history.
pub(super) fn range(named_range: Option<Range>, cx: &App) -> Range {
    if let Some(range) = named_range {
        return range;
    }

    let Some(store) = cx.try_global::<Store>() else {
        return Range::History;
    };

    store.current.range()
}

/// Whether the user opted in to moving fans and airflow on Overview.
pub(super) fn animate_fans(cx: &App) -> bool {
    cx.try_global::<Store>()
        .is_some_and(|store| store.current.animate_fans)
}

/// Keeps the choice immediately and reports a failed save to the Settings page.
pub(super) fn set_animate_fans(enabled: bool, cx: &mut App) -> Result<(), String> {
    if !cx.has_global::<Store>() {
        return Err(
            "Preferences are unavailable. This change applies to this session only.".into(),
        );
    }

    let store = cx.global_mut::<Store>();
    store.current.animate_fans = enabled;
    store.save();
    match animation_save_notice(cx) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

pub(super) fn animation_save_notice(cx: &App) -> Option<String> {
    let Some(store) = cx.try_global::<Store>() else {
        return Some(
            "Preferences are unavailable. This change applies to this session only.".into(),
        );
    };

    if store.current.animate_fans == store.saved.animate_fans {
        return None;
    }

    store.failed.as_ref().map(|(_, error)| {
        format!("Could not save Animate fans. This change applies to this session only. {error}")
    })
}

/// Where a live window opens: where the last one stood, at its size there, or centered at
/// `default` when no window was kept. A window whose display is gone, or no longer holds its
/// corner, opens centered at the size it was kept at.
pub(super) fn placement(default: Size<Pixels>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let Some(frame) = cx
        .try_global::<Store>()
        .and_then(|store| store.current.window.as_ref())
    else {
        return placement_centered(default, cx);
    };

    let display = frame.display.as_deref().and_then(|saved| {
        cx.displays()
            .into_iter()
            .find(|display| display_uuid(display.as_ref()).as_deref() == Some(saved))
    });
    let Some((bounds, display)) = display.and_then(|display| {
        placement_on_display(frame, display.bounds()).map(|bounds| (bounds, display.id()))
    }) else {
        return placement_centered(frame.size(), cx);
    };

    let bounds = match frame.state {
        FrameState::Windowed => WindowBounds::Windowed(bounds),
        FrameState::Maximized => WindowBounds::Maximized(bounds),
        FrameState::Fullscreen => WindowBounds::Fullscreen(bounds),
    };
    (bounds, Some(display))
}

fn placement_centered(size: Size<Pixels>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    (
        WindowBounds::Windowed(Bounds::centered(None, size, cx)),
        None,
    )
}

/// The frame on a display of `display` bounds, or none when its top left corner, where the
/// window is dragged from, is off the display. macOS gives a window's corner relative to its
/// display, so the display's own origin plays no part.
fn placement_on_display(frame: &Frame, display: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    let corner = point(px(frame.x), px(frame.y));
    let relative = Bounds::new(point(px(0.0), px(0.0)), display.size);
    if relative.contains(&corner) {
        Some(Bounds::new(corner, frame.size()))
    } else {
        None
    }
}

/// Shows the series last hidden in the live window that just opened, and keeps its frame from
/// now on.
pub(super) fn follow(dashboard: &Entity<LiveDashboard>, window: &mut Window, cx: &mut App) {
    let Some(store) = cx.try_global::<Store>() else {
        return;
    };

    let hidden = store.current.hidden_series.clone();
    assert!(hidden.len() <= HIDDEN_SERIES_MAX);
    dashboard.update(cx, |dashboard, cx| {
        dashboard.hidden = hidden;
        cx.observe_window_bounds(window, |_, window, cx| {
            // A frame no window could keep, such as one macOS reports mid-transition, leaves
            // the last one kept.
            if let Some(frame) = Frame::of(window, cx) {
                cx.global_mut::<Store>().current.window = Some(frame);
            }
        })
        .detach();
    });
    // The window closes with its page, so what changed since the last tick is kept here.
    cx.observe_release(dashboard, |dashboard, cx| {
        remember(dashboard, cx);
    })
    .detach();
}

/// Keeps what the page shows now and writes the file when anything kept has changed.
pub(super) fn remember(dashboard: &LiveDashboard, cx: &mut App) {
    if !cx.has_global::<Store>() {
        return;
    }

    let store = cx.global_mut::<Store>();
    store
        .current
        .remember_view(&dashboard.request.route, dashboard.range, &dashboard.hidden);
    store
        .current
        .remember_dashboard(EVERYTHING_ROUTE, dashboard.board.kept.as_ref());
    store.save();
}

/// The preferences of this run, what the file holds of them, and the preferences whose
/// write failed last.
struct Store {
    path: PathBuf,
    current: Preferences,
    saved: Preferences,
    failed: Option<(Preferences, String)>,
}

impl Global for Store {}

impl Store {
    fn save(&mut self) {
        if self.current == self.saved {
            self.failed = None;
            return;
        }

        match write(&self.path, &self.current) {
            Ok(()) => {
                self.saved = self.current.clone();
                self.failed = None;
            }
            Err(error) => {
                // The write is tried again on each tick until it succeeds, and reported once
                // for each change rather than on every tick.
                if self.failed.as_ref().map(|(preferences, _)| preferences) != Some(&self.current) {
                    eprintln!("Save Flightdeck preferences: {error}");
                    self.failed = Some((self.current.clone(), error));
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Preferences {
    window: Option<Frame>,
    /// The page the window showed last, one of the sidebar's routes.
    page: Option<String>,
    /// The minutes of the range the menu picked last, or none for the default history.
    range_minutes: Option<u64>,
    /// Resuming after zoom can leave a fraction of a minute.
    #[serde(default)]
    range_remainder_seconds: u64,
    hidden_series: Vec<String>,
    animate_fans: bool,
    /// How the user arranged each dashboard, by its page's route. Each stays as it was found until
    /// the page that shows it reads it, since a later Flightdeck may have written it.
    #[serde(default)]
    dashboards: BTreeMap<String, serde_json::Value>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            window: None,
            page: None,
            range_minutes: None,
            range_remainder_seconds: 0,
            hidden_series: Vec::new(),
            animate_fans: crate::live_settings::ANIMATE_FANS_DEFAULT,
            dashboards: BTreeMap::new(),
        }
    }
}

impl Preferences {
    /// Keeps `page`, `range` when the menu picked it, and `hidden`, as far as they are kept.
    fn remember_view(&mut self, page: &str, range: Range, hidden: &[String]) {
        if self.page.as_deref() != Some(page) {
            self.page = Some(page.to_owned());
        }
        match range {
            Range::History => {
                self.range_minutes = None;
                self.range_remainder_seconds = 0;
            }
            Range::Last(seconds) => {
                self.range_minutes = Some(seconds / 60);
                self.range_remainder_seconds = seconds % 60;
            }
            // A selection names seconds of this run, which mean nothing to the next.
            Range::Between { .. } => {}
        }
        if !kept_series(hidden).eq(self.hidden_series.iter()) {
            self.hidden_series = kept_series(hidden).cloned().collect();
        }
    }

    /// Keeps `arrangement` for the page `route`, or nothing where the page shows what Flightdeck
    /// ships.
    fn remember_dashboard(&mut self, route: &str, arrangement: Option<&serde_json::Value>) {
        if self.dashboards.get(route) == arrangement {
            return;
        }
        match arrangement {
            Some(arrangement) => {
                self.dashboards
                    .insert(route.to_owned(), arrangement.clone());
            }
            None => {
                self.dashboards.remove(route);
            }
        }
    }

    /// The last duration the window followed, including any partial minute.
    fn range(&self) -> Range {
        let Some(minutes) = self.range_minutes else {
            return Range::History;
        };

        let seconds = minutes
            .saturating_mul(60)
            .saturating_add(self.range_remainder_seconds);
        if seconds == 0 || self.range_remainder_seconds >= 60 {
            return Range::History;
        }
        Range::seconds(seconds)
    }
}

fn kept_series(hidden: &[String]) -> impl Iterator<Item = &String> {
    hidden
        .iter()
        .filter(|key| key.len() <= SERIES_KEY_BYTES_MAX)
        .take(HIDDEN_SERIES_MAX)
}

/// A window's frame in points on the display it stood on, which macOS names by a UUID that
/// outlasts a restart where its number does not. Every frame kept fits a window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Frame {
    display: Option<String>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    state: FrameState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FrameState {
    Windowed,
    Maximized,
    Fullscreen,
}

impl Frame {
    /// The frame `window` has now, or none when no window could keep it.
    fn of(window: &Window, cx: &App) -> Option<Self> {
        let (bounds, state) = match window.window_bounds() {
            WindowBounds::Windowed(bounds) => (bounds, FrameState::Windowed),
            WindowBounds::Maximized(bounds) => (bounds, FrameState::Maximized),
            WindowBounds::Fullscreen(bounds) => (bounds, FrameState::Fullscreen),
        };
        let frame = Self {
            display: window
                .display(cx)
                .and_then(|display| display_uuid(display.as_ref())),
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            width: bounds.size.width.as_f32(),
            height: bounds.size.height.as_f32(),
            state,
        };
        if frame.fits() { Some(frame) } else { None }
    }

    /// Whether a window could have this frame, which a frame read from a damaged file may not.
    fn fits(&self) -> bool {
        for side in [self.width, self.height] {
            if !(WINDOW_SIDE_MIN..=WINDOW_SIDE_MAX).contains(&side) {
                return false;
            }
        }
        if !self.x.is_finite() {
            return false;
        }

        self.y.is_finite()
    }

    fn size(&self) -> Size<Pixels> {
        assert!(self.fits());
        size(px(self.width), px(self.height))
    }
}

fn display_uuid(display: &dyn gpui::PlatformDisplay) -> Option<String> {
    match display.uuid() {
        Ok(uuid) => Some(uuid.to_string()),
        Err(error) => {
            eprintln!("Read the display of the Flightdeck window: {error}");
            None
        }
    }
}

/// The preferences a run starts with.
#[derive(Debug)]
struct Loaded {
    preferences: Preferences,
    /// What was wrong with the file, where the run starts with the defaults in its place.
    damage: Option<String>,
}

impl From<Preferences> for Loaded {
    fn from(preferences: Preferences) -> Self {
        Self {
            preferences,
            damage: None,
        }
    }
}

/// The preferences at `path`, the defaults when none were saved, and the defaults too when
/// the file is damaged, which is moved aside so the next save cannot overwrite it.
fn load(path: &Path) -> Result<Loaded, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Preferences::default().into());
        }
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let limit = u64::try_from(FILE_BYTES_MAX + 1).map_err(|error| error.to_string())?;
    let mut text = Vec::new();
    file.take(limit)
        .read_to_end(&mut text)
        .map_err(|error| format!("{}: {error}", path.display()))?;

    let parsed = if FILE_BYTES_MAX < text.len() {
        Err(format!("larger than {FILE_BYTES_MAX} bytes"))
    } else {
        serde_json::from_slice::<Preferences>(&text)
            .and_then(|preferences| {
                let bytes = serde_json::to_vec_pretty(&preferences.dashboards)?.len();
                Ok((preferences, bytes))
            })
            .map_err(|error| error.to_string())
            .and_then(|(preferences, bytes)| {
                if bytes > DASHBOARDS_BYTES_MAX {
                    return Err(format!(
                        "dashboards larger than {DASHBOARDS_BYTES_MAX} bytes"
                    ));
                }
                Ok(preferences)
            })
    };
    match parsed {
        Ok(preferences) => Ok(load_parsed(path, preferences).into()),
        Err(error) => {
            let aside =
                set_aside(path).map_err(|rename| format!("{}: {rename}", path.display()))?;
            Ok(Loaded {
                preferences: Preferences::default(),
                damage: Some(format!(
                    "Flightdeck could not read its preferences, so it starts without them. They \
                     are kept in {}. {error}",
                    aside.display()
                )),
            })
        }
    }
}

/// Keep both damaged copies if the first backup is still there. If both slots are taken,
/// leave all three files in place and disable saving for this run.
fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    use recording_files::names::Name;
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let directory = recording_files::directory::Directory::open(parent)?;
    let from = Name::text(FILE_NAME);
    assert_eq!(path, parent.join(FILE_NAME));
    let mut backup = Name::text("preferences.json.corrupt");
    match directory.rename_exclusive(&from, &backup) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            backup = Name::text("preferences.json.corrupt.1");
            directory.rename_exclusive(&from, &backup)?;
        }
        result => result?,
    }

    Ok(parent.join(backup.as_str()))
}

/// The parsed preferences held to what is kept: a frame no window could have and a page this
/// build does not have are dropped, and the hidden series are bounded.
fn load_parsed(path: &Path, mut preferences: Preferences) -> Preferences {
    if let Some(page) = &preferences.page {
        if !ROUTES.iter().any(|(route, _)| route == page) {
            eprintln!(
                "Flightdeck preferences at {} name no page this build has, {page}, so the \
                 window opens on its usual page",
                path.display()
            );
            preferences.page = None;
        }
    }
    if let Some(frame) = &preferences.window {
        if !frame.fits() {
            eprintln!(
                "Flightdeck preferences at {} hold a damaged window frame, so the window opens \
                 at its usual size",
                path.display()
            );
            preferences.window = None;
        }
    }
    preferences.hidden_series = kept_series(&preferences.hidden_series).cloned().collect();
    preferences
}

/// Writes `preferences` whole to a file beside `path` and renames it over `path`, so a crash
/// leaves the old file or the new one and never part of either. The file beside it carries
/// the process id, so two Flightdeck processes saving at once never write into one file.
fn write(path: &Path, preferences: &Preferences) -> Result<(), String> {
    assert!(preferences.hidden_series.len() <= HIDDEN_SERIES_MAX);
    if let Some(page) = &preferences.page {
        assert!(ROUTES.iter().any(|(route, _)| route == page));
    }
    let describe = |error: std::io::Error| format!("{}: {error}", path.display());
    let text = serde_json::to_vec_pretty(preferences).map_err(|error| error.to_string())?;
    if let Some(directory) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(DIRECTORY_MODE)
            .create(directory)
            .map_err(describe)?;
    }

    let partial = sibling(path, &format!(".partial-{}", std::process::id()));
    let mut file = std::fs::File::create(&partial).map_err(describe)?;
    file.write_all(&text).map_err(describe)?;
    file.sync_all().map_err(describe)?;
    std::fs::rename(&partial, path).map_err(describe)
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}
