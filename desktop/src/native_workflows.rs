use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context as PollContext, Poll, Waker};

use gpui::{Context, Entity};

use crate::live_dashboard::{Clock, LiveDashboard};
use crate::live_request::Request;

gpui::actions!(
    flightdeck_native,
    [Quit, CloseWindow, OpenRecording, OpenSettings]
);

/// The window, whose pages the files draw from the files of `recording`.
pub(crate) fn create_dashboard_from_files(
    route: String,
    seconds: Option<u32>,
    recording: PathBuf,
    clock: Clock,
    cx: &mut gpui::App,
) -> Entity<LiveDashboard> {
    create_dashboard_with(cx, move |_| {
        LiveDashboard::new_from_files(route, seconds, recording, clock)
    })
}

/// The window over the saved recording at `recording` alone, which no live recording stands
/// behind.
#[cfg(feature = "automation")]
pub(crate) fn create_dashboard_from_saved(
    route: String,
    recording: PathBuf,
    cx: &mut gpui::App,
) -> Entity<LiveDashboard> {
    create_dashboard_with(cx, move |_| LiveDashboard::new_from_saved(route, recording))
}

pub(crate) fn restore_dashboard(
    state: crate::live_dashboard::WindowState,
    cx: &mut gpui::App,
) -> Entity<LiveDashboard> {
    create_dashboard_with(cx, move |_| LiveDashboard::restore(state))
}

fn create_dashboard_with(
    cx: &mut gpui::App,
    build: impl FnOnce(&mut Context<LiveDashboard>) -> LiveDashboard,
) -> Entity<LiveDashboard> {
    let entity = gpui::AppContext::new(cx, |cx| {
        let mut dashboard = build(cx);
        dashboard.board_find_begin(cx);
        dashboard
    });

    let installed = cx.has_global::<ActionTarget>();
    cx.set_global(ActionTarget(entity.downgrade()));
    if !installed {
        install_application_actions(cx);
        install_live_actions(cx);
    }

    entity
}

/// The dashboard the application's actions act on, the one opened last. The actions are
/// installed once, since GPUI keeps every listener and key binding it is given and a window
/// may open again after it closed.
struct ActionTarget(gpui::WeakEntity<LiveDashboard>);

impl gpui::Global for ActionTarget {}

fn install_application_actions(cx: &mut gpui::App) {
    cx.bind_keys([
        gpui::KeyBinding::new("cmd-q", Quit, None),
        gpui::KeyBinding::new("cmd-w", CloseWindow, None),
        gpui::KeyBinding::new("cmd-o", OpenRecording, None),
        gpui::KeyBinding::new("cmd-,", OpenSettings, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(application_menus());
}

fn application_menus() -> Vec<gpui::Menu> {
    vec![
        gpui::Menu {
            name: "Flightdeck".into(),
            disabled: false,
            items: vec![
                gpui::MenuItem::action("Settings…", OpenSettings),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Close Window", CloseWindow),
                gpui::MenuItem::separator(),
                gpui::MenuItem::action("Quit Flightdeck", Quit),
            ],
        },
        gpui::Menu {
            name: "File".into(),
            disabled: false,
            items: vec![gpui::MenuItem::action("Open Recording…", OpenRecording)],
        },
    ]
}

fn install_live_actions(cx: &mut gpui::App) {
    cx.on_action(|_: &OpenSettings, cx| {
        let view = cx.global::<ActionTarget>().0.clone();
        if let Err(error) = view.update(cx, LiveDashboard::open_settings) {
            eprintln!("Open Settings action: {error}");
        }
    });
    cx.on_action(|_: &OpenRecording, cx| {
        let view = cx.global::<ActionTarget>().0.clone();
        if let Err(error) = view.update(cx, LiveDashboard::open_recording) {
            eprintln!("Open recording action: {error}");
        }
    });
}

/// What a second opening of a recording is told while the Open panel waits for the first.
pub(crate) const RECORDING_OPENING: &str =
    "A recording is already opening. Finish or cancel it before opening another.";

type PromptPoll = Box<dyn FnMut() -> Poll<Result<Option<Vec<PathBuf>>, String>>>;

#[derive(Default)]
pub struct NativeControls {
    prompt: Option<PromptPoll>,
    opening: Option<Opening>,
    pub notice: Option<String>,
    pub time_menu_open: bool,
    /// Whether the list of what a graph's points show is open, which closes with the other.
    pub(crate) condense_menu_open: bool,
    /// The way in use in that list, which has the keyboard once the list opens.
    pub(crate) condense_focus: Option<gpui::FocusHandle>,
    pub(crate) condense_picker_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    pub(crate) time_picker_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    pub(crate) navigation: Option<crate::live_time_navigation::TimeNavigation>,
}

enum Opening {
    Reading,
    Cancelled,
}

impl NativeControls {
    /// Whether a list of the bar lies over the page.
    pub(crate) fn menu_open(&self) -> bool {
        self.time_menu_open || self.condense_menu_open
    }

    pub(crate) fn close_time_menu(&mut self) {
        self.time_menu_open = false;
        self.condense_menu_open = false;
        self.condense_focus = None;
        self.navigation = None;
    }

    /// Keep a single slot until the worker returns, even after navigation.
    pub fn busy(&self) -> bool {
        self.prompt.is_some() || self.opening.is_some()
    }

    pub(crate) fn opening(&self) -> bool {
        self.opening.is_some()
    }

    pub(crate) fn cancel_open(&mut self) {
        if self.opening.is_some() {
            self.opening = Some(Opening::Cancelled);
        }
    }

    pub(crate) fn finish_open(&mut self) -> bool {
        matches!(self.opening.take(), Some(Opening::Reading))
    }

    pub(crate) fn opening_notice(&mut self, result: &Result<(), String>) {
        self.notice = Some(match result {
            Ok(()) => "Recording opened".into(),
            Err(error) => error.clone(),
        });
    }
}

impl LiveDashboard {
    /// Whether the window has a notice to draw: its own, or what the recording says of itself.
    pub fn native_notice_shown(&self, cx: &gpui::App) -> bool {
        self.native.notice.is_some() || crate::live_launch::collector_status(cx).is_some()
    }

    pub fn native_notice(&self, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        use gpui::prelude::*;
        let mut notices = gpui::div().children(self.native.notice.as_ref().map(|notice| {
            gpui::div()
                .id("native-notice")
                .debug_selector(|| "native-notice".into())
                .role(gpui::Role::Status)
                .accessibility_id("flightdeck.native-notice")
                .aria_label(notice.clone())
                .px(gpui::px(12.0))
                .py(gpui::px(4.0))
                .text_color(gpui::rgb(crate::live_board::ink::LABEL))
                .child(notice.clone())
        }));
        if let Some((status, retry)) = crate::live_launch::collector_notice(cx) {
            let mut collector = gpui::div()
                .id("collector-status")
                .debug_selector(|| "collector-status".into())
                .role(gpui::Role::Status)
                .accessibility_id("flightdeck.collector-status")
                .aria_label(status.clone())
                .px(gpui::px(12.0))
                .py(gpui::px(4.0))
                .flex()
                .gap(gpui::px(12.0))
                .text_color(gpui::rgb(crate::live_board::ink::LABEL))
                .child(gpui::div().flex_1().min_w_0().child(status));
            if retry {
                collector = collector.child(
                    crate::live_controls::action("Retry recording")
                        .accessibility_id("flightdeck.retry-collector")
                        .on_click(cx.listener(|_, _, _, cx| {
                            crate::live_launch::retry_collector(cx);
                        })),
                );
            }
            notices = notices.child(collector);
        }
        notices
    }

    pub fn open_recording(&mut self, cx: &mut Context<Self>) {
        if self.native.busy() {
            self.native.notice = Some(RECORDING_OPENING.into());
            cx.notify();
            return;
        }

        let mut receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Flightdeck recording".into()),
        });

        self.native.prompt = Some(Box::new(move || {
            let mut context = PollContext::from_waker(Waker::noop());
            match Pin::new(&mut receiver).poll(&mut context) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Ok(result)) => Poll::Ready(result.map_err(|error| error.to_string())),
                Poll::Ready(Err(error)) => Poll::Ready(Err(format!("Recording picker: {error}"))),
            }
        }));
        self.native.notice = Some("Choose a recording folder".into());

        cx.notify();
    }

    pub fn native_tick(&mut self, cx: &mut Context<Self>) {
        self.native_prompt_tick(cx);
    }

    fn native_prompt_tick(&mut self, cx: &mut Context<Self>) {
        let result = self.native.prompt.as_mut().map(|prompt| prompt());
        if let Some(Poll::Ready(result)) = result {
            self.native.prompt = None;
            match result {
                Ok(Some(paths)) => {
                    if paths.len() == 1 {
                        if let Some(path) = paths.into_iter().next() {
                            self.begin_recording(path, cx).detach();
                        }
                    } else {
                        self.native.notice = Some("Choose exactly one recording folder".into());
                    }
                }
                Ok(None) => self.native.notice = Some("Recording unchanged".into()),
                Err(error) => self.native.notice = Some(error),
            }
            cx.notify();
        }
    }

    /// Opens the recording at `path`: the window's pages show the recording's files from its
    /// newest second, as a saved recording, or stay as they were where `path` holds no recording.
    /// Answers whether the recording opened, and the notice says why where it did not.
    pub fn begin_recording(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<(), String>> {
        assert!(!self.native.busy());
        self.native.opening = Some(Opening::Reading);
        self.native.notice = Some("Opening recording…".into());
        cx.notify();

        self.files_open(path, cx)
    }

    /// Draws the window's pages again from the live recording it opened over, where they drew a
    /// recording the user opened, so that the window opened again shows the live Mac from its
    /// newest second, as a window that opened a saved recording always has.
    pub(crate) fn files_live_again(&mut self) {
        self.native.cancel_open();
        if self.files_source() != Some(crate::live_source_mode::SourceMode::Recorded) {
            return;
        }

        self.files_live_again_reopen();
        self.recording_show_newest(None);
    }

    /// Shows the page of the recording the window now draws from its newest second, keeping
    /// nothing the page chose of the recording before.
    pub(crate) fn recording_show_newest(&mut self, period: Option<std::io::Result<u64>>) {
        self.request = Request::of_route(self.request.route.clone());
        self.accept_recording_reset();
        if let Some(period) = period {
            self.settings_retention_read(period);
        } else {
            // A read started before Settings closed belongs to the old source.
            self.settings.retention = crate::live_settings_retention::RetentionChoice::default();
        }
        self.settings.space = crate::live_settings_space::SpaceUsed::default();
    }
}
